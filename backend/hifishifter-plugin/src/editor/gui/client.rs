//! Policy layer of the editor view: all decisions, no platform code.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/gui/client.md

use super::port::{EditorPort, NativeWindow};
use super::protocol;
use crate::editor::host_key_relay;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};

const PENDING_BUDGET: usize = 32;
/// Lifetime of a pending request (30 s, matching the `HostReply::until` window); past it the
/// request counts as never answered and is dropped so it cannot hold the budget forever.
const PENDING_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// Lifetime budget of slow-lane requests (30 min): only a tripwire against stuck entries
/// (tasks take minutes; the frontend gives up at 15 min).
const SLOW_PENDING_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// Maximum re-deliveries of one edit request; the saturated backoff total (~30.1 s) must not
/// expire before the 30 s `until` window.
const HOST_REPLY_RETRY_BUDGET: u32 = 64;

/// Wait before re-delivery number `attempt`: exponential backoff from 20 ms, capped at 500 ms.
fn host_reply_retry_backoff(attempt: u32) -> std::time::Duration {
    // `attempt` counts from 1, so step 1 is 20 ms.
    let shift = attempt.saturating_sub(1).min(5);
    let millis = 20_u64.saturating_mul(1_u64 << shift).min(500);
    std::time::Duration::from_millis(millis)
}

/// A reply that should have been re-delivered but was stopped by a gate must log why:
/// `budget` exhausted, `window` expired, `lease` changed, or `queue` rejected by the actor.
fn report_reply_finalized_without_retry(id: u64, reason: &str, command: &str) {
    hifishifter_kernel::log_limiter::emit_limited_key(
        log::Level::Warn,
        "host.reply.no-retry",
        format_args!(
            "[host] reply finalized without retry: id={id} reason={reason} command={command}"
        ),
    );
}

/// Log sink for frontend-reported errors (VST3 and CLAP); rate-limited per (message, detail)
/// bucket, 10 s each, with a `[throttled]` summary line.
pub fn log_frontend_error(args: &serde_json::Value) {
    use hifishifter_kernel::log_policy;
    use hifishifter_kernel::logfile::log_field;
    let policy = log_policy::policy();
    let requested = args["level"].as_str().unwrap_or("error");
    let accepted = match requested {
        "warn" => policy.frontend_accept.warn,
        "info" => policy.frontend_accept.info,
        "debug" => policy.frontend_accept.debug,
        _ => policy.frontend_accept.error,
    };
    // Level "off" produces nothing: no formatting, no rate limiting, no host log backend.
    if !accepted || !policy.file_enabled {
        return;
    }
    let message = args["message"].as_str().unwrap_or("");
    let detail = args["detail"].as_str().unwrap_or("");
    let key = format!(
        "frontend:{}:{}",
        truncate_key(message),
        truncate_key(detail)
    );
    // G16: single-line and truncate per level, so the JSON cannot forge log lines.
    let safe = log_field(
        &format!("Embedded frontend: {message} | detail: {detail}"),
        policy.detail_cap_chars,
    );
    let level = match requested {
        "warn" => log::Level::Warn,
        "info" => log::Level::Info,
        "debug" => log::Level::Debug,
        _ => log::Level::Error,
    };
    hifishifter_kernel::log_limiter::emit_limited_key(level, &key, format_args!("{safe}"));
}
fn truncate_key(text: &str) -> String {
    const MAX: usize = 64;
    if text.len() <= MAX {
        return text.to_owned();
    }
    // Cut on a char boundary to avoid a panic inside multi-byte UTF-8.
    let mut end = MAX;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Maps a set of clip ids to a host `I_GROUPID` (`1..=host_edit::HOST_GROUP_ID_MAX`). A hash of
/// the selection (idempotent, independent of commit timing) folded into the range by modulo.
fn host_group_id_for(clip_ids: &[String]) -> i32 {
    let joined = clip_ids.join("\n");
    let digest = blake3::hash(joined.as_bytes());
    let mut bytes = [0_u8; 4];
    bytes.copy_from_slice(&digest.as_bytes()[..4]);
    (u32::from_le_bytes(bytes) % crate::host::host_edit::HOST_GROUP_ID_MAX as u32 + 1) as i32
}

/// View identity around a modal interaction (file dialog), two parts that are both required:
/// * owner pointer: did the user switch instance or close the window while the dialog was open;
/// * document lease generation (ARA only): is it still the same document.
type InteractionIdentity = (usize, Option<u64>);

fn interaction_identity(
    link: &crate::editor::routing::EditorLink,
) -> Result<InteractionIdentity, String> {
    let owner = link.owner()?;
    let lease = match owner.editor_document() {
        Ok(document) => Some(link.authorize(&document)?),
        // Capture: no document to lease; identity degrades to the owner.
        Err(_) => None,
    };
    Ok((Arc::as_ptr(&owner) as usize, lease))
}

fn interaction_unchanged(
    link: &crate::editor::routing::EditorLink,
    before: &InteractionIdentity,
) -> bool {
    interaction_identity(link).is_ok_and(|now| now == *before)
}
/// All decision state of one view.
pub(crate) struct EditorClient {
    /// View identity; replies and events carry it so the frontend drops other instances' messages.
    pub(crate) view_id: String,
    pub(crate) link: Arc<crate::editor::routing::EditorLink>,
    /// The only exit for replies and events (actor and slow lane write here).
    pub(crate) sink: crate::editor::session::UiSink,
    replies: mpsc::Receiver<serde_json::Value>,
    events: mpsc::Receiver<serde_json::Value>,
    pub(crate) closed: bool,
    pub(crate) window: NativeWindow,
    /// The host window that got focus last when focus left this editor (0 = unknown, from
    /// `WM_KILLFOCUS`'s `wParam`); handing the keyboard back prefers it (see `host_key_relay`).
    pub(crate) previous_focus: usize,
    port: Option<Rc<dyn EditorPort>>,
    ready: bool,
    opened_at: std::time::Instant,
    route_fallback_tried: bool,
    queue: std::collections::VecDeque<(String, super::outbound::OutboundKind)>,
    post_failures: u32,
    dead: bool,
    reported_not_ready: bool,
    /// Pending request id -> insertion time and budget. The time lets the timer expire entries
    /// that never get a reply (see `SLOW_PENDING_TTL` for why the budget travels with the request).
    pending: std::collections::HashMap<u64, Pending>,
    /// Shared edit keys pressed and not yet released (dedup). Dead on Linux, where keyboard
    /// events go straight to the WebView and `forward_edit_key` is never called.
    #[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
    forwarded_keys: HashSet<char>,
    host_replies: std::collections::HashMap<u64, HostReply>,
    undo_requests:
        std::collections::HashMap<u64, std::sync::Weak<crate::render::document::DocumentSession>>,
    undo_document: Option<std::sync::Weak<crate::render::document::DocumentSession>>,
    history_requests: HashSet<u64>,
    // First element is the connection binding identity (route token + rebind generation, see
    // `EditorLink::route_identity`), not `Arc::as_ptr`: a reused address could hit a stale cache.
    history_cache: Option<((String, u64, i32, i32), serde_json::Value)>,
    last_history: Option<serde_json::Value>,
    relay: host_key_relay::Arbiter,
    escape: Box<dyn host_key_relay::HostKeyEscape>,
    /// Keys the frontend declares as plugin-owned (`host_key_owned_set`); the native gate
    /// refuses to deliver a key in this set (the yieldable set is a complement and cannot be
    /// enumerated).
    owned: host_key_relay::OwnedStrokes,
    relay_stats: RelayStats,
    /// Non-reply events for the frontend (failed-yield reports); separate from `replies`
    /// because replies match an `invoke` by id and these have none.
    view_events: std::collections::VecDeque<serde_json::Value>,
    last_transport: Option<crate::render::transport::TransportView>,
    last_transport_at: std::time::Instant,
    last_transport_move_at: std::time::Instant,
    last_transport_position: f64,
    /// When "host says playing, position frozen" began (`None` = not stalled); the start and the
    /// `reason=recovered after_ms=...` line make a stall one bounded fact.
    transport_pinned_since: Option<std::time::Instant>,
    outbound_bytes: u64,
    /// Outbound bytes per `OutboundKind` slot: reply (whole-window replies such as
    /// `get_param_frames`) / state (coalesced hint events) / bulk (other notifications).
    outbound_by_kind: [u64; 3],
    outbound_reported: u64,
    outbound_reported_by_kind: [u64; 3],
    outbound_at: std::time::Instant,
}

/// Cumulative yield counters (see `EditorClient::relay_stats`).
#[derive(Clone, Debug, Default)]
struct RelayStats {
    posted: u64,
    refused: [u64; 6],
    /// Which window level a successful delivery went to (focus / previous-focus / root-owner);
    /// tells "delivered to a window that ignores keys" from "host never received it".
    by_target: [u64; 3],
    last_reason: Option<String>,
}

impl RelayStats {
    /// Refusal reason -> counter slot. Unknown reasons go to slot 0 (other): never drop a
    /// refusal silently or disguise it as a known reason.
    fn slot(reason: &str) -> usize {
        match reason {
            "unsupported-key" => 1,
            "no-host-window" => 2,
            "not-foreground" => 3,
            "post-failed" => 4,
            "owned-key" => 5,
            _ => 0,
        }
    }

    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "posted": self.posted,
            "byTarget": {
                "focus": self.by_target[0],
                "parent": self.by_target[1],
                "rootOwner": self.by_target[2],
            },
            "refused": {
                "other": self.refused[0],
                "unsupported-key": self.refused[1],
                "no-host-window": self.refused[2],
                "not-foreground": self.refused[3],
                "post-failed": self.refused[4],
                "owned-key": self.refused[5],
            },
            "lastReason": self.last_reason,
        })
    }
}

/// Byte limit of one outbound message (8 MiB: a timeline snapshot is the whole project JSON).
const RESPONSE_BUDGET: usize = 8 * 1024 * 1024;

/// Maximum outbound messages queued before readiness (256, over ten times a normal start); if
/// exceeded the page never started, and keeping the oldest would be worse than the newest.
const QUEUE_BUDGET: usize = 256;

/// Consecutive delivery failures after which the view is declared dead (after a WebKit web
/// process crash every `evaluateJavaScript` fails and `pending` would otherwise fill the budget).
const POST_FAILURE_LIMIT: u32 = 8;

/// A single message above this size (1 MiB; normal refreshes are tens to hundreds of KiB) gets
/// its own log line: the first criterion for "is the payload the culprit".
const BIG_MESSAGE_BYTES: usize = 1024 * 1024;

/// Outbound size report window: one increment per 60 s is enough to draw the KiB/s slope
/// without flooding the diagnostics file.
const OUTBOUND_REPORT_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Longest wait for the host's editor <-> processor handshake (1500 ms), then the
/// [`crate::editor::routing::bind_sole_owner`] fallback applies.
const ROUTE_GRACE: std::time::Duration = std::time::Duration::from_millis(1500);

/// Pending-budget check (pure function so the rule is testable without COM).
fn budget_exhausted(in_flight: usize, id_present: bool, slow: bool) -> bool {
    !slow && (in_flight >= PENDING_BUDGET || id_present)
}

struct Pending {
    since: std::time::Instant,
    slow: bool,
}

impl Pending {
    fn ttl(&self) -> std::time::Duration {
        if self.slow {
            SLOW_PENDING_TTL
        } else {
            PENDING_TTL
        }
    }
}

impl EditorClient {
    fn mark_pending(&mut self, id: u64, slow: bool) {
        self.pending.insert(
            id,
            Pending {
                since: std::time::Instant::now(),
                slow,
            },
        );
    }

    /// Whether pending is full (or the id is already pending). Slow-lane requests take no slot
    /// (the slots guard host-write replies, each holding a host Undo block).
    fn pending_full(&mut self, id: u64, slow: bool) -> bool {
        self.expire_pending();
        budget_exhausted(self.pending.len(), self.pending.contains_key(&id), slow)
    }

    /// Drops requests with no reply past [`PENDING_TTL`] and their associated state (same id in
    /// `host_replies` / `undo_requests` / `history_requests`).
    fn expire_pending(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        let expired: Vec<(u64, bool)> = self
            .pending
            .iter()
            .filter(|(_, entry)| now.duration_since(entry.since) >= entry.ttl())
            .map(|(id, entry)| (*id, entry.slow))
            .collect();
        if expired.is_empty() {
            return;
        }
        let view_id = self.view_id.clone();
        for (id, slow) in &expired {
            self.pending.remove(id);
            let reply = self.host_replies.remove(id);
            let document = reply
                .as_ref()
                .and_then(|reply| reply.document.upgrade())
                .or_else(|| self.undo_document.as_ref().and_then(|weak| weak.upgrade()));
            let undo = self
                .undo_requests
                .remove(id)
                .and_then(|weak| weak.upgrade());
            let history = self.history_requests.remove(id);
            if let Some(document) = undo {
                document.host_undo.finish_request(&view_id, *id);
            }
            if history {
                if let Some(document) = &document {
                    document.host_undo.finish_history(&view_id, *id);
                }
            }
            if *slow {
                // Slow-lane entries are dropped only when truly stuck; the wording must differ
                // from "lost reply" so "still running" is not misread.
                log::warn!(
                    "[ara] slow request {id} still running after {:?} — the long task is stuck",
                    SLOW_PENDING_TTL
                );
            } else {
                log::warn!("[ara] editor request {id} expired without a reply");
            }
        }
    }
}
#[derive(Clone, Copy)]
enum HistoryJump {
    Undo,
    Redo,
    Position(i32),
}
#[derive(Clone)]
struct MediaAction {
    command: String,
    input: serde_json::Value,
}
/// After the host write, only the ARA read-back is retried (the setter is not repeated); keeps
/// the original document / route lease.
struct HostReply {
    editor: Arc<crate::editor::session::EditorSession>,
    document: std::sync::Weak<crate::render::document::DocumentSession>,
    lease: u64,
    until: std::time::Instant,
    /// Re-delivery count and the earliest time of the next one (exponential backoff 20 -> 500 ms
    /// with a total cap, instead of re-delivering every 20 ms tick).
    attempts: u32,
    next_attempt: std::time::Instant,
    jump: Option<HistoryJump>,
    imported: Option<String>,
    geometry: Option<crate::host::host_edit::HostEditReceipt>,
    split: Option<crate::host::host_split::SplitReceipt>,
    media: Option<crate::host::clipboard::MediaReceipt>,
    action: Option<MediaAction>,
    /// The command's own reply value; `None` = the timeline payload (most commands).
    value: Option<serde_json::Value>,
}

/// Three states of an import reply; "host item exists, ARA region not yet" is normal (REAPER
/// builds regions at the `beginEditing` boundary).
enum ImportState {
    Idle,
    Bound(String),
    /// Host item is in the GUI inventory but the ARA region is not built: normal, not an error.
    Inventory(String),
    /// The host side cannot see the item yet: the only state worth re-delivering.
    Absent,
}

impl EditorClient {
    /// Builds the decision state of a view for the caller's `Rc`. The sink and channels are
    /// created here because `view_id` must be fixed when the channel is created.
    pub(crate) fn open(link: Arc<crate::editor::routing::EditorLink>) -> Rc<RefCell<Self>> {
        if let Ok(owner) = link.owner() {
            owner.startup_stage(crate::startup::Stage::ViewRequested);
        }
        static NEXT_VIEW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let token = NEXT_VIEW.fetch_add(1, Ordering::Relaxed);
        let view_id = format!("view-{}-{token}", std::process::id());
        link.register_heartbeat();
        // View fact: only instances that built an `IPlugView` do document-level heartbeat work.
        // Must happen after link registration: leader election may read it in the same beat.
        if let Ok(owner) = link.owner() {
            owner.set_view_attached(true);
        }
        let (reply, replies) = mpsc::channel();
        let (event_sender, events) = mpsc::sync_channel(128);
        let sink = crate::editor::session::UiSink {
            view_id: view_id.clone(),
            reply,
            events: event_sender,
            closed: Arc::new(AtomicBool::new(false)),
        };
        let escape = host_key_relay::escape_for_platform();
        let relay = host_key_relay::Arbiter::new(escape.fidelity());
        Rc::new(RefCell::new(Self {
            view_id,
            link,
            sink,
            replies,
            events,
            closed: false,
            window: 0,
            previous_focus: 0,
            port: None,
            ready: false,
            opened_at: std::time::Instant::now(),
            route_fallback_tried: false,
            queue: std::collections::VecDeque::new(),
            post_failures: 0,
            dead: false,
            reported_not_ready: false,
            pending: std::collections::HashMap::new(),
            forwarded_keys: HashSet::new(),
            host_replies: std::collections::HashMap::new(),
            undo_requests: std::collections::HashMap::new(),
            undo_document: None,
            history_requests: HashSet::new(),
            history_cache: None,
            last_history: None,
            relay,
            escape,
            owned: host_key_relay::OwnedStrokes::default(),
            relay_stats: RelayStats::default(),
            view_events: std::collections::VecDeque::new(),
            last_transport: None,
            last_transport_at: std::time::Instant::now(),
            last_transport_move_at: std::time::Instant::now(),
            last_transport_position: f64::NAN,
            transport_pinned_since: None,
            outbound_bytes: 0,
            outbound_by_kind: [0; 3],
            outbound_reported: 0,
            outbound_reported_by_kind: [0; 3],
            outbound_at: std::time::Instant::now(),
        }))
    }

    pub(crate) fn set_port(&mut self, port: Rc<dyn EditorPort>) {
        self.port = Some(port);
    }

    pub(crate) fn set_window(&mut self, window: NativeWindow) {
        self.window = window;
    }

    pub(crate) fn note_previous_focus(&mut self, window: usize) {
        self.previous_focus = window;
    }

    /// The view regained focus (`WM_SETFOCUS`): restart the per-key "host handles this key"
    /// bookkeeping; the session-level `Gate` conclusion stays.
    #[cfg(windows)]
    pub(crate) fn note_focus_regained(&mut self) {
        self.relay.note_focus_regained();
    }

    pub(crate) fn is_dead(&self) -> bool {
        self.dead
    }

    /// The platform reports the render / GPU / browser process is gone. Earlier and more precise
    /// than consecutive delivery failures, and carries kind / reason / exit code (to tell OOM).
    pub(crate) fn on_process_failed(&mut self, kind: &str, reason: &str, exit_code: i32) {
        if self.closed {
            return;
        }
        crate::gui_log_line(&format!(
            "renderer failed kind={kind} reason={reason} exit=0x{exit_code:08X} \
             (outbound since ready: {} bytes)",
            self.outbound_bytes
        ));
        self.dead = true;
    }

    /// Heap readout reported by the page (every 15 s, frontend `reportPageHeap`); only the page
    /// can see its JS heap, and the curve distinguishes monotonic growth from steady jitter.
    pub(crate) fn on_page_heap(&mut self, used: u64, total: u64, nodes: u64, resources: u64) {
        if self.closed {
            return;
        }
        crate::gui_log_line(&format!(
            "heap used={used} total={total} nodes={nodes} resources={resources}"
        ));
    }

    /// The page (re)starts loading: reset readiness and counters; clear the queue and `pending`
    /// (the old page never replies, and queued messages would leak old state into the new page).
    pub(crate) fn reset_page(&mut self) {
        self.ready = false;
        self.queue.clear();
        self.post_failures = 0;
        self.dead = false;
        self.reported_not_ready = false;
        self.pending.clear();
        self.outbound_bytes = 0;
        self.outbound_by_kind = [0; 3];
        self.outbound_reported = 0;
        self.outbound_reported_by_kind = [0; 3];
        self.outbound_at = std::time::Instant::now();
        self.opened_at = std::time::Instant::now();
        // The platform reattaches the port on rebuild; drop it first so late callbacks do not
        // write to the old one.
        self.port = None;
    }

    /// The platform reports the page is gone (WebKit has no synchronous delivery result; on
    /// Windows the failure count suffices, hence `allow(dead_code)`).
    #[cfg_attr(windows, allow(dead_code))]
    pub(crate) fn mark_dead(&mut self, reason: &str) {
        if self.dead {
            return;
        }
        self.dead = true;
        crate::gui_log_line(&format!("the embedded page is gone: {reason}"));
    }

    /// Page ready: flush queued messages. Called by the platform and by the page's own
    /// `plugin_ready`; idempotent, so no platform ordering is assumed.
    pub(crate) fn on_page_ready(&mut self) {
        if self.ready || self.closed {
            return;
        }
        self.ready = true;
        if let Ok(owner) = self.link.owner() {
            owner.startup_stage(crate::startup::Stage::Bridge);
        }
        let queued = self.queue.len();
        crate::gui_log_line(&format!(
            "page ready after {}ms ({queued} queued)",
            self.opened_at.elapsed().as_millis()
        ));
        while let Some((text, kind)) = self.queue.pop_front() {
            if !self.deliver_text(&text, kind) {
                // One failed post means the rest share the channel; keeping the queue would only
                // fail again in the next `on_page_ready`.
                self.queue.clear();
                break;
            }
        }
    }

    /// Hands one JSON to the page. Returns whether it was delivered (queued counts as `true`:
    /// the queue is a normal start-up state and must not truncate the batch).
    pub(crate) fn post(&mut self, value: serde_json::Value) -> bool {
        if self.closed {
            return false;
        }
        let text = value.to_string();
        let kind = super::outbound::classify(&value);
        if !self.ready {
            if self.queue.len() >= QUEUE_BUDGET {
                self.queue.pop_front();
                let waited = self.opened_at.elapsed().as_millis();
                crate::gui_log_line(&format!(
                    "dropping the oldest queued message: the page has not become ready after {waited}ms"
                ));
                // Queue full means the page never started: the user must see a message, not an
                // empty panel.
                if !self.reported_not_ready {
                    self.reported_not_ready = true;
                    if let Some(port) = &self.port {
                        port.show_error("the editor page did not load; see the plug-in log");
                    }
                }
            }
            self.queue.push_back((text, kind));
            return true;
        }
        self.deliver_text(&text, kind)
    }

    fn deliver_text(&mut self, text: &str, kind: super::outbound::OutboundKind) -> bool {
        let Some(port) = self.port.clone() else {
            // Port not attached: same as "not ready", but do not queue again (already flushed).
            return false;
        };
        if port.post_message(text) {
            self.post_failures = 0;
            self.outbound_bytes = self.outbound_bytes.saturating_add(text.len() as u64);
            self.outbound_by_kind[kind.slot()] =
                self.outbound_by_kind[kind.slot()].saturating_add(text.len() as u64);
            // Large messages get their own line: the only way to identify which message killed
            // the renderer.
            if text.len() >= BIG_MESSAGE_BYTES {
                // Include kind and view, or "which message is 1.9 MB" needs a source read.
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "gui_big_outbound",
                    format_args!(
                        "[gui] outbound big message bytes={} kind={} view={}",
                        text.len(),
                        kind.as_str(),
                        self.view_id
                    ),
                );
            }
            return true;
        }
        self.post_failures = self.post_failures.saturating_add(1);
        if self.post_failures >= POST_FAILURE_LIMIT && !self.dead {
            self.dead = true;
            crate::gui_log_line(&format!(
                "{} consecutive deliveries failed — the embedded page is gone",
                self.post_failures
            ));
        }
        false
    }

    /// Shared edit keys delivered by the host (Ctrl+C/X/V/Z/Y). Auto-repeat is deduplicated here
    /// ("pressed and not yet released" is Policy; the platform just forwards keys).
    #[cfg_attr(all(unix, not(target_os = "macos")), allow(dead_code))]
    pub(crate) fn forward_edit_key(&mut self, key: char, mods: i16, down: bool) -> bool {
        if self.closed {
            return false;
        }
        let repeat = if down {
            !self.forwarded_keys.insert(key)
        } else {
            if !self.forwarded_keys.contains(&key) {
                return false;
            }
            self.forwarded_keys.remove(&key);
            false
        };
        let value = serde_json::json!({"version":1,"viewId":self.view_id,"event":"plugin_keyboard",
            "payload":{"type":if down {"keydown"} else {"keyup"},"key":key.to_string(),
                "ctrlKey":true,"shiftKey":mods&1!=0,"altKey":mods&2!=0,"metaKey":mods&8!=0,"repeat":repeat}});
        self.post(value)
    }

    /// Closes the view: release "host Undo block still open" bookkeeping first (the host must not
    /// wait for a finish that never comes), then stop outbound delivery.
    pub(crate) fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.sink.closed.store(true, Ordering::Release);
        let documents = self
            .undo_document
            .iter()
            .cloned()
            .chain(self.undo_requests.values().cloned())
            .chain(
                self.host_replies
                    .values()
                    .map(|reply| reply.document.clone()),
            )
            .collect::<Vec<_>>();
        let view_id = self.view_id.clone();
        for document in documents.into_iter().filter_map(|doc| doc.upgrade()) {
            document.host_undo.release_view(&view_id);
        }
        // View destroyed: leader election must see this immediately, or a closed view keeps its
        // "has a view" priority until the next `host_heartbeat`.
        if let Ok(owner) = self.link.owner() {
            owner.set_view_attached(false);
        }
        self.port = None;
    }
}

/// Host-side 20 ms catch-up: private state notification and host Undo finish (host UI thread
/// only; see the `host_tick` call site in `view.rs` for GTK on a private thread).
pub(crate) fn host_tick(link: &Arc<crate::editor::routing::EditorLink>) {
    link.flush_dirty();
    if let Ok(owner) = link.owner() {
        if let Ok(document) = owner.editor_document() {
            document.host_undo.tick();
        }
    }
}

/// Host-main-thread periodic work: host clock, host Undo finish, `setDirty` flush. The private
/// state notification must precede a possibly-finishing Undo block. Callers: the
/// `host/reaper/host_timer` beat and the case A timer (the case B GTK timer must not touch it).
pub(crate) fn host_heartbeat() {
    use crate::host::work_budget::{round_robin, WorkBudget};
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    static LEADER_CURSOR: AtomicUsize = AtomicUsize::new(0);
    static FOLLOWER_CURSOR: AtomicUsize = AtomicUsize::new(0);
    static LINK_CURSOR: AtomicUsize = AtomicUsize::new(0);
    static LINKS_FIRST: AtomicBool = AtomicBool::new(false);
    let mut budget = WorkBudget::new(std::time::Duration::from_millis(2), 32);
    // One leader per document: round-robin over 53 instances visits each only every ~510 ms,
    // above the 500 ms "view timer recovery" threshold, which would reset document-level sampling
    // each time. Grouping keeps transport / inventory / model finish to one lane per document.
    let (leaders, followers) = crate::editor::routing::live_document_leaders();
    let links = crate::editor::routing::live_links();
    // Alternate the two key lanes so a busy one cannot starve the other (Undo finish sits on
    // the link lane).
    if LINKS_FIRST.fetch_xor(true, Ordering::Relaxed) {
        round_robin(&links, &LINK_CURSOR, &mut budget, host_tick);
        round_robin(&leaders, &LEADER_CURSOR, &mut budget, |owner| {
            owner.refresh_host_transport_tick()
        });
    } else {
        round_robin(&leaders, &LEADER_CURSOR, &mut budget, |owner| {
            owner.refresh_host_transport_tick()
        });
        round_robin(&links, &LINK_CURSOR, &mut budget, host_tick);
    }
    // Non-leaders only sample their own bypass (an instance-level fact: each REAPER region has
    // its own FX state); transport, inventory and geometry are document-level, done by the leader.
    round_robin(&followers, &FOLLOWER_CURSOR, &mut budget, |owner| {
        owner.refresh_playback_facts_tick()
    });
}

/// Pushes one non-reply event (no id) to the page via `view_events`, sharing the yield
/// notification's exit and delivery discipline (at most 16 per tick, stop on failure).
fn push_view_event(state: &Rc<RefCell<EditorClient>>, event: &str, payload: serde_json::Value) {
    let view_id = state.borrow().view_id.clone();
    state.borrow_mut().view_events.push_back(serde_json::json!({
        "version": 1,
        "viewId": view_id,
        "event": event,
        "payload": payload,
    }));
}

/// Interval at which an unchanged readout is re-sent (200 ms): an event that never appears
/// looks like a dead channel, so the heartbeat makes "channel alive" observable.
const TRANSPORT_HEARTBEAT: std::time::Duration = std::time::Duration::from_millis(200);

/// Host says playing but the position has not moved this long: worth one evidence line (500 ms;
/// host samples at 30 Hz and pushes at 50 Hz, shorter would misreport normal reflow / disk I/O).
const TRANSPORT_FROZEN: std::time::Duration = std::time::Duration::from_millis(500);

/// Pushes the host transport to the page (an event, not a reply). Pushing instead of polling
/// removes the request-response latency; the readout is an atomic read with near-zero cost.
fn push_transport(state: &Rc<RefCell<EditorClient>>) {
    let link = state.borrow().link.clone();
    let Ok(owner) = link.owner() else { return };
    let Some(clock) = owner.host_clock() else {
        return;
    };
    let view = clock.read_view();
    let due = {
        let state = state.borrow();
        let changed = state.last_transport.is_none_or(|last| {
            (last.position_sec - view.position_sec).abs() > 1e-3
                || last.playing != view.playing
                || last.provenance != view.provenance
                || last.seek_pending != view.seek_pending
        });
        changed || state.last_transport_at.elapsed() >= TRANSPORT_HEARTBEAT
    };
    if !due {
        return;
    }
    let frozen_for = {
        let mut state = state.borrow_mut();
        let now = std::time::Instant::now();
        if !state.last_transport_position.is_finite()
            || (state.last_transport_position - view.position_sec).abs() > 1e-4
        {
            state.last_transport_move_at = now;
        }
        state.last_transport_position = view.position_sec;
        let frozen = if view.playing && !view.seek_pending {
            now.duration_since(state.last_transport_move_at)
        } else {
            std::time::Duration::ZERO
        };
        state.last_transport = Some(view);
        state.last_transport_at = now;
        frozen
    };
    // The three causes of a stuck cursor look alike in logs: write source, age and window
    // together; a recovery line with `after_ms` closes the pair.
    if frozen_for >= TRANSPORT_FROZEN {
        let first = state.borrow_mut().transport_pinned_since.is_none();
        if first {
            state.borrow_mut().transport_pinned_since =
                Some(std::time::Instant::now() - frozen_for);
            // INFO (cannot use the rate limiter): one line per stall, on the state edge.
            log::info!(
                "[transport] pinned: the host reports playing but the position has not moved for {} ms ({}); the editor keeps extrapolating at 1x",
                frozen_for.as_millis(),
                view.to_json(clock.duration(), true)
            );
        }
    } else if let Some(since) = state.borrow_mut().transport_pinned_since.take() {
        // No rate limit here: this line appears once per stall -> recovery (the start is
        // `take`n), and a limiter key would swallow the second recovery.
        log::info!(
            "[transport] pinned: reason=recovered after_ms={} (the position is advancing again)",
            since.elapsed().as_millis()
        );
    }
    // Same shape as `get_playback_state`. A frozen position makes the frontend stop
    // extrapolating via its `waiting_for_render` semantics; `waiting_reason` says who waits.
    let mut payload = view.to_json(clock.duration(), true);
    if frozen_for >= TRANSPORT_FROZEN {
        payload["waiting_for_render"] = serde_json::json!(true);
        payload["waiting_reason"] = serde_json::json!("host_position_frozen");
    }
    push_view_event(state, "transport", payload);
}

/// Grace period over and still unbound: try the "only live instance" fallback once (some hosts
/// never complete the `IConnectionPoint` handshake; retrying would hide the original cause).
fn try_route_fallback(
    state: &Rc<RefCell<EditorClient>>,
    link: &Arc<crate::editor::routing::EditorLink>,
) {
    if link.is_bound() {
        return;
    }
    let already_tried = {
        let state = state.borrow();
        if state.closed || state.route_fallback_tried {
            return;
        }
        if state.opened_at.elapsed() < ROUTE_GRACE {
            return;
        }
        state.route_fallback_tried
    };
    if already_tried {
        return;
    }
    state.borrow_mut().route_fallback_tried = true;
    match crate::editor::routing::bind_sole_owner(link) {
        Ok(()) => {
            // Warn: not an error, but a host fact that must be readable from logs (this host did
            // not complete the VST3 editor handshake; this instance works via the fallback).
            log::warn!("[gui] editor route bound without the host handshake (sole live instance)");
            // Make the page re-read bootstrap: capability bits and hostKind depend on whether an
            // owner exists.
            let payload = bootstrap_json(link, &state.borrow().view_id);
            push_view_event(state, "plugin_bootstrap_changed", payload);
        }
        Err(error) => {
            log::warn!("[gui] editor route still unbound after {ROUTE_GRACE:?}: {error}");
            link.note_route_failure(error.to_string());
            push_view_event(
                state,
                "editor_route_notice",
                serde_json::json!({
                    "state": link.route_state().as_str(),
                    "reason": error.to_string(),
                }),
            );
        }
    }
}

/// Periodic work touching only client state: calls no host API, so it may run on any thread.
/// Separate from `host_heartbeat` so case B keeps working on the GTK timer.
pub(crate) fn ui_tick(state: &Rc<RefCell<EditorClient>>) {
    let link = state.borrow().link.clone();
    try_route_fallback(state, &link);
    if let Ok(owner) = link.owner() {
        owner.note_editor_tick();
        // The only observation point independent of host timing; each stalled import is reported
        // once (see `take_stalled_imports`).
        if let Some(session) = owner.existing_editor_session() {
            session.report_stalled_imports();
        }
        if owner.take_bootstrap_changed() {
            if let Some(session) = owner.existing_editor_session() {
                let view_id = state.borrow().view_id.clone();
                session.emit("plugin_bootstrap_changed", bootstrap_json(&link, &view_id));
            }
        }
        let reading = owner.transport_reading();
        let effects = state
            .borrow_mut()
            .relay
            .tick(std::time::Instant::now(), reading);
        apply_relay_effects(state, effects);
    }
}

pub(crate) fn tick(state: &Rc<RefCell<EditorClient>>) {
    // The view beat is also on the host UI thread (see host::thread_mark).
    let _host_thread = crate::host::RoleGuard::enter(crate::host::HostThreadRole::ViewTimer);
    ui_tick(state);
    host_heartbeat();
    push_transport(state);
    report_outbound(state);
    if !state.borrow().closed {
        pump(state);
    }
}

/// Logs one line per [`OUTBOUND_REPORT_EVERY`] with the bytes sent to the page in that window
/// (increment, not total: only the slope exposes "full timeline resent on every host change").
fn report_outbound(state: &Rc<RefCell<EditorClient>>) {
    let mut state = state.borrow_mut();
    if state.closed || state.outbound_bytes == state.outbound_reported {
        return;
    }
    let elapsed = state.outbound_at.elapsed();
    if elapsed < OUTBOUND_REPORT_EVERY {
        return;
    }
    let delta = state.outbound_bytes - state.outbound_reported;
    state.outbound_reported = state.outbound_bytes;
    let mut kind_deltas = [0_u64; 3];
    for slot in 0..3 {
        kind_deltas[slot] = state.outbound_by_kind[slot] - state.outbound_reported_by_kind[slot];
        state.outbound_reported_by_kind[slot] = state.outbound_by_kind[slot];
    }
    state.outbound_at = std::time::Instant::now();
    let per_sec = delta as f64 / elapsed.as_secs_f64().max(0.001);
    drop(state);
    hifishifter_kernel::log_limiter::emit_limited_key(
        log::Level::Warn,
        "gui_outbound",
        format_args!(
            "[gui] outbound bytes={} over {:.1}s ({:.0} B/s) reply={} state={} bulk={}",
            delta,
            elapsed.as_secs_f64(),
            per_sec,
            kind_deltas[0],
            kind_deltas[1],
            kind_deltas[2]
        ),
    );
}

pub(crate) fn pump(state: &Rc<RefCell<EditorClient>>) {
    let link = state.borrow().link.clone();
    let (mut replies, events, dropped) = {
        let state = state.borrow();
        if state.closed {
            return;
        }
        let replies = state
            .replies
            .try_iter()
            .take(super::outbound::OUTBOUND_BATCH_REPLIES)
            .collect::<Vec<_>>();
        // Drain the queue (not 64 per beat): spreading a backlog over many beats blocks the host
        // thread on each, and coalescing only helps after draining (100 state events become 1).
        let (events, dropped) = super::outbound::coalesce_events(
            state.events.try_iter().collect::<Vec<_>>(),
            super::outbound::OUTBOUND_BATCH_BYTES,
        );
        (replies, events, dropped)
    };
    if dropped > 0 {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "gui_outbound_coalesced",
            format_args!("[gui] outbound coalesced: dropped {dropped} superseded event(s)"),
        );
    }
    // While the host model / PCM is not ready, keep the original Promise. Only queue actor reads;
    // no file I/O or inference on the UI thread.
    replies.retain_mut(|reply| {
        let Some(id)=reply["id"].as_u64() else {return true;};
        // Media copy first crosses the actor write barrier; no EditorClient borrow during the
        // call. One `get` (not `[&id]`: an `Index` panic inside the host process).
        let action={let state=state.borrow();state.host_replies.get(&id).and_then(|host|{
            host.action.clone().map(|action|(action,host.document.clone(),host.lease,host.editor.clone(),state.sink.clone(),state.view_id.clone()))})};
        if let Some((action,weak,lease,editor,sink,view_id))=action.filter(|_|reply["ok"]==true) {
            let outcome=(||->Result<bool,String>{
                let document=weak.upgrade().ok_or("media document closed")?;
                if state.borrow().host_replies.get(&id).is_some_and(|host|std::time::Instant::now()>=host.until) {return Err("media request timed out".into());}
                let allowed=||link.authorize(&document).is_ok_and(|current|current==lease);
                if !allowed() {return Err("media editor lease changed".into());}
                state.borrow_mut().host_replies.get_mut(&id).ok_or("media request closed")?.action=None;
                let owner=link.owner()?;
                if action.command=="copy_timeline_clips" {reply["value"]=crate::host::clipboard::copy(&owner,&editor,&action.input,&allowed)?;return Ok(true);}
                let host=owner.project_history_host().filter(|host|host.can_clipboard_items()).ok_or("host media clipboard API unavailable")?;
                let duplicated=action.command=="duplicate_clips_bulk";
                let pasted=action.command=="paste_timeline_clipboard"||duplicated;
                // Read-only plan preflight; create/delete only after native Undo begins, and a
                // failure must still finish the request.
                let paste=if duplicated {Some(crate::host::clipboard::plan_duplicate(&owner,&editor,&action.input,&allowed)?)} else if pasted {Some(crate::host::clipboard::plan_paste(&owner,&editor,&action.input,&allowed)?)} else {None};
                let delete=if pasted {None} else {Some(crate::host::clipboard::plan_delete(&owner,&editor,&action.input,action.command=="remove_clip",&allowed)?)};
                document.host_undo.begin_request(&view_id,id,true,true,false,&host,&allowed)?;
                state.borrow_mut().undo_requests.insert(id,Arc::downgrade(&document));
                let receipt=if let Some(plan)=paste {crate::host::clipboard::execute_paste(&owner,plan,&allowed)?}
                    else {crate::host::clipboard::execute_delete(&owner,delete.unwrap(),&allowed)?};
                // Native writes are done; the read-only wait must not hold the host Undo block.
                state.borrow_mut().undo_requests.remove(&id);
                document.host_undo.finish_request(&view_id,id);
                state.borrow_mut().host_replies.get_mut(&id).ok_or("media view closed during write")?.media=Some(receipt);
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_inventory".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                Ok(false)
            })();
            match outcome {Ok(false)=>return false,Ok(true)=>{},Err(error)=>{reply["ok"]=serde_json::json!(false);reply["error"]=serde_json::json!(error);}}
        }
        // The host is called only after the Undo/Redo actor barrier; no EditorClient borrow is
        // held during that external call.
        let jump={let state=state.borrow();state.host_replies.get(&id).and_then(|host|{
            host.jump.map(|redo|(redo,host.document.clone(),host.lease,host.editor.clone(),state.sink.clone()))})};
        if let Some((jump,weak,lease,editor,sink))=jump {
            let result=(||->Result<bool,String>{
                let document=weak.upgrade().ok_or("undo document closed")?;
                if state.borrow().host_replies.get(&id).is_some_and(|host|std::time::Instant::now()>=host.until) {return Err("host history request timed out".into());}
                let allowed=||link.authorize(&document).is_ok_and(|current|current==lease);
                if !allowed() {return Err("undo editor lease changed".into());}
                if !document.host_undo.finish_for_history() {
                    editor.enqueue(crate::editor::session::UiRequest {id,command:"plugin_history_barrier".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                    return Ok(false);
                }
                let host=link.owner()?.project_history_host().ok_or("host history unavailable")?;
                match jump {HistoryJump::Undo=>{host.history_jump(false,&allowed)?;},HistoryJump::Redo=>{host.history_jump(true,&allowed)?;},HistoryJump::Position(index)=>{host.history_jump_to(index,&allowed)?;}}
                // `get_mut`, not `[&id]`/`unwrap`: `history_jump` is a host callback that may
                // re-enter and change `host_replies`; indexing would panic inside the host process.
                if let Some(entry)=state.borrow_mut().host_replies.get_mut(&id) {entry.jump=None;}
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_state".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                Ok(false)
            })();
            match result {Ok(false)=>return false,Ok(true)=>{},Err(error)=>{reply["ok"]=serde_json::json!(false);reply["error"]=serde_json::json!(error);}}
        }
        let mut state=state.borrow_mut();
        if let Some(host)=state.host_replies.get(&id) {
            let error=reply["error"].as_str().unwrap_or("").to_owned();
            // Import success must be a fact the host already confirmed, not one that appears only
            // at a session boundary (REAPER builds ARA regions at `beginEditing`).
            let import_state=match host.imported.as_ref(){
                None=>ImportState::Idle,
                Some(item)=>match host.document.upgrade(){
                    None=>ImportState::Absent,
                    Some(doc)=>match doc.clip_for_host_item(item){
                        Some(clip)=>ImportState::Bound(host.editor.ui_clip_id(&clip)),
                        None=>match doc.gui_clip_for_host_item(item){
                            Some(clip)=>ImportState::Inventory(host.editor.ui_clip_id(&clip)),
                            None=>ImportState::Absent,
                        },
                    },
                },
            };
            let imported=match &import_state{ImportState::Bound(clip)|ImportState::Inventory(clip)=>Some(clip.clone()),_=>None};
            let in_payload=|clip:&str|reply["value"]["clips"].as_array().is_some_and(|clips|clips.iter().any(|entry|entry["id"].as_str()==Some(clip)));
            // Import success = the item exists; the pending-import ledger
            // (`DocumentSession::publish_pending_imports`) promotes it later. Only decide whether
            // the frontend draws the hatched placeholder first.
            let import_pending=match &import_state{
                ImportState::Absent=>true,
                ImportState::Bound(clip)=>!in_payload(clip),
                ImportState::Inventory(_)=>true,
                ImportState::Idle=>false,
            };
            // I-E2: the authority of a successful write is the value we wrote, not the host echo
            // (an echo differing from `after` only logs); the written bits are overlaid with
            // `after` before the payload reaches the frontend, or it would snap back.
            if reply["ok"] == true {
                if let Some(geometry) = host.geometry.as_ref() {
                    let diverged = geometry.divergences(&reply["value"]);
                    if !diverged.is_empty() {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Warn,
                            "host.write.echo-divergence",
                            format_args!(
                                "[host] write echo diverged from the applied snapshot after a successful write: {}",
                                diverged.join("; ")
                            ),
                        );
                    }
                    // Name the gain layer in a divergence (item / take / payload projection);
                    // only printed for gain-type divergences.
                    if let Some(layers) = geometry.gain_layers(&reply["value"]) {
                        hifishifter_kernel::log_limiter::emit_limited_key(
                            log::Level::Warn,
                            "host.gain.layers",
                            format_args!("[host] gain layers: {layers}"),
                        );
                    }
                    geometry.overlay(&mut reply["value"]);
                }
            }
            let split_waiting=reply["ok"]==true&&host.split.as_ref().is_some_and(|split|!host.document.upgrade().is_some_and(|doc|split.matches(&doc,&host.editor.namespace,&mut reply["value"])));
            let media_waiting=reply["ok"]==true&&host.media.as_ref().is_some_and(|media|!host.document.upgrade().is_some_and(|doc|media.matches(&doc,&host.editor.namespace,&mut reply["value"])));
            let now = std::time::Instant::now();
            let retryable = split_waiting
                || media_waiting
                || reply["ok"] == false
                    && (crate::editor::errors::is_retryable_host_conflict(&error)
                        || error.contains(crate::editor::errors::HOST_PCM_UNAVAILABLE)
                        || error.contains(crate::editor::errors::HOST_MODEL_NOT_READY));
            // Backoff: re-deliver only when due and within budget; the budget stops failures that
            // never converge, `until` stops slow hosts.
            let can_retry = host.attempts < HOST_REPLY_RETRY_BUDGET && now >= host.next_attempt;
            // Hoist the command name: the "re-delivery blocked" line must name the command and has
            // two exits.
            let command = if host.media.is_some() {
                "get_timeline_inventory"
            } else {
                "get_timeline_state"
            };
            if retryable && now < host.until && can_retry {
                let allowed = host.document.upgrade().is_some_and(|doc| {
                    state
                        .link
                        .authorize(&doc)
                        .is_ok_and(|lease| lease == host.lease)
                });
                let editor = host.editor.clone();
                let sink = state.sink.clone();
                let link = state.link.clone();
                let enqueued = allowed
                    && editor
                        .enqueue(crate::editor::session::UiRequest {
                            id,
                            command: command.into(),
                            args: serde_json::json!({}),
                            sink,
                            link: Some(link),
                        })
                        .is_ok();
                if enqueued {
                    // Separate mutable borrow to advance the backoff (the read borrow ended above).
                    if let Some(host) = state.host_replies.get_mut(&id) {
                        host.attempts = host.attempts.saturating_add(1);
                        host.next_attempt = now + host_reply_retry_backoff(host.attempts);
                    }
                    return false;
                }
                // Criterion holds but cannot be queued (lease changed or actor queue rejected):
                // retrying will not help, so log why (see `report_reply_finalized_without_retry`).
                report_reply_finalized_without_retry(id, if allowed { "queue" } else { "lease" }, command);
            } else if retryable {
                report_reply_finalized_without_retry(
                    id,
                    if host.attempts >= HOST_REPLY_RETRY_BUDGET { "budget" } else { "window" },
                    command,
                );
            }
            if split_waiting {reply["ok"]=serde_json::json!(false);reply["error"]=serde_json::json!("item was split in the host but both clips have not caught up; host Undo remains available");}
            if media_waiting {reply["ok"]=serde_json::json!(false);reply["error"]=serde_json::json!("media was edited in the host but its GUI/ARA identities have not caught up; host Undo remains available");}
            // Import terminal state: the item existing is success; `import_pending` only picks
            // placeholder vs waveform. Written only when the reply itself succeeded.
            if reply["ok"] == true {
                if let Some(item) = host.imported.as_deref() {
                    reply["value"]["imported_item"] = serde_json::json!(item);
                    reply["value"]["import_pending"] = serde_json::json!(import_pending);
                }
                if let Some(clip) = imported.as_deref() {
                    reply["value"]["imported_clip_id"] = serde_json::json!(clip);
                }
            }
            if host.imported.is_some() {
                // `item=` links this line to the request line (same evidence chain).
                log::info!(
                    "[import] item={} state={} clip={} ok={} pending={}",
                    host.imported.as_deref().unwrap_or("-"),
                    match &import_state{ImportState::Bound(_)=>"region-bound",ImportState::Inventory(_)=>"inventory-only",ImportState::Absent=>"absent",ImportState::Idle=>"idle"},
                    imported.as_deref().unwrap_or("-"),
                    reply["ok"],
                    reply["value"]["import_pending"],
                );
            }
            // The override value must be the last step: all post-processing above targets the
            // timeline payload, and this command supplies its own value.
            if let Some(value) = host.value.as_ref() {
                reply["value"] = value.clone();
            }
        }
        let done_history=state.history_requests.remove(&id);let view_id=state.view_id.clone();
        let finished_undo=state.undo_requests.remove(&id).and_then(|document|document.upgrade());
        let document=state.host_replies.remove(&id).and_then(|host|host.document.upgrade());state.pending.remove(&id);drop(state);
        if let Some(document)=finished_undo {document.host_undo.finish_request(&view_id,id);}
        if done_history {if let Some(document)=document {document.host_undo.finish_history(&view_id,id);}}
        true
    });
    // Yield events share the reply exit. Take 16 at a time so one stuck `PostWebMessageAsJson`
    // cannot swallow the whole batch.
    {
        let mut state = state.borrow_mut();
        let mut taken = 0;
        while taken < 16 {
            match state.view_events.pop_front() {
                Some(event) => {
                    replies.push(event);
                    taken += 1;
                }
                None => break,
            }
        }
    }
    replies.extend(events);
    let history = link.owner().ok().and_then(|owner| {
        let document = owner.editor_document().ok()?;
        let lease = link.authorize(&document).ok()?;
        let host = owner.project_history_host()?;
        let allowed = || {
            link.authorize(&document)
                .is_ok_and(|current| current == lease)
        };
        let token = host.history_token(&allowed).ok()?;
        let identity = link.route_identity()?;
        let key = (identity.0, identity.1, token.0, token.1);
        if let Some((_, cached)) = state
            .borrow()
            .history_cache
            .as_ref()
            .filter(|(known, _)| *known == key)
        {
            return Some(cached.clone());
        }
        let value = host.project_history(&allowed).ok()?;
        state.borrow_mut().history_cache = Some((key, value.clone()));
        Some(value)
    });
    if let Some(history) = &history {
        for response in &mut replies {
            if response["event"] == "history_state" {
                response["payload"] = history.clone();
            }
            if response["value"]["clips"].is_array() {
                response["value"]["undo_depth"] = history["undoDepth"].clone();
                response["value"]["redo_depth"] = history["redoDepth"].clone();
            }
        }
        let changed = state.borrow().last_history.as_ref() != Some(history);
        if changed {
            state.borrow_mut().last_history = Some(history.clone());
            replies.push(serde_json::json!({"version":1,"viewId":state.borrow().view_id,"event":"history_state","payload":history}));
        }
    }
    for response in replies {
        let bytes = response.to_string().len();
        let response = if bytes > RESPONSE_BUDGET {
            serde_json::json!({
                "version": 1,
                "viewId": response["viewId"],
                "id": response["id"],
                "command": response["command"],
                "ok": false,
                "error": "native response budget exceeded",
                "code": "payload_too_large",
                "bytes": bytes,
                "limit": RESPONSE_BUDGET,
            })
        } else {
            response
        };
        if !state.borrow_mut().post(response) {
            break;
        }
    }
}
/// Sends a playback request to the ARA model thread. `Ok(true)` = queued (runs on the host's
/// next model callback), `Ok(false)` = accepted on the spot; both are success for the caller.
fn request_host_playback(
    endpoint: &crate::render::document::PlaybackEndpoint,
    request: crate::editor::host_threads::PlaybackRequest,
) -> Result<bool, String> {
    // The ticket domain follows the endpoint: supersession applies within one ARA document only
    // (see PlaybackEndpoint::supersession).
    match crate::editor::host_threads::on_ara_model(
        endpoint.supersession.clone(),
        endpoint.thread,
        endpoint.handle.clone(),
        request,
    ) {
        Ok(Ok(())) => Ok(false),
        // Host rejected it (lease revoked / invalid position / wrong thread / superseded): report.
        Ok(Err(reason)) => Err(reason),
        Err(crate::editor::host_threads::ModelThreadError::Queued) => Ok(true),
        Err(error) => Err(error.message()),
    }
}

/// Executes the side effects declared by the yield state machine (delivery, bookkeeping, one
/// diagnostic line); `host_key_relay::Arbiter` stays pure.
fn apply_relay_effects(state: &Rc<RefCell<EditorClient>>, effects: Vec<host_key_relay::Effect>) {
    for effect in effects {
        match effect {
            host_key_relay::Effect::Trace(trace) => {
                let fidelity = state.borrow().relay.fidelity();
                log_relay(&format!("fidelity={} {}", fidelity.as_str(), trace));
            }
            host_key_relay::Effect::Escape { action, stroke } => {
                // Consistency gate: entry B (unbound key) re-checks natively that the plugin does
                // not own the key; entry A is exempt (see `OwnedStrokes::blocks_unbound_relay`).
                if state.borrow().owned.blocks_unbound_relay(&action, &stroke) {
                    refuse_relay(state, &action, "owned-key");
                    continue;
                }
                let result = {
                    let mut state = state.borrow_mut();
                    // The handle is valid after `WM_NCCREATE`; no key can be pressed earlier.
                    let window = state.window;
                    let previous = state.previous_focus;
                    // The preference is asked here: it is per-key bookkeeping and only the state
                    // machine knows the observation-window verdict.
                    let prefer_injected = state.relay.prefers_injected(stroke.code);
                    state
                        .escape
                        .escape(window, Some(previous), &stroke, prefer_injected)
                };
                match result {
                    Ok((target, fidelity)) => {
                        {
                            let mut state = state.borrow_mut();
                            state.relay_stats.posted += 1;
                            state.relay_stats.by_target[target_slot(target)] += 1;
                        }
                        log_relay(&format!(
                            "fidelity={} code={} target={} relayed",
                            fidelity.as_str(),
                            stroke.code.as_str(),
                            target.as_str()
                        ));
                    }
                    // Not delivered: log the structured reason (no user-facing message).
                    Err(error) => refuse_relay(state, &action, error.as_str()),
                }
            }
        }
    }
}

/// Yield failure: one log line only (evidence belongs to logs and the diagnostics bundle, see the
/// `hostKeyRelay` readout).
fn refuse_relay(state: &Rc<RefCell<EditorClient>>, action: &str, reason: &str) {
    {
        let stats = &mut state.borrow_mut().relay_stats;
        stats.refused[RelayStats::slot(reason)] += 1;
        stats.last_reason = Some(reason.to_owned());
    }
    log_relay(&format!("action={action} refused reason={reason}"));
}

fn target_slot(target: host_key_relay::TargetKind) -> usize {
    match target {
        host_key_relay::TargetKind::Focus => 0,
        host_key_relay::TargetKind::PreviousFocus => 1,
        host_key_relay::TargetKind::RootOwner => 2,
    }
}

/// Whether the action's effect shows in the host's playback state (the only family the probe
/// can verify via `Reading { playing }`).
fn relay_observable(action: &str) -> bool {
    matches!(action, "playback.toggle" | "playback.stop") || action.starts_with("transport.")
}

/// Yield diagnostic log, graded by meaning (failures / refusals at low levels), rate-limited per
/// text bucket (one line per 10 s) because refusals bypass the state machine's limits.
fn log_relay(text: &str) {
    let failure = text.contains("failed")
        || text.contains("rejected")
        || text.contains("refused")
        || text.contains("denied");
    hifishifter_kernel::log_limiter::emit_limited_key(
        if failure {
            log::Level::Warn
        } else {
            log::Level::Debug
        },
        &format!("relay:{text}"),
        format_args!("[relay] {text}"),
    );
}
/// Capability flags injected at WebView start (`window.__HFS_PLUGIN_BOOTSTRAP__`); host write
/// capabilities live only in `host_capabilities`
/// ([`crate::render::extension::ExtensionOwner::effective_host_capabilities`]).
#[derive(Clone, Copy, Debug)]
struct BootstrapFlags {
    /// Host offers ARA playback requests (`ARAPlaybackControllerInterface`); distinct from
    /// `HostCapabilities::transport` (readouts).
    transport_control: bool,
    /// Fade axis set: `Some("legacy")` (<= 7.80) or `Some("continuous")` (>= 7.81, curvature / S);
    /// `None` = unreadable, frontend stays read-only (`hifishifter_kernel::fade_axes`).
    fade_axes: Option<&'static str>,
    /// Undo history carrier: `"host"` or `"local"` (`label` is a localized op key locally, a
    /// verbatim host string otherwise).
    history_backend: &'static str,
    /// Current backend identity: `"reaper"` or `"ara_only"`. Clip geometry is read-only on
    /// non-REAPER hosts (ARA 2.0), so the frontend shows a read-only banner.
    host_kind: &'static str,
    host_capabilities: hifishifter_kernel::editor::host::HostCapabilities,
    /// Capture-path observation bits (`None` for other backends): what the host actually did.
    capture_caps: Option<CaptureBootstrap>,
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureBootstrap {
    /// Host supplied a usable `ProcessContext`: the only hard prerequisite for recording.
    saw_context: bool,
    saw_input: bool,
    /// Host went through `kOffline` (bounce / export), the best Capture path.
    saw_offline: bool,
    can_capture: bool,
}

impl BootstrapFlags {
    fn to_json(self, view_id: &str) -> serde_json::Value {
        serde_json::json!({
            "version": 1,
            "viewId": view_id,
            "transportControl": self.transport_control,
            "fadeAxes": self.fade_axes,
            "historyBackend": self.history_backend,
            // Backend identity and capabilities; the only source of write capability.
            "hostKind": self.host_kind,
            "hostCapabilities": self.host_capabilities,
            // Capture observation bits (null for other backends): the frontend picks guidance.
            "captureCaps": self.capture_caps,
            // Constant true, not `mediaImport`: `move_private_track` needs no host write power.
            "trackGrouping": true,
        })
    }
}

/// Capability snapshot of the view bootstrap; shared with the CLAP shell (no `EditorLink`).
pub fn bootstrap_capabilities(
    owner: Option<&std::sync::Arc<crate::render::extension::ExtensionOwner>>,
    view_id: &str,
) -> serde_json::Value {
    // Settle the form first: the window may open within the ARA binding grace period, and
    // without demand evaluation `hostKind` would stick at `ara_only`.
    if let Some(owner) = owner {
        owner.resolve_binding_mode();
    }

    let mut payload = BootstrapFlags {
        transport_control: owner
            .as_ref()
            .is_some_and(|owner| owner.host_playback().is_some()),
        fade_axes: owner
            .as_ref()
            .and_then(|owner| owner.host_fade_axes())
            .map(|axes_new| if axes_new { "continuous" } else { "legacy" }),
        history_backend: owner
            .as_ref()
            .map_or("local", |owner| owner.history_backend()),
        host_kind: owner
            .as_ref()
            .map(|owner| owner.host_backend().kind().as_str())
            .unwrap_or("ara_only"),
        capture_caps: owner
            .as_ref()
            .filter(|owner| {
                owner.host_backend().kind() == hifishifter_kernel::editor::host::HostKind::Capture
            })
            .map(|owner| {
                let status = owner.capture().status();
                CaptureBootstrap {
                    saw_context: status.saw_context,
                    saw_input: status.saw_input,
                    saw_offline: status.saw_offline,
                    can_capture: status.saw_context,
                }
            }),
        host_capabilities: owner
            .as_ref()
            .map(|owner| owner.effective_host_capabilities())
            .unwrap_or_else(hifishifter_kernel::editor::host::HostCapabilities::none),
    }
    .to_json(view_id);
    // The ARA discovery readout lives in the shared bootstrap: whether the host treats this as an
    // ARA plugin is format-independent (one shared diagnostics atomic).
    payload["araDiscovery"] = crate::diagnostics::ara_discovery_json();
    // Route state: lets the frontend tell "still waiting for the host" from "host never
    // connected". Kept out of `BootstrapFlags`, a `Copy` capability snapshot.
    payload
}

pub(crate) fn bootstrap_json(
    link: &crate::editor::routing::EditorLink,
    view_id: &str,
) -> serde_json::Value {
    let owner = link.owner().ok();
    let mut payload = bootstrap_capabilities(owner.as_ref(), view_id);
    // Route state: lets the frontend tell "still waiting for the host" from "host never
    // connected". Kept out of `BootstrapFlags`, a `Copy` capability snapshot.
    payload["editorRoute"] = serde_json::json!({
        "state": link.route_state().as_str(),
        "reason": link.route_failure(),
    });
    payload
}

/// One page message: validate, rewrite a few commands in place (`group_clips` /
/// `close_track_gaps` / `rename_clip_take`; platform-independent), dispatch.
pub(crate) fn on_message(state: &Rc<RefCell<EditorClient>>, text: &str) {
    // Host-thread mark: the message callback runs on the host UI thread (host::thread_mark).
    let _host_thread = crate::host::RoleGuard::enter(crate::host::HostThreadRole::WebView);
    // Each early return leaves one rate-limited line ("did the command arrive" blind spot).
    let view_id = {
        let state = state.borrow();
        if state.closed {
            hifishifter_kernel::log_limiter::emit_limited(
                log::Level::Warn,
                file!(),
                line!(),
                format_args!("[gui] message dropped: the editor client is already closed"),
            );
            return;
        }
        state.view_id.clone()
    };
    let Some(mut request) = protocol::parse_request(text, &view_id) else {
        // No payload: it may be anything (probe, old message, truncated JSON); length is enough.
        hifishifter_kernel::log_limiter::emit_limited(
            log::Level::Warn,
            file!(),
            line!(),
            format_args!(
                "[gui] message rejected: not a plugin request ({} bytes, view={view_id})",
                text.len()
            ),
        );
        return;
    };
    let Some(id) = request["id"].as_u64() else {
        hifishifter_kernel::log_limiter::emit_limited(
            log::Level::Warn,
            file!(),
            line!(),
            format_args!(
                "[gui] message rejected: no request id (command={})",
                request["command"].as_str().unwrap_or("?")
            ),
        );
        return;
    };
    // Periodic memory self-report of the page: not in the command table (`protocol::PAGE_HEAP`).
    // Malformed readings are swallowed: this is a diagnostics channel, not a functional one.
    if request["command"] == protocol::PAGE_HEAP {
        let args = &request["args"];
        let field = |name: &str| args[name].as_f64().filter(|v| *v >= 0.0).unwrap_or(0.0) as u64;
        let used = field("usedBytes");
        let total = field("totalBytes");
        let nodes = field("nodes");
        let resources = field("resources");
        {
            let mut state = state.borrow_mut();
            state.on_page_heap(used, total, nodes, resources);
            // A reply is required: an unanswered `invoke` hangs to the 30 s timeout holding a slot.
            state.post(
                serde_json::json!({"version":1,"viewId":view_id,"id":id,"ok":true,
                "value":serde_json::Value::Null}),
            );
        }
        return;
    }

    // The page's first message: consumed in place (`protocol::PAGE_READY`).
    if request["command"] == protocol::PAGE_READY {
        // Reply: the frontend sends it via `invoke`, which hangs to the 30 s timeout otherwise.
        let mut state = state.borrow_mut();
        state.on_page_ready();
        state.post(
            serde_json::json!({"version":1,"viewId":view_id,"id":id,"ok":true,
            "value":serde_json::Value::Null}),
        );
        return;
    }

    // Group / ungroup still use the same host item setter and Undo block; the UI string groupId
    // maps to a bounded REAPER I_GROUPID.
    if matches!(
        request["command"].as_str(),
        Some("group_clips") | Some("ungroup_clips")
    ) {
        let ids = request["args"]["clipIds"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if ids.is_empty() || ids.len() > 512 || ids.iter().any(|id| id.as_str().is_none()) {
            // An explicit error instead of silently dropping: `invoke` would hang to the 30 s
            // timeout.
            state.borrow_mut().post(
                serde_json::json!({"version":1,"viewId":view_id,"id":id,"ok":false,
                "error":"group_clips requires 1..512 string clip ids"}),
            );
            return;
        }
        let group = if request["command"] == "ungroup_clips" {
            0_i32
        } else {
            let names = ids
                .iter()
                .filter_map(|id| id.as_str())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            host_group_id_for(&names)
        };
        request["command"] = serde_json::json!("set_clips_state_bulk");
        request["args"] = serde_json::json!({"updates":ids.into_iter().map(|id|serde_json::json!({"clipId":id,"hostGroupId":group})).collect::<Vec<_>>(),"checkpoint":true});
    }
    if request["command"] == "close_track_gaps" {
        let track = request["args"]["trackId"].as_str().unwrap_or("").to_owned();
        let from = request["args"]["fromSec"].as_f64().unwrap_or(f64::NAN);
        let link = state.borrow().link.clone();
        // Do not take `editor.timeline` on the host UI thread (ABBA with the actor's delivery);
        // read the lock-free clip index (one Arc clone, never held across `post_message`).
        if let Ok(owner) = link.owner() {
            if let Some(editor) = owner.existing_editor_session() {
                let clips = editor.ui_index().clips.clone();
                let rows = clips
                    .iter()
                    .filter(|clip| clip.track_id == track)
                    .map(|clip| (clip.id.clone(), clip.start_sec, clip.length_sec))
                    .collect::<Vec<_>>();
                let moves = hifishifter_kernel::state::close_track_gaps_moves_from(&rows, from);
                request["command"] = if moves.is_empty() {
                    serde_json::json!("get_timeline_state")
                } else {
                    serde_json::json!("move_clips")
                };
                request["args"] = if moves.is_empty() {
                    serde_json::json!({})
                } else {
                    serde_json::json!({"moves":moves})
                };
            }
        }
    }
    if request["command"] == "rename_clip_take" {
        let clip_id = request["args"]["clipId"].as_str().unwrap_or("").to_owned();
        let take_id = request["args"]["takeId"].as_str().unwrap_or("").to_owned();
        let name = request["args"]["name"].as_str().unwrap_or("").to_owned();
        let link = state.borrow().link.clone();
        if let Ok(owner) = link.owner() {
            // As in `close_track_gaps`: no timeline lock here.
            if let Some(editor) = owner.existing_editor_session() {
                let clips = editor.ui_index().clips.clone();
                let active = clips
                    .iter()
                    .find(|clip| clip.id == clip_id)
                    .and_then(|clip| clip.active_take_id.clone());
                if active.as_deref() == Some(take_id.as_str()) {
                    // Only the active take's name reaches the host (`set_clip_state{name}` writes
                    // the item's current take name; ARA only knows the active take).
                    request["command"] = serde_json::json!("set_clip_state");
                    request["args"] = serde_json::json!({"clipId":clip_id,"name":name,"checkpoint":request["args"]["checkpoint"]});
                } else {
                    // Explicit error rather than the catch-all: "only the current take can be
                    // renamed" is actionable, "command unavailable" is not.
                    state.borrow_mut().post(serde_json::json!({"version":1,"viewId":view_id,"id":id,"ok":false,
                    "error":"only the active take can be renamed in the plug-in; switch to it in the host first"}));
                    return;
                }
            }
        }
    }
    // Per-take direction (reverse) and channel mode land by take GUID without changing take
    // structure; rewritten into `set_clip_state` host fields so preflight, Undo, rollback and the
    // completion gate apply.
    if matches!(
        request["command"].as_str(),
        Some("set_clip_take_reversed") | Some("set_clip_take_channel_mode")
    ) {
        let clip_id = request["args"]["clipId"].as_str().unwrap_or("").to_owned();
        let take_id = request["args"]["takeId"].as_str().unwrap_or("").to_owned();
        let checkpoint = request["args"]["checkpoint"].clone();
        let mut patch = serde_json::json!({"clipId": clip_id, "checkpoint": checkpoint});
        if request["command"] == "set_clip_take_reversed" {
            patch["hostTakeReversed"] = serde_json::json!({
                "takeId": take_id,
                "reversed": request["args"]["reversed"].as_bool().unwrap_or(false),
            });
        } else {
            patch["hostTakeChannelMode"] = serde_json::json!({
                "takeId": take_id,
                "channelMode": request["args"]["channelMode"].as_f64().unwrap_or(0.0),
            });
        }
        request["command"] = serde_json::json!("set_clip_state");
        request["args"] = patch;
    }
    // Dropped disk files are resolved to paths by the platform before this (see `gui/windows.rs`).
    // Normal commands only queue; the UI callback must not analyse, infer, read files or wait.
    let result = match request["command"].as_str() {
        // main.tsx awaits preferences before importing/mounting React. Do not put
        // that read behind session creation, PCM materialization, or inference.
        Some(command @ ("ui_kv_dump" | "get_ui_settings" | "get_log_settings")) =>
            Ok(crate::editor::commands::startup_settings(command).expect("startup settings command")),
        // Inline: the startup probe needs only owner atomics and must not queue behind the session.
        Some("plugin_ui_ready") => {
            if let Ok(owner)=state.borrow().link.owner(){owner.startup_stage(crate::startup::Stage::React);}
            crate::gui_log_line(&format!("React shell painted after {}ms", state.borrow().opened_at.elapsed().as_millis()));
            Ok(serde_json::json!({"ok":true}))
        }
        Some("plugin_health") => {
            let link = state.borrow().link.clone();
            // Route state and health snapshot share a source.
            link.owner().map(|owner| {
                let mut snapshot = owner.health_snapshot();
                snapshot["editorRoute"] = serde_json::json!({
                    "state": link.route_state().as_str(),
                    "reason": link.route_failure(),
                });
                snapshot
            })
        }
        Some("get_plugin_bootstrap") => {
            let state = state.borrow();
            Ok(bootstrap_json(&state.link, &state.view_id))
        }
        // Inline too: the status bar asks at start-up; read owner atomics only.
        Some("get_runtime_info") => {
            let link = state.borrow().link.clone();
            // Answer even without an `owner`, in the same shape (no red status bar).
            let health = link.owner().ok().map(|owner| owner.health_snapshot());
            let clip_count = health
                .as_ref()
                .and_then(|health| health["clip_count"].as_u64())
                .unwrap_or(0);
            let capture = health
                .as_ref()
                .and_then(|health| health["host_kind"].as_str())
                == Some("capture");
            Ok(serde_json::json!({
                "ok": true,
                "device": if capture { "Host / Capture" } else { "Host / ARA" },
                "model_loaded": health
                    .as_ref()
                    .and_then(|health| health["model_available"].as_bool())
                    .unwrap_or(false),
                "audio_loaded": clip_count > 0,
                "has_synthesized": false,
                "is_playing": false,
                "playback_target": serde_json::Value::Null,
                "gpu_backend": "",
                "clip_count": clip_count,
            }))
        }
        // Inline too: polled every 250 ms, before a session may exist.
        Some("plugin_get_apply_state") => {
            let link = state.borrow().link.clone();
            // Read the actor-written cache, not `editor.state()` (locks that the actor may hold
            // while it needs the GUI thread to pump: an ABBA on a 4 Hz poll).
            let payload = match link
                .owner()
                .ok()
                .and_then(|owner| owner.existing_editor_session())
            {
                Some(editor) => editor.apply_state(),
                None => crate::editor::session::EditorSession::busy_apply_state(),
            };
            Ok(payload)
        }
        Some("ping") => Ok(serde_json::json!({"ok":true,"mode":"plugin","view_id":view_id,
            "connected":state.borrow().link.owner().is_ok()})),
        Some("set_log_settings") => Ok(crate::editor::log_settings::set_log_settings(&request["args"])),
        // Inline too: copy is a user gesture that must reach the native clipboard at once.
        Some("write_clipboard_text") => {
            let result = crate::editor::commands::startup_clipboard_text(&request["args"]);
            Ok(result)
        }
        Some("log_frontend_error") => {
            log_frontend_error(&request["args"]);
            Ok(serde_json::Value::Null)
        }
        Some(command @ ("open_audio_dialog"|"open_audio_dialog_multi"))=>{
            let link=state.borrow().link.clone();( ||->Result<serde_json::Value,String>{
                let owner=link.owner()?;let document=owner.editor_document()?;let lease=link.authorize(&document)?;
                let host=owner.project_history_host().filter(|host|host.can_import_audio()).ok_or("host audio import is unavailable")?;
                let paths=host.pick_audio_paths(command=="open_audio_dialog_multi",&||link.authorize(&document).is_ok_and(|current|current==lease))?;
                Ok(if command=="open_audio_dialog_multi" {serde_json::json!({"ok":true,"canceled":paths.is_empty(),"paths":paths})}
                    else {serde_json::json!({"ok":true,"canceled":paths.is_empty(),"path":paths.first()})})
            })()
        },
        Some("pick_directory")=>{
            let (link,window)={let state=state.borrow();(state.link.clone(),state.window)};
            (||->Result<serde_json::Value,String>{
                let owner=link.owner()?;
                let identity=interaction_identity(&link)?;
                let editor=owner.editor_session()?;
                let path=crate::editor::browser_files::pick_directory(window)?;
                if !interaction_unchanged(&link,&identity) {return Err("folder picker editor lease changed".into());}
                match path {Some(path)=>Ok(serde_json::json!({"ok":true,"path":editor.grant_browser_directory(&path)?})),
                    None=>Ok(serde_json::json!({"ok":true,"canceled":true}))}
            })()
        },
        Some("import_audio_item")=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String>{
                if full {return Err("native import request budget exceeded".into());}
                let owner=link.owner()?;let document=owner.editor_document()?;let lease=link.authorize(&document)?;let editor=owner.editor_session()?;
                let input=&request["args"];let path=input["audioPath"].as_str().ok_or("audio path missing")?;
                if input["mediaAudioStreamIndex"].as_u64().is_some_and(|index|index!=0) {return Err("specific container audio stream import is not supported yet".into());}
                let track=input["trackId"].as_str().map(|id|editor.host_track_id(id)).transpose()?;
                let allowed=||link.authorize(&document).is_ok_and(|current|current==lease);
                let host=owner.project_history_host().ok_or("import project history missing")?;
                // A missing field = "host decides", `null` = "explicitly create a new track" (as in
                // the App's `import_audio_item`).
                let new_track=input["trackId"].is_null()&&input.as_object().is_some_and(|object|object.contains_key("trackId"));
                let requested=if new_track { "new" } else { track.as_deref().unwrap_or("none") }.to_owned();
                let existing=if new_track {None} else {Some(owner.audio_import_target(track.as_deref(),&allowed)?)};
                state.borrow_mut().undo_document=Some(Arc::downgrade(&document));
                // RAII: the undo group lives and dies with the host write (see
                // `UndoRequestGuard`); a missed finish keeps the host undo block open forever.
                let _undo = crate::host::undo::UndoRequestGuard::begin(
                    &document.host_undo,&view_id,id,true,true,false,&host,&allowed)?;
                // The guard is entered after `_undo` (Drop is reverse); its scope is exactly the
                // host write (`create_audio_track` + `import_audio`, which call ARA back
                // synchronously) and must end before the peak build (see `kick_peaks`).
                let (mut created, imported) = {
                    let _call = crate::host::HostCallGuard::enter("import_item");
                    let created=if new_track {Some(host.create_audio_track(std::path::Path::new(path).file_stem().and_then(|name|name.to_str()).unwrap_or("Imported audio"),None,&allowed)?)} else {None};
                    // I-P1: a new track (a sibling outside `ui_folder_tracks`) must be adopted in
                    // the same request, or the imported clip stays `state=absent`.
                    if let Some(track)=&created {document.adopt_track(track.target.inventory_guid());}
                    let imported=(||->Result<String,String>{
                        let target=existing.as_ref().or_else(||created.as_ref().map(|track|&track.target)).ok_or("import target missing")?;
                        target.import_audio(path,input["startSec"].as_f64().unwrap_or_else(||owner.clock.get().map(|clock|clock.read().0).unwrap_or(0.)),&allowed)
                    })();
                    (created, imported)
                };
                // The guard has exited: from here on is a new host call. Before the error branch:
                // only success needs peaks (on failure `CreatedItem::drop` deleted the item).
                if let Ok(item)=&imported {
                    let target=existing.as_ref().or_else(||created.as_ref().map(|track|&track.target));
                    if let Some(target)=target {
                        if let Err(error)=target.kick_peaks(item,&allowed) {
                            log::warn!("[import] peaks guid={item} failed: {error}");
                        }
                    }
                }
                let (imported,landed)=match imported {
                    Ok(item)=>{
                        let landed=created.as_ref().map(|track|track.target.inventory_guid().to_owned())
                            .or_else(||track.clone());
                        if let Some(track)=&mut created {track.commit();}
                        (item,landed)
                    }
                    Err(error)=>{
                        // The adoption record must live and die with the host track.
                        if let Some(track)=&created {document.unadopt_track(track.target.inventory_guid());}
                        return Err(error);
                    }
                };
                // Logged separately: `[import] state=...` gives the criterion, this line the
                // landing track; with the item GUID they form the evidence chain.
                log::info!(
                    "[import] requested={} track={} item={}",
                    requested,
                    landed.as_deref().unwrap_or("-"),
                    imported,
                );
                // Register the pending import: the item GUID is all the evidence of success; the
                // wait for ARA to claim it is the ledger's job (see `PendingImport`).
                document.begin_pending_import(crate::render::document::PendingImport {
                    item: imported.clone(),
                    source_path: path.to_owned(),
                    landed_track: landed.clone(),
                    requested_at: std::time::Instant::now(),
                    rounds: 0,
                    stall_reported: false,
                });
                log::info!(
                    "[import] pending item={} track={} source={} (requested={})",
                    imported,
                    landed.as_deref().unwrap_or("-"),
                    path,
                    requested,
                );
                owner.refresh_host_transport();editor.notify_timeline();
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_state".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                Ok(HostReply {editor,document:Arc::downgrade(&document),lease,until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:None,jump:None,imported:Some(imported),geometry:None,split:None,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        // Commit a MIDI edit and write it back to the host take (view layer: needs the host
        // thread and a host_undo block). The host's current content is the base and the patch's
        // `expectedHash` a CAS: conflicts are rejected. Pitch source: read host, change the source
        // / mute other notes, write back (keepIndices mute flags too), update session state.
        Some("set_midi_pitch_source")=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String>{
                if full {return Err("native pitch source request budget exceeded".into());}
                let owner=link.owner()?;
                let document=owner.editor_document().ok();
                let editor=owner.editor_session()?;
                let lease=document.as_ref().map(|document|link.authorize(document)).transpose()?;
                let allowed=||match (&document,&lease){
                    (Some(document),Some(lease))=>link.authorize(document).is_ok_and(|current|current==*lease),
                    _=>!owner.is_closed(),
                };
                let request: hifishifter_kernel::state::MidiPitchSourceRequest =
                    serde_json::from_value(request["args"].clone())
                        .map_err(|error|format!("invalid pitch source request: {error}"))?;
                let clip_id=request.clip_id.clone();
                let take_id=request.take_id.clone();
                let update=request.clone().into_update();
                if document.is_none(){let _=editor.refresh_host_midi_workspace(&owner);}
                let target=if document.is_some(){
                    let bare=clip_id.strip_prefix(&editor.namespace).unwrap_or(&clip_id);
                    owner.host_edit_target(bare)?
                }else{
                    editor.host_midi_write_target(&clip_id)?
                };
                let host_snapshot=target.read_midi_take(&allowed)?.ok_or("host MIDI take is unavailable")?;
                let mut base=host_snapshot.data.clone();
                let (current_source,current_preview)={
                    let index=editor.ui_index();
                    let clip=index.clip(&clip_id).ok_or("clip_not_found")?;
                    (clip.midi_pitch_source,clip.midi_preview)
                };
                base.pitch_source=current_source;
                if let Some(preview)=current_preview{base.preview=preview;}
                if let Some(expected)=update.expected_content_hash.as_deref().filter(|hash|!hash.is_empty()){
                    if base.content_hash!=expected{
                        return Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:Some(serde_json::json!({"ok":false,"error":"midi_pitch_source_stale"})),jump:None,imported:None,geometry:None,split:None,media:None,action:None});
                    }
                }
                let mut next=base.clone();
                if let Some(enabled)=update.enabled{next.pitch_source.enabled=enabled;}
                if let Some(options)=update.options{next.pitch_source.options=options;}
                if let Some(keep)=update.keep_indices.as_deref(){
                    if keep.iter().any(|index|*index>=next.notes.len()){
                        return Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:Some(serde_json::json!({"ok":false,"error":"midi_pitch_source_invalid_index"})),jump:None,imported:None,geometry:None,split:None,media:None,action:None});
                    }
                    let keep:std::collections::BTreeSet<usize>=keep.iter().copied().collect();
                    for (index,note) in next.notes.iter_mut().enumerate(){note.muted = !keep.contains(&index);}
                }
                next.normalize();
                next.refresh_hash();
                let needs_write=update.keep_indices.is_some();
                // Under the fallback read (`NotesOnly`) a whole-table write-back would delete
                // unknown controllers (see below).
                if needs_write && host_snapshot.read_path.write_is_lossy() {
                    return Err("midi_take_read_degraded".into());
                }
                let host=owner.project_history_host().ok_or("host project history missing")?;
                if needs_write {
                    if let Some(document)=&document {
                        state.borrow_mut().undo_document=Some(Arc::downgrade(document));
                        document.host_undo.begin_request(&view_id,id,true,true,false,&host,&allowed)?;
                    }
                    let non_ara_undo=if document.is_none(){Some(host.begin_project_undo(&allowed,None,false)?)}else{None};
                    let result=target.write_midi_take(&next,&allowed);
                    if let Some(document)=&document {document.host_undo.finish_request(&view_id,id);}
                    drop(non_ara_undo);
                    result?;
                    if document.is_some(){owner.refresh_ui_inventory();if let Some(document)=&document{document.note_presentation_changed();}}
                    else {let _=editor.refresh_host_midi_workspace(&owner);}
                }
                // Update the session timeline too: the projected pitch_source is not host content
                // and the next get_midi_take must see it (same actor command).
                editor.enqueue(crate::editor::session::UiRequest {
                    id,
                    command:"set_midi_pitch_source".into(),
                    args:serde_json::json!({
                        "clipId":clip_id,
                        "takeId":take_id,
                        "update":{"enabled":update.enabled,"options":update.options},
                        "keepIndices":update.keep_indices,
                        "expectedContentHash":update.expected_content_hash,
                        "hostApplied":true,
                    }),
                    sink,
                    link:Some(link.clone()),
                })?;
                owner.refresh_host_transport();editor.notify_timeline();
                Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:Some(serde_json::json!({"ok":true})),jump:None,imported:None,geometry:None,split:None,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        Some("edit_midi_take")=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String>{
                if full {return Err("native MIDI edit request budget exceeded".into());}
                let owner=link.owner()?;
                let document=owner.editor_document().ok();
                let editor=owner.editor_session()?;
                let lease=document.as_ref().map(|document|link.authorize(document)).transpose()?;
                let allowed=||match (&document,&lease){
                    (Some(document),Some(lease))=>link.authorize(document).is_ok_and(|current|current==*lease),
                    _=>!owner.is_closed(),
                };
                if owner.project_history_host().is_none_or(|host| !host.capabilities_for(host.placement()).midi_write) {
                    return Err("host MIDI write is unavailable".into());
                }
                let clip_id=request["args"]["clipId"].as_str().ok_or("clipId missing")?;
                let take_id=request["args"]["takeId"].as_str();
                let patch: hifishifter_kernel::midi_edit::MidiEditPatch =
                    serde_json::from_value(request["args"]["patch"].clone())
                        .map_err(|error| format!("invalid_patch: {error}"))?;
                let (base_role, resolved_take) = {
                    let index = editor.ui_index();
                    let clip = index.clip(clip_id).ok_or("clip_not_found")?;
                    if let Some(wanted) = take_id {
                        if clip.active_take_id.as_deref() != Some(wanted) {
                            return Err("MIDI editing is limited to the active take of a host item".into());
                        }
                    }
                    let take = take_id
                        .map(str::to_owned)
                        .or_else(|| clip.active_take_id.clone())
                        .unwrap_or_default();
                    (
                        clip.midi_preview
                            .map(|preview| (clip.midi_pitch_source, preview)),
                        take,
                    )
                };
                // Non-ARA has no document: the target comes from HostMidiWorkspace; ARA uses the
                // manifest's single host_edit_target.
                if document.is_none() {
                    let _ = editor.refresh_host_midi_workspace(&owner);
                }
                let target=if document.is_some(){
                    let bare=clip_id.strip_prefix(&editor.namespace).unwrap_or(clip_id);
                    owner.host_edit_target(bare)?
                } else {
                    editor.host_midi_write_target(clip_id)?
                };
                let host_snapshot=target.read_midi_take(&allowed)?.ok_or("host MIDI take is unavailable")?;
                let mut base=host_snapshot.data.clone();
                if let Some((source,preview))=base_role {
                    base.pitch_source=source;
                    base.preview=preview;
                }
                // No write-back after a fallback read: `NotesOnly` read no CC / PB / SysEx / Meta,
                // so a whole-table write would delete them; refuse rather than destroy data.
                if host_snapshot.read_path.write_is_lossy() {
                    return Err("midi_take_read_degraded".into());
                }
                let failure_value = |error: String| {
                    let mut fresh = base.clone();
                    fresh.normalize();
                    fresh.refresh_hash();
                    let round_trip = host_snapshot.read_path.expression_round_trip();
                    let snapshot = hifishifter_kernel::state::MidiTakeSnapshot {
                        clip_id: clip_id.to_owned(),
                        take_id: resolved_take.clone(),
                        pitch_source: fresh.pitch_source,
                        pitch_source_notes: fresh.pitch_source_notes().unwrap_or_default(),
                        content_hash: fresh.content_hash.clone(),
                        expression_round_trip: round_trip,
                        data: fresh,
                    };
                    serde_json::json!({
                        "ok": false,
                        "error": error,
                        "snapshot": snapshot,
                    })
                };
                let mut next = match hifishifter_kernel::midi_edit::apply_patch(&base, &patch) {
                    Ok(next) => next,
                    Err(error) => {
                        let value = failure_value(error);
                        return Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:Some(value),jump:None,imported:None,geometry:None,split:None,media:None,action:None});
                    }
                };
                if let Some((source,preview))=base_role {
                    next.pitch_source=source;
                    next.preview=preview;
                }
                next.refresh_hash();
                let host=owner.project_history_host().ok_or("host project history missing")?;
                if let Some(document)=&document {
                    state.borrow_mut().undo_document=Some(Arc::downgrade(document));
                    document.host_undo.begin_request(&view_id,id,true,true,false,&host,&allowed)?;
                }
                let non_ara_undo=if document.is_none(){Some(host.begin_project_undo(&allowed,None,false)?)}else{None};
                let result=target.write_midi_take(&next,&allowed);
                if let Some(document)=&document {document.host_undo.finish_request(&view_id,id);}
                drop(non_ara_undo);
                result?;
                let readback=target.read_midi_take(&allowed)?.ok_or("host MIDI take is unavailable after write")?;
                let mut data=readback.data.clone();
                if let Some((source,preview))=base_role { data.pitch_source=source; data.preview=preview; }
                data.normalize();
                data.refresh_hash();
                let content_hash=data.content_hash.clone();
                let round_trip=readback.read_path.expression_round_trip();
                if document.is_some(){
                    owner.refresh_ui_inventory();
                    if let Some(document)=&document {document.note_presentation_changed();}
                } else {
                    let _ = editor.refresh_host_midi_workspace(&owner);
                }
                owner.refresh_host_transport();editor.notify_timeline();
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_state".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                let value=serde_json::json!({
                    "ok": true,
                    "data": data,
                    "contentHash": content_hash,
                    "expressionRoundTrip": round_trip,
                });
                Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:Some(value),jump:None,imported:None,geometry:None,split:None,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        // Create an empty host MIDI item (editor empty state / file menu).
        Some("create_midi_item")=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String>{
                if full {return Err("native MIDI create request budget exceeded".into());}
                let owner=link.owner()?;
                let document=owner.editor_document().ok();
                let editor=owner.editor_session()?;
                let lease=document.as_ref().map(|document|link.authorize(document)).transpose()?;
                let allowed=||match (&document,&lease){
                    (Some(document),Some(lease))=>link.authorize(document).is_ok_and(|current|current==*lease),
                    _=>!owner.is_closed(),
                };
                let host=owner.project_history_host().ok_or("host project history missing")?;
                if !host.capabilities_for(host.placement()).midi_create {return Err("host MIDI item creation is unavailable".into());}
                if document.is_none(){let _=editor.refresh_host_midi_workspace(&owner);}
                let requested_track=request["args"]["trackId"].as_str().map(str::to_owned).or_else(||{
                    editor.ui_index().selected_track_id.clone()
                });
                let track_id=match requested_track{Some(id)=>editor.host_track_id(&id)?,None=>return Err("MIDI target track missing".into())};
                let start_sec=request["args"]["startSec"].as_f64().unwrap_or(0.0);
                let length_sec=request["args"]["lengthSec"].as_f64().unwrap_or(4.0).clamp(0.01,86_400.0);
                let name=request["args"]["name"].as_str().unwrap_or("MIDI").to_owned();
                let pitch_source=request["args"]["pitchSource"].as_bool().unwrap_or(false)
                    .then(hifishifter_kernel::midi_take::PitchSourceOptions::default);
                let init=request["args"].get("init").cloned().filter(|value|!value.is_null());
                let (init_notes,init_expression)=match init{
                    None=>(Vec::new(),Vec::new()),
                    Some(init)=>{
                        let notes=serde_json::from_value::<Vec<hifishifter_kernel::midi_import::MidiNoteEvent>>(
                            init.get("notes").cloned().unwrap_or_else(||serde_json::json!([])),
                        ).map_err(|error|format!("invalid midi init notes: {error}"))?;
                        let expression=serde_json::from_value::<Vec<hifishifter_kernel::midi_take::MidiExpressionEvent>>(
                            init.get("expression").cloned().unwrap_or_else(||serde_json::json!([])),
                        ).map_err(|error|format!("invalid midi init expression: {error}"))?;
                        (notes,expression)
                    }
                };
                let mut data=hifishifter_kernel::midi_take::MidiTakeData::new_midi_take(init_notes,length_sec,name.clone());
                data.expression=init_expression;
                data.normalize();
                data.pitch_source=pitch_source.map_or_else(Default::default,hifishifter_kernel::midi_take::PitchSourceState::enabled_with);
                data.preview.enabled=pitch_source.is_none();
                data.refresh_hash();
                let target=if document.is_some(){
                    editor.host_track(&track_id).map(|track|track.target).ok_or("MIDI target track not in host inventory")?
                }else{
                    editor.host_midi_track_target(&track_id).ok_or("MIDI target track not in host inventory")?
                };
                if let Some(document)=&document {
                    state.borrow_mut().undo_document=Some(Arc::downgrade(document));
                    document.host_undo.begin_request(&view_id,id,true,true,false,&host,&allowed)?;
                }
                let non_ara_undo=if document.is_none(){Some(host.begin_project_undo(&allowed,None,false)?)}else{None};
                let result=target.create_midi_item(start_sec,length_sec,&data,&name,&allowed);
                if let Some(document)=&document {document.host_undo.finish_request(&view_id,id);}
                drop(non_ara_undo);
                let guid=result?;
                if let Some(source)=pitch_source{
                    editor.seed_midi_pitch_source(&guid,hifishifter_kernel::midi_take::PitchSourceState::enabled_with(source));
                }
                if document.is_some(){owner.refresh_ui_inventory();if let Some(document)=&document{document.note_presentation_changed();}}
                else {let _=editor.refresh_host_midi_workspace(&owner);}
                owner.refresh_host_transport();editor.notify_timeline();
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_state".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:None,jump:None,imported:Some(guid),geometry:None,split:None,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        // Bake the pitch source into a standalone host MIDI item; one request = one undo block.
        Some("bake_midi_pitch_source")=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String>{
                if full {return Err("native pitch source bake request budget exceeded".into());}
                let owner=link.owner()?;
                let document=owner.editor_document().ok();
                let editor=owner.editor_session()?;
                let lease=document.as_ref().map(|document|link.authorize(document)).transpose()?;
                let allowed=||match (&document,&lease){
                    (Some(document),Some(lease))=>link.authorize(document).is_ok_and(|current|current==*lease),
                    _=>!owner.is_closed(),
                };
                let host=owner.project_history_host().ok_or("host project history missing")?;
                if !host.capabilities_for(host.placement()).midi_create {return Err("host MIDI item creation is unavailable".into());}
                if document.is_none(){let _=editor.refresh_host_midi_workspace(&owner);}
                let request:hifishifter_kernel::state::BakePitchSourceRequest=serde_json::from_value(request["args"].clone()).map_err(|error|format!("invalid bake request: {error}"))?;
                let source_clip=request.source_clip_id.clone();
                let source_target=if document.is_some(){
                    let bare=source_clip.strip_prefix(&editor.namespace).unwrap_or(&source_clip);
                    owner.host_edit_target(bare)?
                }else{
                    editor.host_midi_target(&source_clip).map(|target|target.target).ok_or("host MIDI target unavailable")?
                };
                let source_start=source_target.geometry.start_sec;
                let source_len=source_target.geometry.duration_sec.max(0.1);
                let snapshot=source_target.read_midi_take(&allowed)?.ok_or("host MIDI take is unavailable")?;
                let source=snapshot.data.clone();
                if !source.pitch_source.enabled{return Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:Some(serde_json::json!({"ok":false,"error":"midi_pitch_source_missing"})),jump:None,imported:None,geometry:None,split:None,media:None,action:None});}
                if !request.expected_content_hash.is_empty() && source.content_hash!=request.expected_content_hash{
                    return Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:Some(serde_json::json!({"ok":false,"error":"midi_pitch_source_stale"})),jump:None,imported:None,geometry:None,split:None,media:None,action:None});
                }
                let derived=source.flatten_with(source.pitch_source.options);
                if derived.is_empty(){return Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:Some(serde_json::json!({"ok":false,"error":"midi_pitch_source_empty"})),jump:None,imported:None,geometry:None,split:None,media:None,action:None});}
                let name=request.name.clone().filter(|name|!name.trim().is_empty()).unwrap_or_else(||"Pitch Source".to_owned());
                let mut baked=hifishifter_kernel::midi_take::MidiTakeData::new_midi_take(derived,source.length_sec.max(0.1),name.clone());
                baked.pitch_source=hifishifter_kernel::midi_take::PitchSourceState::enabled_with(source.pitch_source.options);
                baked.preview.enabled=false;
                baked.refresh_hash();
                let source_track_id=editor.ui_index().clip(&source_clip).map(|clip|clip.track_id.clone()).ok_or("clip_not_found")?;
                let source_track_bare=source_track_id.strip_prefix(&editor.namespace).unwrap_or(&source_track_id).to_owned();
                let track_target=if document.is_some(){
                    editor.host_track(&source_track_bare).map(|track|track.target)
                }else{editor.host_midi_track_target(&source_track_id)};
                let track_target=track_target.ok_or("MIDI target track not in host inventory")?;
                let order=if document.is_some(){
                    editor.host_track(&source_track_bare).map(|track|track.order)
                }else{None};
                if let Some(document)=&document {
                    state.borrow_mut().undo_document=Some(Arc::downgrade(document));
                    document.host_undo.begin_request(&view_id,id,true,true,false,&host,&allowed)?;
                }
                let non_ara_undo=if document.is_none(){Some(host.begin_project_undo(&allowed,None,false)?)}else{None};
                let result=(||->Result<String,String>{
                    match request.target{
                        hifishifter_kernel::state::BakeTarget::SameTrack=>track_target.create_midi_item(source_start,source_len,&baked,&name,&allowed),
                        target=>{
                            let anchor=match (target,order){
                                (hifishifter_kernel::state::BakeTarget::NewTrackAbove,Some(order))=>Some(order.saturating_sub(1)),
                                (hifishifter_kernel::state::BakeTarget::NewTrackBelow,Some(order))=>Some(order),
                                _=>None,
                            };
                            let mut created=host.create_audio_track(&name,anchor,&allowed)?;
                            let item=created.target.create_midi_item(source_start,source_len,&baked,&name,&allowed);
                            match item{Ok(guid)=>{created.commit();Ok(guid)},Err(error)=>Err(error)}
                        }
                    }
                })();
                if let Some(document)=&document {document.host_undo.finish_request(&view_id,id);}
                drop(non_ara_undo);
                let created=result?;
                if document.is_some(){owner.refresh_ui_inventory();if let Some(document)=&document{document.note_presentation_changed();}}
                else {let _=editor.refresh_host_midi_workspace(&owner);}
                owner.refresh_host_transport();editor.notify_timeline();
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_state".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:Some(serde_json::json!({"ok":true,"createdClipId":format!("ara-item-{created}")})),jump:None,imported:Some(created),geometry:None,split:None,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        // Split by the original MIDI file's tracks: delete the source item, rebuild N host MIDI
        // items on the original / lower tracks.
        Some("split_midi_clip_tracks")=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String>{
                if full {return Err("native MIDI split request budget exceeded".into());}
                let owner=link.owner()?;
                let document=owner.editor_document().ok();
                let editor=owner.editor_session()?;
                let lease=document.as_ref().map(|document|link.authorize(document)).transpose()?;
                let allowed=||match (&document,&lease){
                    (Some(document),Some(lease))=>link.authorize(document).is_ok_and(|current|current==*lease),
                    _=>!owner.is_closed(),
                };
                let host=owner.project_history_host().ok_or("host project history missing")?;
                if !host.capabilities_for(host.placement()).midi_create {return Err("host MIDI item creation is unavailable".into());}
                if document.is_none(){let _=editor.refresh_host_midi_workspace(&owner);}
                let clip_id=request["args"]["clipId"].as_str().ok_or("clipId missing")?;
                let source_target=if document.is_some(){
                    let bare=clip_id.strip_prefix(&editor.namespace).unwrap_or(clip_id);
                    owner.host_edit_target(bare)?
                }else{
                    editor.host_midi_target(clip_id).map(|target|target.target).ok_or("host MIDI target unavailable")?
                };
                let snapshot=source_target.read_midi_take(&allowed)?.ok_or("host MIDI take is unavailable")?;
                let source=snapshot.data.clone();
                if source.source_path.trim().is_empty(){return Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:Some(serde_json::json!({"ok":false,"error":"midi_split_source_missing"})),jump:None,imported:None,geometry:None,split:None,media:None,action:None});}
                let fallback_bpm=editor.ui_index().bpm;
                let parsed=hifishifter_kernel::midi_import::parse_midi_file(std::path::Path::new(&source.source_path),Some(fallback_bpm))?;
                let indices:Vec<usize>=request["args"]["trackIndices"].as_array().map(|values|values.iter().filter_map(|value|value.as_u64().map(|value|value as usize)).collect()).unwrap_or_default();
                let indices:Vec<usize>=if indices.is_empty(){(0..parsed.track_data.len()).collect()}else{indices.into_iter().filter(|index|*index<parsed.track_data.len()).collect()};
                if indices.is_empty(){return Err("no_notes_in_track".into());}
                let source_start=source_target.geometry.start_sec;
                let source_track_id=editor.ui_index().clip(clip_id).map(|clip|clip.track_id.clone()).ok_or("clip_not_found")?;
                let source_track_bare=source_track_id.strip_prefix(&editor.namespace).unwrap_or(&source_track_id).to_owned();
                let source_track=if document.is_some(){
                    editor.host_track(&source_track_bare).map(|track|track.target)
                }else{editor.host_midi_track_target(&source_track_id)};
                let source_track=source_track.ok_or("MIDI target track not in host inventory")?;
                if let Some(document)=&document {
                    state.borrow_mut().undo_document=Some(Arc::downgrade(document));
                    document.host_undo.begin_request(&view_id,id,true,true,false,&host,&allowed)?;
                }
                let non_ara_undo=if document.is_none(){Some(host.begin_project_undo(&allowed,None,false)?)}else{None};
                let result=(||->Result<Vec<String>,String>{
                    let mut created=Vec::new();
                    let current=source_track;
                    for (position,index) in indices.iter().enumerate(){
                        let mut data=parsed.track_data.get(*index).cloned().ok_or("MIDI track missing")?;
                        if data.notes.is_empty(){continue;}
                        data.pitch_source=source.pitch_source;
                        data.preview.enabled = !source.pitch_source.enabled;
                        let label=if data.name.trim().is_empty(){format!("{} {}",clip_id,"MIDI")}else{format!("{} - {}",clip_id,data.name)};
                        if position>0{
                            let mut track=host.create_audio_track(&label,None,&allowed)?;
                            let guid=track.target.create_midi_item(source_start,data.effective_length_sec().max(0.1),&data,&label,&allowed)?;
                            track.commit();
                            created.push(guid);
                        }else{
                            created.push(current.create_midi_item(source_start,data.effective_length_sec().max(0.1),&data,&label,&allowed)?);
                        }
                    }
                    if created.is_empty(){return Err("no_notes_in_track".into());}
                    source_target.delete_item(&allowed)?;
                    Ok(created)
                })();
                if let Some(document)=&document {document.host_undo.finish_request(&view_id,id);}
                drop(non_ara_undo);
                let created=result?;
                if document.is_some(){owner.refresh_ui_inventory();if let Some(document)=&document{document.note_presentation_changed();}}
                else {let _=editor.refresh_host_midi_workspace(&owner);}
                owner.refresh_host_transport();editor.notify_timeline();
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_state".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:Some(serde_json::json!({"ok":true,"created":created.len()})),jump:None,imported:None,geometry:None,split:None,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        // Open the item in the host's own MIDI editor (escape hatch). Writes no project data, so
        // no undo / refresh: the inventory poll brings changes back.
        Some("open_host_midi_editor")=>{
            // This command produces no timeline snapshot, so no sink is needed.
            let (link,full)={let mut state=state.borrow_mut();(state.link.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String>{
                if full {return Err("native MIDI open request budget exceeded".into());}
                let owner=link.owner()?;let document=owner.editor_document()?;let lease=link.authorize(&document)?;
                let editor=owner.editor_session()?;
                let allowed=||link.authorize(&document).is_ok_and(|current|current==lease);
                if owner.project_history_host().is_none_or(|host| !host.capabilities_for(host.placement()).midi_read) {
                    return Err("host MIDI is unavailable".into());
                }
                let clip_id=request["args"]["clipId"].as_str().ok_or("clipId missing")?;
                let bare=clip_id.strip_prefix(&editor.namespace).unwrap_or(clip_id);
                let target=owner.host_edit_target(bare)?;
                target.open_host_midi_editor(&allowed)?;
                Ok(HostReply {editor,document:Arc::downgrade(&document),lease,until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:None,jump:None,imported:None,geometry:None,split:None,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        // Replace the content of an existing host MIDI take. The target is claimed by the same
        // ARA/item binding; no frontend address is accepted and no search by clip name.
        Some("replace_midi_host_take")=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String>{
                if full {return Err("native MIDI replace request budget exceeded".into());}
                let owner=link.owner()?;let document=owner.editor_document()?;let lease=link.authorize(&document)?;
                let editor=owner.editor_session()?;
                let allowed=||link.authorize(&document).is_ok_and(|current|current==lease);
                if owner.project_history_host().is_none_or(|host| !host.capabilities_for(host.placement()).midi_write) {
                    return Err("host MIDI write is unavailable".into());
                }
                let clip_id=request["args"]["clipId"].as_str().ok_or("clipId missing")?;
                let midi_path=request["args"]["midiPath"].as_str().unwrap_or_default();
                let clipboard_guid=request["args"]["clipboardGuid"].as_str().unwrap_or_default();
                // Host thread: read BPM from the published index (see `close_track_gaps`).
                let fallback_bpm=editor.ui_index().bpm;
                let parsed=if !midi_path.is_empty() {
                    hifishifter_kernel::midi_import::parse_midi_file(std::path::Path::new(midi_path),Some(fallback_bpm))?
                } else if !clipboard_guid.is_empty() {
                    let bytes=editor.clipboard_midi_payload(clipboard_guid).ok_or("MIDI clipboard payload missing")?;
                    hifishifter_kernel::midi_import::parse_midi_bytes(&bytes,Some(fallback_bpm))?
                } else {return Err("MIDI path missing".into());};
                let index=request["args"]["trackIndices"].as_array().and_then(|values|values.first()).and_then(|v|v.as_u64()).unwrap_or(0) as usize;
                let mut data=parsed.track_data.get(index).cloned().ok_or("MIDI track missing")?;
                // As in `import_midi_as_host_take`: notes scale by the dialog's BPM mode.
                let import_as_project=request["args"]["importBpmAsProject"].as_bool().unwrap_or(false);
                let target_bpm=match request["args"]["noteBpmMode"].as_str().unwrap_or("midi"){
                    "project" if !import_as_project=>Some(fallback_bpm),
                    "specified"=>request["args"]["specifiedBpm"].as_f64().filter(|bpm|bpm.is_finite()&&*bpm>0.0),
                    _=>None,
                };
                if let Some(target)=target_bpm{
                    let scale=parsed.initial_bpm/target;
                    if scale.is_finite()&&scale>0.0{data.scale_time(scale);}
                }
                if request["args"]["closeLeadingGap"].as_bool().unwrap_or(false){data.trim_leading_silence();}
                let bare=clip_id.strip_prefix(&editor.namespace).unwrap_or(clip_id);
                let target=owner.host_edit_target(bare)?;
                state.borrow_mut().undo_document=Some(Arc::downgrade(&document));
                document.host_undo.begin_request(&view_id,id,true,true,false,&owner.project_history_host().ok_or("host project history missing")?,&allowed)?;
                let result=target.write_midi_take(&data,&allowed);
                document.host_undo.finish_request(&view_id,id);result?;
                owner.refresh_host_transport();editor.notify_timeline();
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_state".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                Ok(HostReply {editor,document:Arc::downgrade(&document),lease,until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:None,jump:None,imported:None,geometry:None,split:None,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        // Build a MIDI file into a host MIDI item (REAPER native). ARA-only hosts have no MIDI
        // objects: the capability bit hides it in the UI and this guards script calls.
        Some("import_midi_as_host_take")=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String>{
                if full {return Err("native MIDI import request budget exceeded".into());}
                let owner=link.owner()?;
                let document=owner.editor_document().ok();
                let editor=owner.editor_session()?;
                let lease=document.as_ref().map(|document|link.authorize(document)).transpose()?;
                let allowed=||match (&document,&lease){
                    (Some(document),Some(lease))=>link.authorize(document).is_ok_and(|current|current==*lease),
                    _=>!owner.is_closed(),
                };
                let host=owner.project_history_host().ok_or("host project history missing")?;
                if !host.capabilities_for(host.placement()).midi_create {return Err("host MIDI item creation is unavailable".into());}
                if document.is_none(){let _=editor.refresh_host_midi_workspace(&owner);}
                let midi_path=request["args"]["midiPath"].as_str().unwrap_or_default();
                let clipboard_guid=request["args"]["clipboardGuid"].as_str().unwrap_or_default();
                // The target track must be the bare host identity (`EditorSession::host_track_id`
                // strips the `hfs-ui-{pid}-{n}-` prefix); default to the selected track.
                let requested_track=request["args"]["trackId"].as_str().map(str::to_owned).or_else(||{
                    // Host thread: read the published index only, no timeline lock (see
                    // `close_track_gaps`).
                    editor.ui_index().selected_track_id.clone()
                });
                let track_id=match requested_track{
                    Some(id)=>editor.host_track_id(&id)?,
                    None=>return Err("MIDI target track missing".into()),
                };
                let start_sec=request["args"]["startSec"].as_f64().unwrap_or(0.0);
                let multi=request["args"]["multiTrackMerge"].as_bool().unwrap_or(true);
                let close_gap=request["args"]["closeLeadingGap"].as_bool().unwrap_or(false);
                // Host thread: read BPM from the published index (see `close_track_gaps`).
                let fallback_bpm=editor.ui_index().bpm;
                let parsed=if !midi_path.is_empty() {
                    hifishifter_kernel::midi_import::parse_midi_file(
                        std::path::Path::new(midi_path), Some(fallback_bpm)
                    )?
                } else if !clipboard_guid.is_empty() {
                    let bytes=editor.clipboard_midi_payload(clipboard_guid).ok_or("MIDI clipboard payload missing")?;
                    hifishifter_kernel::midi_import::parse_midi_bytes(&bytes, Some(fallback_bpm))?
                } else {
                    return Err("MIDI path missing".into());
                };
                let indices:Vec<usize>=request["args"]["trackIndices"].as_array().map(|values|values.iter().filter_map(|v|v.as_u64().map(|n|n as usize)).collect()).unwrap_or_default();
                let indices=if indices.is_empty(){(0..parsed.track_data.len()).collect()}else{indices};
                let mut track_data:Vec<_>=indices.iter().filter_map(|index|parsed.track_data.get(*index).cloned()).collect();
                if track_data.is_empty(){return Err("no_notes_in_track".into());}
                // BPM options scale notes as in the App's `import_midi_as_take`; "import as project
                // BPM" is impossible here (host-owned), so keep the MIDI's own tempo.
                let initial_bpm=parsed.initial_bpm;
                let import_as_project=request["args"]["importBpmAsProject"].as_bool().unwrap_or(false);
                let target_bpm=match request["args"]["noteBpmMode"].as_str().unwrap_or("midi"){
                    "project" if !import_as_project=>Some(fallback_bpm),
                    "specified"=>request["args"]["specifiedBpm"].as_f64().filter(|bpm|bpm.is_finite()&&*bpm>0.0),
                    _=>None,
                };
                if let Some(target)=target_bpm{
                    let scale=initial_bpm/target;
                    if scale.is_finite()&&scale>0.0{
                        for data in &mut track_data{data.scale_time(scale);}
                    }
                }
                let requested_source=request["args"]["midiPitchSource"].as_bool();
                if let Some(as_source)=requested_source{
                    let source=as_source.then(hifishifter_kernel::midi_take::PitchSourceOptions::default);
                    for data in &mut track_data{
                        data.pitch_source=source.map_or_else(Default::default,hifishifter_kernel::midi_take::PitchSourceState::enabled_with);
                        data.preview.enabled=source.is_none();
                    }
                }
                if close_gap { for data in &mut track_data { data.trim_leading_silence(); } }
                let target=if document.is_some(){
                    editor.host_track(&track_id).map(|track|track.target).ok_or("MIDI target track not in host inventory")?
                }else{
                    editor.host_midi_track_target(&track_id).ok_or("MIDI target track not in host inventory")?
                };
                if let Some(document)=&document {
                    state.borrow_mut().undo_document=Some(Arc::downgrade(document));
                    document.host_undo.begin_request(&view_id,id,true,true,false,&host,&allowed)?;
                }
                let non_ara_undo=if document.is_none(){Some(host.begin_project_undo(&allowed,None,false)?)}else{None};
                let result=(||->Result<Vec<String>,String>{
                    let mut created=Vec::new();
                    if multi {
                        let mut merged=hifishifter_kernel::midi_take::MidiTakeData::default();
                        for data in &track_data { if !data.notes.is_empty(){merged.merge_from(data,0.0);} }
                        if merged.notes.is_empty(){return Err("no_notes_in_track".into());}
                        let length=merged.effective_length_sec().max(0.1);
                        created.push(target.create_midi_item(start_sec,length,&merged,"HiFiShifter MIDI",&allowed)?);
                    } else {
                        let mut offset=0.0;
                        for data in &track_data {
                            if data.notes.is_empty(){continue;}
                            let length=data.effective_length_sec().max(0.1);
                            created.push(target.create_midi_item(start_sec+offset,length,data,"HiFiShifter MIDI",&allowed)?);
                            offset+=length;
                        }
                    }
                    Ok(created)
                })();
                if let Some(document)=&document {document.host_undo.finish_request(&view_id,id);}
                drop(non_ara_undo);
                let created=result?;
                // The host take has no role field: record a clip-level default role in the
                // plugin-private table (see `midi_clip_role_key`).
                if requested_source==Some(true){
                    for guid in &created{
                        editor.seed_midi_pitch_source(
                            guid,
                            hifishifter_kernel::midi_take::PitchSourceState::enabled_with(
                                hifishifter_kernel::midi_take::PitchSourceOptions::default(),
                            ),
                        );
                    }
                }
                if document.is_some(){owner.refresh_ui_inventory();if let Some(document)=&document{document.note_presentation_changed();}}
                else {let _=editor.refresh_host_midi_workspace(&owner);}
                owner.refresh_host_transport();editor.notify_timeline();
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_state".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                Ok(HostReply {editor,document:document.as_ref().map(Arc::downgrade).unwrap_or_else(std::sync::Weak::new),lease:lease.unwrap_or(0),until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:None,jump:None,imported:created.first().cloned(),geometry:None,split:None,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        // "Add host track" entry (not `add_track`, which creates plugin-owned tracks), anchored at
        // the lowest track this instance can see.
        Some("create_host_track")=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String>{
                if full {return Err("native track request budget exceeded".into());}
                let owner=link.owner()?;let document=owner.editor_document()?;let lease=link.authorize(&document)?;
                let editor=owner.editor_session()?;
                let allowed=||link.authorize(&document).is_ok_and(|current|current==lease);
                let host=owner.project_history_host().ok_or("host project history missing")?;
                if !host.can_create_audio_track() {return Err("host track creation is unavailable".into());}
                // Anchor after the lowest track this instance can see (adopted tracks count), or
                // repeated creation would stack tracks back on top.
                let adopted=document.adopted_track_ids();
                let anchor=host.folder_anchor_order(&allowed,&adopted);
                state.borrow_mut().undo_document=Some(Arc::downgrade(&document));
                document.host_undo.begin_request(&view_id,id,true,true,false,&host,&allowed)?;
                let result=(||->Result<(),String>{
                    let mut created=host.create_audio_track("HiFiShifter",anchor,&allowed)?;
                    document.adopt_track(created.target.inventory_guid());
                    created.commit();
                    Ok(())
                })();
                document.host_undo.finish_request(&view_id,id);result?;
                owner.refresh_host_transport();editor.notify_timeline();
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_state".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                Ok(HostReply {editor,document:Arc::downgrade(&document),lease,until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:None,jump:None,imported:None,geometry:None,split:None,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        // Slim diagnostics export (Help menu), same command name as the App; no benchmark here
        // (it can hard-crash on bad GPU / drivers).
        Some("pick_diagnostics_output_path")=>{
            let (link,window)={let state=state.borrow();(state.link.clone(),state.window)};
            (||->Result<serde_json::Value,String>{
                let identity=interaction_identity(&link)?;
                let name=crate::editor::plugin_diagnostics::default_file_name();
                let path=crate::editor::browser_files::pick_save_path(window,&name,&hifishifter_kernel::file_types::DIAGNOSTICS_ZIP)?;
                // Lease changed during the dialog: do not deliver the path.
                if !interaction_unchanged(&link,&identity) {return Err("diagnostics picker editor lease changed".into());}
                match path {Some(path)=>Ok(serde_json::json!({"ok":true,"path":path.to_string_lossy()})),
                    None=>Ok(serde_json::json!({"ok":false,"canceled":true}))}
            })()
        },
        // "Export MIDI" save dialog (same command name as the App); the export itself runs on the
        // actor thread (`export_pitch_to_midi`). The dialog must be on the UI thread:
        // `IFileSaveDialog` needs a parent HWND, which exists only there.
        Some("pick_midi_output_path")=>{
            let (link,window)={let state=state.borrow();(state.link.clone(),state.window)};
            (||->Result<serde_json::Value,String>{
                let identity=interaction_identity(&link)?;
                let path=crate::editor::browser_files::pick_save_path(window,"export.mid",&hifishifter_kernel::file_types::MIDI)?;
                // Lease changed during the dialog: do not deliver the path.
                if !interaction_unchanged(&link,&identity) {return Err("MIDI picker editor lease changed".into());}
                match path {
                    Some(path)=>Ok(serde_json::json!({"ok":true,"canceled":false,"path":path.to_string_lossy()})),
                    None=>Ok(serde_json::json!({"ok":true,"canceled":true})),
                }
            })()
        },
        // "Import MIDI" open dialog (same command name as the App); parsing / writing run on the
        // actor thread (`get_midi_tracks` / `import_midi_to_pitch`). UI thread only:
        // `IFileOpenDialog` needs a parent HWND.
        Some("open_midi_dialog")=>{
            let (link,window)={let state=state.borrow();(state.link.clone(),state.window)};
            (||->Result<serde_json::Value,String>{
                let identity=interaction_identity(&link)?;
                // Accept `.midi` too (two MIDI extensions in the vocabulary, as in the App).
                let path=crate::editor::browser_files::pick_open_path(window,&hifishifter_kernel::file_types::MIDI)?;
                // Lease changed during the dialog: do not deliver the path.
                if !interaction_unchanged(&link,&identity) {return Err("MIDI picker editor lease changed".into());}
                match path {
                    Some(path)=>Ok(serde_json::json!({"ok":true,"canceled":false,"path":path.to_string_lossy()})),
                    None=>Ok(serde_json::json!({"ok":true,"canceled":true})),
                }
            })()
        },
        Some("export_diagnostics")=>{
            // The result is replied on the slow lane: packing reads up to two 32 MB logs and
            // deflates, which must not block the host UI thread (frontend budget 5 minutes). The
            // reads below are pure reads + JSON available only on the UI thread: snapshot on the UI
            // thread first, then hand slow I/O off.
            let (link,sink)={let state=state.borrow();(state.link.clone(),state.sink.clone())};
            let outcome=(||->Result<(),String>{
                let output=request["args"]["outputPath"].as_str().ok_or("diagnostics output path missing")?;
                let out=std::path::PathBuf::from(output);
                if !out.is_absolute() {return Err("diagnostics output path must be absolute".into());}
                let owner=link.owner()?;
                // Capture has no document: the clock falls back to the owner's.
                let document=owner.editor_document().ok();
                let backend=owner.host_backend();
                let relay=serde_json::json!({
                    "fidelity":state.borrow().relay.fidelity().as_str(),
                    "hostNativeKeys":state.borrow_mut().relay.host_native_count(),
                    "owned":state.borrow().owned.len(),
                    "stats":state.borrow().relay_stats.json(),
                });
                let system=serde_json::json!({
                    "product":"HiFiShifter VST3 / ARA plugin",
                    "about":hifishifter_kernel::build_info::about_payload(crate::plugin_form_label(Some(owner.as_ref())),crate::VERSION),
                    "os":std::env::consts::OS,"arch":std::env::consts::ARCH,
                    "generatedAt":chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
                    // Host name (diagnostics only, never branched on).
                    "host":{"appName":owner.host_app_name(),
                        "appVersion":owner.host_app_version()},
                    "backend":{"kind":backend.kind().as_str(),
                        "nativeAdapter":backend.native().is_some(),
                        "capabilities":backend.capabilities()},
                    "transport":document.as_ref().map(|document|document.clock.diagnostics())
                        .or_else(||owner.clock.get().map(|clock|clock.diagnostics())),
                    // Audio-thread panics caught by catch_unwind (`crate::audio_stats`).
                    "audioPanicCount":crate::audio_stats::panic_count(),
                    // Slow audio blocks (>50 ms): count and peak ms, atomics only (RT discipline).
                    "audioSlowBlockCount":crate::audio_stats::slow_block_stats().0,
                    "audioSlowBlockPeakMs":crate::audio_stats::slow_block_stats().1,
                    "renderers":document.as_ref().map(|document|document.renderer_diagnostics())
                        .unwrap_or_else(||serde_json::json!([])),
                    "araRestore":document.as_ref().map(|document|document.archive_reading())
                        .unwrap_or(serde_json::Value::Null),
                    "slowLane":crate::editor::slow_lane::snapshot(),
                    "editorRoutes":crate::editor::routing::live_links().iter().map(|link|serde_json::json!({
                        "state":link.route_state().as_str(),
                        "reason":link.route_failure(),
                    })).collect::<Vec<_>>(),
                    "hostKeyRelay":relay,
                    "parameterView":document.as_ref().map(|document|{
                        let view=document.workspace_view().ok();
                        serde_json::json!({
                            "projection":view.as_ref().map(|view|view.projection.chars().take(8).collect::<String>()).unwrap_or_default(),
                            "roots":view.as_ref().map(|view|view.params.len()).unwrap_or(0),
                        })
                    }).unwrap_or(serde_json::Value::Null),
                });
                let settings=serde_json::json!({
                    "plugin":crate::settings_store::settings(),
                    "frontendPrefs":crate::settings_store::frontend_prefs(),
                    "frontend":request["args"]["frontendSettings"].clone(),
                });
                crate::editor::slow_lane::submit(crate::editor::slow_lane::SlowTask {
                    id,
                    command:"export_diagnostics".into(),
                    sink:Some(sink),
                    work:Box::new(move||{
                        crate::editor::plugin_diagnostics::write_package(&out,&system,&settings)?;
                        crate::log_line(&format!("[diagnostics] plugin package exported: {}",out.display()));
                        Ok(serde_json::json!({"ok":true,"path":out.to_string_lossy()}))
                    }),
                    commit:None,
                })?;
                Ok(())
            })();
            match outcome {
                // The slow lane sends the reply (no generic tail reply).
                Ok(())=>{state.borrow_mut().mark_pending(id,true);return;}
                Err(error)=>Err(error),
            }
        },
        // Notebook export / attachment save-as need the system save dialog (HWND on the UI thread
        // only), so they skip actor dispatch. Pure data exports (layout / theme / vibrato
        // presets) save frontend-computed JSON and touch no host, audio or timeline.
        Some(command @ ("export_layout_json"|"export_theme_json"|"export_vibrato_presets_json"))=>{
            let (link,window)={let state=state.borrow();(state.link.clone(),state.window)};
            let json=request["json"].as_str().unwrap_or_default().to_owned();
            let fallback=match command{
                "export_layout_json"=>"hifishifter-layout.json",
                "export_theme_json"=>"hifishifter-theme.json",
                _=>"hifishifter-vibrato-preset.json",
            };
            let requested=request["defaultFileName"].as_str().unwrap_or_default().trim().to_owned();
            let name=if requested.is_empty(){fallback.to_owned()}else{requested};
            (||->Result<serde_json::Value,String>{
                // Modal dialog: the lease is checked before and after.
                let identity=interaction_identity(&link)?;
                let path=crate::editor::browser_files::pick_save_path(window,&name,&hifishifter_kernel::file_types::HIFISHIFTER_JSON)?;
                if !interaction_unchanged(&link,&identity) {return Err("json export dialog editor lease changed".into());}
                let Some(path)=path else {return Ok(serde_json::json!({"ok":false,"canceled":true}))};
                std::fs::write(&path,json.as_bytes()).map_err(|e|e.to_string())?;
                Ok(serde_json::json!({"ok":true,"canceled":false,"path":path.to_string_lossy()}))
            })()
        },
        Some(command @ ("notebook_export_document"|"notebook_save_asset_as"))=>{
            let (link,window)={let state=state.borrow();(state.link.clone(),state.window)};
            (||->Result<serde_json::Value,String>{
                // Modal dialog: the lease is checked before and after.
                let identity=interaction_identity(&link)?;
                let result=crate::editor::notebook::export_with_dialog(window,command,&request["args"])?;
                if !interaction_unchanged(&link,&identity) {return Err("notebook dialog editor lease changed".into());}
                Ok(result)
            })()
        },
        Some(command @ ("play_original"|"play_synthesized"|"stop_audio"))=>{
            // The host callback may re-enter synchronously; hold no EditorClient / session lock.
            let link=state.borrow().link.clone();
            (||->Result<serde_json::Value,String> {
                let owner=link.owner()?;
                let playback=owner.host_playback().ok_or("host does not provide ARA playback control")?;
                // The thread comes with the lease: it is the one the handle guard requires (see
                // PlaybackEndpoint).
                let position=owner.clock.get().map(|clock|clock.read().0).unwrap_or(0.);
                // Deliver every time: ARA playback requests are pinned to the model thread, and a
                // "queued" verdict stays in the queue for the next callback (it is not void).
                if command=="stop_audio" {
                    // ARA only has Stop; after pausing, locate to the actual stop point. Both go in
                    // one delivery, or the second ticket supersedes the first.
                    let queued=request_host_playback(&playback,
                        crate::editor::host_threads::PlaybackRequest::StopAtPosition(position))?;
                    Ok(serde_json::json!({"ok":true,"stopped_at_sec":position,"queued":queued}))
                } else {
                    let queued=request_host_playback(&playback,
                        crate::editor::host_threads::PlaybackRequest::Start)?;
                    Ok(serde_json::json!({"ok":true,"host_request":true,"anchorSec":position,"start_sec":position,"queued":queued}))}
            })()
        },
        Some(command @ ("split_clip"|"split_clips_at"))=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String> {
                if full {return Err("native split request budget exceeded".into());}
                let owner=link.owner()?;let document=owner.editor_document()?;let lease=link.authorize(&document)?;
                let editor=owner.editor_session()?;let input=request.get("args").cloned().unwrap_or_else(||serde_json::json!({}));
                let plan=editor.plan_host_split(command,&input)?;
                let host=owner.project_history_host().ok_or("host project history missing")?;
                if !host.can_split_clips() {return Err("host split capability unavailable".into());}
                let allowed=||link.authorize(&document).is_ok_and(|current|current==lease);
                state.borrow_mut().undo_document=Some(Arc::downgrade(&document));
                document.host_undo.begin_request(&view_id,id,true,true,false,&host,&allowed)?;
                let outcome=crate::host::host_split::execute(&owner,plan,&allowed);
                document.host_undo.finish_request(&view_id,id);let split=Some(outcome?);
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_state".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                Ok(HostReply {editor,document:Arc::downgrade(&document),lease,until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:None,jump:None,imported:None,geometry:None,split,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        Some(command) if crate::host::host_edit::is_clip_edit(command)=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String> {
                if full {return Err("native host edit request budget exceeded".into());}
                let owner=link.owner()?;let document=owner.editor_document()?;let lease=link.authorize(&document)?;
                let editor=owner.editor_session()?;let input=request.get("args").cloned().unwrap_or_else(||serde_json::json!({}));
                let plan=editor.plan_host_edit(command,&input)?;
                // The completion gate needs the host fade-axis version: shape presets land in
                // different fields (see `HostEditPlan::receipt`).
                let fade_axes_v2=owner.host_fade_axes();
                let geometry=Some(plan.receipt(&editor.namespace,fade_axes_v2));
                state.borrow_mut().undo_document=Some(Arc::downgrade(&document));
                let host=owner.project_history_host().ok_or("host project history missing")?;
                let allowed=||link.authorize(&document).is_ok_and(|current|current==lease);
                // The caller declares `checkpoint` (only the last stroke of a streamed commit ends
                // the batch; hard-coding `true` would flood the host undo stack). Default true.
                let checkpoint=input["checkpoint"].as_bool().unwrap_or(true);
                document.host_undo.begin_request(&view_id,id,checkpoint,true,false,&host,&allowed)?;
                let outcome=crate::host::host_edit::execute_managed(&owner,plan,allowed,true);
                document.host_undo.finish_request(&view_id,id);outcome?;
                editor.enqueue(crate::editor::session::UiRequest {id,command:"get_timeline_state".into(),args:serde_json::json!({}),sink,link:Some(link.clone())})?;
                Ok(HostReply {editor,document:Arc::downgrade(&document),lease,until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:None,jump:None,imported:None,geometry,split:None,media:None,action:None})
            })();
            match outcome {
                Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.host_replies.insert(id,reply);return;},
                Err(error)=>Err(error),
            }
        },
        Some("has_timeline_clipboard")=>crate::host::clipboard::available(),
        Some(command @ ("copy_timeline_clips"|"paste_timeline_clipboard"|"duplicate_clips_bulk"|"remove_clip"|"remove_clips"))=>{
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,false))};
            let outcome=(||->Result<HostReply,String>{
                if full {return Err("native media request budget exceeded".into());}
                let owner=link.owner()?;let document=owner.editor_document()?;let lease=link.authorize(&document)?;
                if !owner.project_history_host().is_some_and(|host|host.can_clipboard_items()) {return Err("host media clipboard API unavailable".into());}
                let editor=owner.editor_session()?;
                document.host_undo.begin_history(&view_id,id)?;
                if let Err(error)=editor.enqueue(crate::editor::session::UiRequest {id,command:"plugin_editor_barrier".into(),args:serde_json::json!({}),sink,link:Some(link.clone())}) {
                    document.host_undo.finish_history(&view_id,id);return Err(error);
                }
                Ok(HostReply {editor,document:Arc::downgrade(&document),lease,until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:None,jump:None,
                    imported:None,geometry:None,split:None,media:None,action:Some(MediaAction {command:command.into(),input:request.get("args").cloned().unwrap_or_else(||serde_json::json!({}))})})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.undo_document=Some(reply.document.clone());state.mark_pending(id,false);state.history_requests.insert(id);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
        },
        // Handled unconditionally (no `is_some()` guard): "no host undo stack" is the
        // `LocalHistory` implementation, and `history_authority()` always returns an authority
        // (see `host::history`).
        Some("get_history_state")=>{
            let link=state.borrow().link.clone();( ||->Result<serde_json::Value,String>{
                // Do not fetch the document first: the local stack needs none (Capture has only
                // the local stack).
                let owner=link.owner()?;
                let identity=interaction_identity(&link)?;
                owner.history_authority().snapshot(&||interaction_unchanged(&link,&identity))
            })()
        },
        Some(command @ ("history_step"|"history_seek"))=>{
            let (link,sink)={let state=state.borrow();(state.link.clone(),state.sink.clone())};
            // Host authority stack: async path (wait for in-flight writes before jumping).
            // Compare with `"host"`, the value `ProjectHistory::backend()` returns.
            let uses_host = link
                .owner()
                .is_ok_and(|owner| owner.history_authority().backend() == "host");
            // Host mode always goes to the host: a param gesture has a real host undo entry
            // (anchor), and a host step moves the cursor so `service_param_history` reloads the
            // `ParamHistory` snapshot by host_entry; no bitmap routing by "is the current step a
            // param step". Without a host stack (`LocalHistory`) the session queue's local history
            // is used.
            if !uses_host {
                // Local authority stack: same queue as normal commands (ordered after queued
                // writes, no extra barrier, not blocked by `host_undo.pending`).
                let full=state.borrow_mut().pending_full(id,false);
                let outcome=if full {Err("pending request budget exceeded".into())} else {
                    link.owner().and_then(|owner|owner.editor_session()?.enqueue(crate::editor::session::UiRequest {
                        id,command:command.into(),args:request.get("args").cloned().unwrap_or_else(||serde_json::json!({})),sink,link:Some(link.clone()),
                    }))
                };
                match outcome {Ok(())=>{state.borrow_mut().mark_pending(id,false);Ok(serde_json::Value::Null)},Err(error)=>Err(error)}
            } else {
            let outcome=(||->Result<HostReply,String>{
                if state.borrow_mut().pending_full(id,false) {return Err("native history request budget exceeded".into());}
                let owner=link.owner()?;let document=owner.editor_document()?;let lease=link.authorize(&document)?;let editor=owner.editor_session()?;
                // The host only steps one entry at a time: pass the direction or target and let
                // `history_jump_to` converge by real distance. The plugin-side line is logged in
                // `editor/commands.rs`; together they answer what an undo did.
                log::info!("[undo] step delta={:?} target=host entry={:?}",request["args"]["delta"].as_i64(),request["args"]["position"].as_i64());
                let jump=match request["args"]["delta"].as_i64() {
                    Some(delta) if delta<0=>HistoryJump::Undo,
                    Some(delta) if delta>0=>HistoryJump::Redo,
                    _=>HistoryJump::Position(request["args"]["position"].as_i64().filter(|v|(0..10000).contains(v)).ok_or("invalid host history position")? as i32)
                };
                state.borrow_mut().undo_document=Some(Arc::downgrade(&document));
                document.host_undo.begin_history(&view_id,id)?;
                if let Err(error)=editor.enqueue(crate::editor::session::UiRequest {id,command:"plugin_history_barrier".into(),args:serde_json::json!({}),sink,link:Some(link.clone())}) {
                    document.host_undo.finish_history(&view_id,id);return Err(error);
                }
                Ok(HostReply {editor,document:Arc::downgrade(&document),lease,until:std::time::Instant::now()+std::time::Duration::from_secs(30),attempts:0,next_attempt:std::time::Instant::now(),value:None,jump:Some(jump),imported:None,geometry:None,split:None,media:None,action:None})
            })();
            match outcome {Ok(reply)=>{let mut state=state.borrow_mut();state.mark_pending(id,false);state.history_requests.insert(id);state.host_replies.insert(id,reply);return;},Err(error)=>Err(error)}
            }
        },
        // -- Host Key Relay (yielding host-reserved shortcuts) --
        //
        // Inline in the view layer because all state is on EditorClient (state machine, platform
        // primitive, pending events), like `set_transport`. Reply immediately: the probe (90 ms)
        // and observation window (400 ms) come later, and delaying the reply would make a second
        // press hit "in-flight".
        Some("host_key_relay")=>{
            // Two entries: a binding hit but refused by the capability matrix (`action` set; needs
            // the probe against double firing) vs no binding hit (`action` empty; delivered
            // directly). The difference is in the state machine.
            let action=request["args"]["action"].as_str().unwrap_or_default().to_owned();
            // No `?` here: this closure returns `windows::core::Result` (COM) while failures must
            // become `Err(String)` for the reply branch below; branch explicitly.
            match host_key_relay::Stroke::from_json(&request["args"]) {
                Some(stroke)=>{
                    let outcome=if action.is_empty(){
                        state.borrow_mut().relay.on_unbound(std::time::Instant::now(),stroke)
                    }else{
                        let reading=state.borrow().link.owner().ok().and_then(|owner|owner.transport_reading());
                        let verifiable=relay_observable(&action);
                        state.borrow_mut().relay.on_key_with(std::time::Instant::now(),&action,stroke,reading,verifiable)
                    };
                    apply_relay_effects(state,outcome.effects);
                    Ok(serde_json::json!({
                        "accepted":matches!(outcome.verdict,host_key_relay::KeyVerdict::Accepted),
                        "reason":outcome.verdict.reason(),
                    }))
                }
                // Key not in the table / invalid payload: the yield does not hold. Say so in the
                // reply (the frontend falls back) instead of failing the command.
                None=>Ok(serde_json::json!({
                    "accepted":false,
                    "reason":host_key_relay::RejectReason::UnsupportedKey.as_str(),
                })),
            }
        }
        // Hand keyboard focus back to the host: the deterministic yield path (delivers no key,
        // only moves focus). When window-message delivery fails this is the sure path; focus really
        // leaves, so it is an explicit menu item, not the default.
        Some("host_key_focus")=>{
            let (window, previous)={let state=state.borrow();(state.window, state.previous_focus)};
            let previous=if previous==0 {None} else {Some(previous)};
            let result={let mut state=state.borrow_mut();state.escape.focus_host(window, previous)};
            Ok(match result {
                Ok(())=>{
                    log_relay("fidelity=focus handed the keyboard back to the host");
                    serde_json::json!({"ok":true})
                }
                Err(error)=>{
                    // Warn: a silent failure would make "handed back but host ignored it" and
                    // "never executed" indistinguishable.
                    log::warn!("[relay] keyboard handback failed: {}", error.as_str());
                    serde_json::json!({"ok":false,"reason":error.as_str()})
                }
            })
        }
        Some("host_key_owned_set")=>{
            let set=host_key_relay::OwnedStrokes::from_json(&request["args"]["strokes"]);
            let count=set.len();
            state.borrow_mut().owned=set;
            Ok(serde_json::json!({"ok":true,"count":count}))
        }
        // Dropped real disk files: Windows rewrites them to `import_audio_item` before this
        // function (see `native_file_request` in `gui/windows.rs`); WebKit platforms use native
        // drop events. Landing here means the page used the WebView2 API: say how to import.
        Some("import_native_audio_file")=>Err(
            "this window cannot read the disk path of a dropped file; drop it on the window itself or use the File menu".into()),
        Some(command)=>{
            // Capture commands are intercepted in the view layer: all their state is on
            // `ExtensionOwner`, which session dispatch cannot reach (same as `set_transport`).
            if crate::capture::commands::is_capture_command(command) {
                let link=state.borrow().link.clone();
                let outcome=(||->Result<serde_json::Value,String>{
                    let owner=link.owner()?;
                    crate::capture::commands::handle(&owner,command,&request["args"])
                })();
                let reply=match outcome {
                    Ok(value)=>serde_json::json!({"version":1,"viewId":view_id,"id":id,"ok":true,"value":value}),
                    Err(error)=>serde_json::json!({"version":1,"viewId":view_id,"id":id,"ok":false,"error":error}),
                };
                state.borrow_mut().post(reply);
                return;
            }
            if command=="set_transport" && request["args"]["playheadSec"].is_number() {
                let link=state.borrow().link.clone();
                let result=(||->Result<(),String> {
                    let position=request["args"]["playheadSec"].as_f64().ok_or("invalid seek position")?;
                    let owner=link.owner()?;
                    // Record the intent before delivering: delivery is async while polling / push
                    // reads from the next beat, otherwise the position jumps there and back.
                    if let Some(clock) = owner.host_clock() {
                        clock.request_seek(position);
                    }
                    // seek is delivered too: the same model-thread guard applies.
                    let playback=owner.host_playback().ok_or("host does not provide ARA playback control")?;
                    // Queued is accepted: a locate is an eventual intent, not an immediate readout.
                    let _queued=request_host_playback(&playback,
                        crate::editor::host_threads::PlaybackRequest::SetPosition(position))?;
                    // Sync the real host cursor before the seek reply, so the last UI tick's old
                    // position is not published.
                    owner.refresh_host_transport();Ok(())
                })();
                if let Err(error)=result {
                    state.borrow_mut().post(serde_json::json!({"version":1,"viewId":view_id,"id":id,"ok":false,"error":error}));return;
                }
            }
            // Slow-lane commands take no pending slot and are not judged by 30 s (see
            // `SLOW_PENDING_TTL`); the single criterion source is `commands::lane`.
            let slow=crate::editor::commands::is_slow(command);
            let (link,sink,full)={let mut state=state.borrow_mut();(state.link.clone(),state.sink.clone(),state.pending_full(id,slow))};
            let history_context=link.owner().ok().and_then(|owner|{
                let document=owner.editor_document().ok()?;let host=owner.project_history_host()?;
                let lease=link.authorize(&document).ok()?;Some((document,host,lease))
            });
            let mut undo_started=false;
            if let Some((document,host,lease))=&history_context {
                state.borrow_mut().undo_document=Some(Arc::downgrade(document));
                if command=="begin_undo_group" {
                    // Store the label before the block opens: the block opens at the first real
                    // write and `Undo_EndBlock2`'s label can only be given then (an empty gesture
                    // must create no undo record).
                    if let Some(label)=request["args"]["label"].as_str() {
                        document.host_undo.set_label(label);
                    }
                    // Param gestures (`param_*`) change only plugin curves, so a P_EXT anchor is
                    // needed to get a real host entry; geometry / import gestures change the host.
                    let anchor=request["args"]["label"].as_str().is_some_and(|label|label.starts_with("param_"));
                    document.host_undo.begin_group(&view_id,anchor);
                }
                if command=="end_undo_group" {
                    // Order is fixed here, independent of heartbeat timing: at `Undo_EndBlock2` the
                    // host decides whether to store our component state in the undo point, which
                    // depends on whether we declared dirty (`IComponentHandler2::setDirty`); the
                    // block closes synchronously, so mark dirty before closing it.
                    link.flush_dirty();
                    document.host_undo.end_group(&view_id);
                }
                if crate::editor::commands::mutates_audio(command) || command=="set_param_block_edits" {
                    let checkpoint=request["args"]["checkpoint"].as_bool().unwrap_or(true);
                    let anchor=crate::editor::commands::anchors_host_undo(command);
                    match document.host_undo.begin_request(&view_id,id,checkpoint,false,anchor,host,&||link.authorize(document).is_ok_and(|current|current==*lease)) {
                        Ok(())=>undo_started=true,
                        Err(error)=>{state.borrow_mut().post(serde_json::json!({"version":1,"viewId":view_id,"id":id,"ok":false,"error":error}));return;},
                    }
                }
            }
            let outcome=if full {Err("native pending request budget exceeded".into())} else {
                link.owner().and_then(|owner|owner.editor_session()?.enqueue(crate::editor::session::UiRequest {
                    id,command:command.into(),args:request.get("args").cloned().unwrap_or_else(||serde_json::json!({})),sink,link:Some(link.clone()),
                }))
            };
            match outcome {
                Ok(())=>{let mut state=state.borrow_mut();state.mark_pending(id,slow);if undo_started {if let Some((document,_,_))=&history_context {state.undo_requests.insert(id,Arc::downgrade(document));}}return;},
                Err(error)=>{
                    if let Some((document,_,_))=&history_context {
                        if undo_started {document.host_undo.finish_request(&view_id,id);}
                        if command=="begin_undo_group" {document.host_undo.end_group(&view_id);}
                    }Err(error)
                },
            }
        },
        None=>Err(String::from("native command missing")),
    };
    // Exactly one line here: the single common exit of all client-side command failures. Keyed
    // per command (`cmd_failed:<command>`): at most one line per 10 s with the suppressed count.
    if let Err(error) = &result {
        let command = request["command"].as_str().unwrap_or("?");
        // Same rule as the actor side: errors the frontend handles are not faults,
        // see `errors::is_caller_handled`.
        let level = if crate::editor::errors::is_caller_handled(error) {
            log::Level::Debug
        } else {
            log::Level::Warn
        };
        hifishifter_kernel::log_limiter::emit_limited_key(
            level,
            &format!("cmd_failed:{command}"),
            format_args!("[cmd] {command} failed (client): {error}"),
        );
    }
    let response = match result {
        Ok(value) => {
            serde_json::json!({"version":1,"viewId":view_id,"id":id,"ok":true,"value":value})
        }
        // `errorKind` lets the frontend tell transient failure from a finished session (which must
        // stop polling, see `editor::classify_error`).
        Err(error) => serde_json::json!({"version":1,"viewId":view_id,"id":id,"ok":false,
            "errorKind":crate::editor::classify_error(&error),
            "errorCode":crate::editor::errors::terminal_error_code(&error),"error":error}),
    };
    state.borrow_mut().post(response);
}
#[cfg(test)]
mod pending_budget_tests {
    use super::*;

    /// Invariant: slow-lane requests take no pending slot (the 32 slots guard host-write replies;
    /// slow tasks hold none and polling must not crowd them out).
    #[test]
    fn a_slow_request_does_not_consume_the_fast_budget() {
        assert!(
            budget_exhausted(PENDING_BUDGET, false, false),
            "快车道满了就该拒"
        );
        assert!(
            !budget_exhausted(PENDING_BUDGET, false, true),
            "慢车道不占那 32 个名额"
        );
        assert!(
            budget_exhausted(PENDING_BUDGET - 1, true, false),
            "同一个 id 重复在途必须拒（否则回执会串号）"
        );
        assert!(!budget_exhausted(0, false, false));
    }

    /// Invariant: slow requests get a minutes-level budget, not 30 s (`PENDING_TTL` would judge
    /// a running 31-134 s benchmark as a lost reply).
    #[test]
    fn a_slow_request_gets_the_long_budget() {
        let fast = Pending {
            since: std::time::Instant::now(),
            slow: false,
        };
        let slow = Pending {
            since: std::time::Instant::now(),
            slow: true,
        };
        assert_eq!(fast.ttl(), PENDING_TTL);
        assert_eq!(slow.ttl(), SLOW_PENDING_TTL);
        assert!(
            SLOW_PENDING_TTL >= PENDING_TTL * 10,
            "慢车道的预算必须是分钟级，否则等于没改"
        );
    }
}

#[cfg(test)]
mod backoff_tests {
    use super::*;

    /// Invariant: re-delivery backs off and is capped: monotonic non-decreasing, first step at
    /// the timer rate, capped (a never-converging wait would otherwise cost ~1500
    /// `get_timeline_state` calls).
    #[test]
    fn host_reply_retry_backoff_grows_and_is_capped() {
        let first = host_reply_retry_backoff(1);
        assert_eq!(
            first,
            std::time::Duration::from_millis(20),
            "第一档保持与 20 ms 定时器同频，正常情况不受影响"
        );
        let mut previous = std::time::Duration::ZERO;
        for attempt in 1..=HOST_REPLY_RETRY_BUDGET {
            let delay = host_reply_retry_backoff(attempt);
            assert!(delay >= previous, "退避不得回退（attempt={attempt}）");
            assert!(
                delay <= std::time::Duration::from_millis(500),
                "退避必须封顶，否则收敛会慢到不可接受（attempt={attempt}）"
            );
            previous = delay;
        }
    }
}

#[cfg(test)]
mod bootstrap_tests;

#[cfg(test)]
mod group_id_tests {
    use super::host_group_id_for;
    use crate::host::host_edit::HOST_GROUP_ID_MAX;

    fn raw_first_four(key: &str) -> u32 {
        let digest = blake3::hash(key.as_bytes());
        u32::from_le_bytes(digest.as_bytes()[..4].try_into().unwrap())
    }

    /// Group ids must fall inside the range the host accepts (a mask to `2^31-1` was rejected by
    /// `host_edit` for about 7% of groups).
    #[test]
    fn host_group_ids_stay_inside_the_host_accepted_range() {
        let mut highest = 0_i32;
        for i in 0..20_000 {
            let id = host_group_id_for(&[format!("clip-{i}")]);
            assert!((1..=HOST_GROUP_ID_MAX).contains(&id), "越界 id: {id}");
            highest = highest.max(id);
        }
        // The distribution should cover the upper half, or entropy after folding is unproven.
        assert!(
            highest > HOST_GROUP_ID_MAX / 2,
            "取值上界偏低，折进区间可能压掉了熵：{highest}"
        );
    }

    /// Samples contain values the old implementation rejected; they must now fold into the range.
    #[test]
    fn values_the_old_mask_would_have_rejected_are_now_in_range() {
        let mut rejected_by_old = 0;
        for i in 0..20_000 {
            let key = format!("clip-{i}");
            if raw_first_four(&key) & 0x7fff_ffff > HOST_GROUP_ID_MAX as u32 {
                rejected_by_old += 1;
                let id = host_group_id_for(&[key]);
                assert!((1..=HOST_GROUP_ID_MAX).contains(&id), "仍越界: {id}");
            }
        }
        assert!(
            rejected_by_old > 0,
            "样本里应存在旧实现会拒绝的取值，否则本测试没覆盖到回归"
        );
    }

    /// The same selection must map identically: regrouping must not keep renumbering.
    #[test]
    fn the_same_selection_always_maps_to_the_same_group() {
        let first = host_group_id_for(&["b".into(), "a".into()]);
        let second = host_group_id_for(&["b".into(), "a".into()]);
        assert_eq!(first, second);
    }
}

#[cfg(test)]
mod startup_settings_tests {
    use super::*;
    #[test]
    fn startup_preferences_and_dock_settings_do_not_wait_for_an_editor_actor() {
        let link = Arc::new(crate::editor::routing::EditorLink::default());
        let state = EditorClient::open(link);
        let view = state.borrow().view_id.clone();
        for (index, command) in ["ui_kv_dump", "get_ui_settings"].iter().enumerate() {
            on_message(&state,&serde_json::json!({"version":1,"viewId":view,"id":index+1,"command":command,"args":{}}).to_string());
            let client = state.borrow();
            assert!(
                client.pending.is_empty(),
                "startup settings must not enter the session queue"
            );
            let reply: serde_json::Value =
                serde_json::from_str(&client.queue.back().expect("immediate response").0).unwrap();
            assert_eq!(
                reply["ok"], true,
                "{command} must work before the editor route binds"
            );
            assert_eq!(
                reply["value"],
                crate::editor::commands::startup_settings(command).unwrap()
            );
        }
    }
}
