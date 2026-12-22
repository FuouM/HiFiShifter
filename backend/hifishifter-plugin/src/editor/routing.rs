//! Associates instances through real VST3 connection messages; only live tokens registered by
//! this process are accepted, the last track is never guessed.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/routing.md
use crate::render::extension::ExtensionOwner;
use hifishifter_plugin_core::sync::MutexExt;
// `IComponentHandler2` is a VST3-host-only interface; its vocabulary comes from the shared
// `vst3_abi` (same for the REAPER native extension).
use crate::vst3_abi::{platform_iid, TResult, UnknownVtbl, K_RESULT_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
fn routes() -> &'static Mutex<HashMap<String, Weak<ExtensionOwner>>> {
    static ROUTES: OnceLock<Mutex<HashMap<String, Weak<ExtensionOwner>>>> = OnceLock::new();
    ROUTES.get_or_init(Default::default)
}
/// All still-live editor links in the process (heartbeat traversal); `Weak` only.
fn links() -> &'static Mutex<Vec<Weak<EditorLink>>> {
    static LINKS: OnceLock<Mutex<Vec<Weak<EditorLink>>>> = OnceLock::new();
    LINKS.get_or_init(Default::default)
}

/// All still-live component owners (heartbeat); needed besides links (see the design notes).
pub(crate) fn live_owners() -> Vec<Arc<ExtensionOwner>> {
    let mut all = routes().lock_or_recover();
    all.retain(|_, owner| owner.strong_count() > 0);
    let mut owners: Vec<Arc<ExtensionOwner>> = Vec::new();
    for owner in all.values().filter_map(Weak::upgrade) {
        // Drop closed instances: they can serve no command and must not count as the sole owner.
        if owner.is_closed() {
            continue;
        }
        if owners
            .iter()
            .any(|known| std::ptr::eq(Arc::as_ptr(known), Arc::as_ptr(&owner)))
        {
            continue;
        }
        owners.push(owner);
    }
    owners
}

/// Index of the leader in a group: lowest rank, ties go to the first arrival.
pub(crate) fn choose_leader(ranks: &[u8]) -> usize {
    let mut best = 0usize;
    for (index, rank) in ranks.iter().enumerate().skip(1) {
        if *rank < ranks[best] {
            best = index;
        }
    }
    best
}

/// Heartbeat lanes: one leader per document (`view_attached`, then `is_non_playback`, then the
/// first), the others only do side sampling. Returns `(leaders, followers)`.
pub(crate) fn live_document_leaders() -> (Vec<Arc<ExtensionOwner>>, Vec<Arc<ExtensionOwner>>) {
    let owners = live_owners();
    // Group key: document pointer, or the instance itself when there is no document.
    let mut groups: Vec<((u8, usize), Vec<usize>)> = Vec::new();
    for (index, owner) in owners.iter().enumerate() {
        let key = match owner.editor_document() {
            Ok(document) => (1u8, Arc::as_ptr(&document) as usize),
            Err(_) => (0u8, Arc::as_ptr(owner) as usize),
        };
        match groups.iter_mut().find(|(known, _)| *known == key) {
            Some((_, members)) => members.push(index),
            None => groups.push((key, vec![index])),
        }
    }
    let mut leader_of = vec![false; owners.len()];
    for (_, members) in &groups {
        let rank = |index: usize| -> u8 {
            let owner = &owners[index];
            if owner.view_attached() {
                0
            } else if owner.is_non_playback() {
                1
            } else {
                2
            }
        };
        let ranks: Vec<u8> = members.iter().copied().map(rank).collect();
        let offset = choose_leader(&ranks);
        leader_of[members[offset]] = true;
    }
    let mut leaders = Vec::new();
    let mut followers = Vec::new();
    for (index, owner) in owners.into_iter().enumerate() {
        if leader_of[index] {
            leaders.push(owner);
        } else {
            followers.push(owner);
        }
    }
    (leaders, followers)
}

/// All still-live links; dead `Weak`s are reclaimed on the way.
pub(crate) fn live_links() -> Vec<Arc<EditorLink>> {
    let mut all = links().lock_or_recover();
    all.retain(|link| link.strong_count() > 0);
    all.iter().filter_map(Weak::upgrade).collect()
}

/// All links belonging to this document (`setDirty` is component-level; see the design notes).
pub(crate) fn links_of_document(id: crate::render::ownership::DocumentId) -> Vec<Arc<EditorLink>> {
    live_links()
        .into_iter()
        .filter(|link| {
            link.owner().is_ok_and(|owner| {
                owner
                    .editor_document()
                    .is_ok_and(|document| document.id == id)
            })
        })
        .collect()
}

/// Marks every link of this document dirty; returns how many.
pub(crate) fn mark_document_dirty(id: crate::render::ownership::DocumentId) -> usize {
    let links = links_of_document(id);
    for link in &links {
        link.mark_dirty();
    }
    links.len()
}

/// Flushes all dirty links; returns `(setDirty calls made, links visited)`. Host thread only;
/// tests only (production uses [`mark_leader_dirty`] plus the heartbeat).
#[cfg(test)]
pub(crate) fn flush_all_dirty() -> (usize, usize) {
    let links = live_links();
    let flushed = links.iter().filter(|link| link.flush_dirty()).count();
    (flushed, links.len())
}

/// Marks one link of this document dirty: the single declaration point of the project dirty flag.
pub(crate) fn mark_leader_dirty(id: crate::render::ownership::DocumentId) -> usize {
    let links = links_of_document(id);
    let Some(link) = links.first() else {
        return 0;
    };
    link.mark_dirty();
    1
}

pub struct RouteLease {
    token: String,
}
impl RouteLease {
    /// Registers the component's own owner; dropping the lease revokes it, so extra `Arc`s cannot
    /// make a destroyed component connectable again.
    pub fn new(owner: &Arc<ExtensionOwner>) -> Self {
        static SEQUENCE: AtomicU64 = AtomicU64::new(1);
        let input = format!(
            "{}-{}-{:?}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
        );
        let token = blake3::hash(input.as_bytes()).to_hex().to_string();
        routes()
            .lock_or_recover()
            .insert(token.clone(), Arc::downgrade(owner));
        Self { token }
    }
    pub fn token(&self) -> &str {
        &self.token
    }
}
impl Drop for RouteLease {
    fn drop(&mut self) {
        routes().lock_or_recover().remove(&self.token);
    }
}
/// How the editor route was established (kept distinct for diagnostics).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RouteOrigin {
    /// The host completed the VST3 `IConnectionPoint` handshake.
    HostHandshake,
    /// No handshake; bound to the sole live instance in the process (see [`bind_sole_owner`]).
    SoleOwnerFallback,
    /// The format shell knows the instance directly (CLAP); not a guess.
    Direct,
}

/// Route state shared by the diagnostics package, `plugin_health` and the frontend.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RouteState {
    /// View just built, handshake result not out yet; not an error.
    WaitingHost,
    /// Bound by the host handshake.
    Bound,
    /// Bound by the fallback.
    Fallback,
    /// Failed explicitly (reason: [`EditorLink::route_failure`]).
    Unbound,
}

impl RouteState {
    /// Stable wire format (one copy for all languages and versions).
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            RouteState::WaitingHost => "waiting-host",
            RouteState::Bound => "bound",
            RouteState::Fallback => "fallback",
            RouteState::Unbound => "unbound",
        }
    }
}

#[derive(Default)]
struct Binding {
    token: Option<String>,
    generation: u64,
    /// Only meaningful when `token` exists.
    origin: Option<RouteOrigin>,
    /// Reason of the fallback failure; written once (`ui_tick` runs every 20 ms).
    failure: Option<String>,
    /// The link was bound once (`clear()` keeps it): tells "not connected yet" from "disconnected".
    ever_bound: bool,
}
const IID_COMPONENT_HANDLER2: [u32; 4] = [0xF040B4B3, 0xA36045EC, 0xABCDC045, 0xB4D5A2CC];
#[repr(C)]
struct Handler2Vtbl {
    base: UnknownVtbl,
    set_dirty: unsafe extern "system" fn(*mut c_void, u8) -> TResult,
}
#[derive(Default)]
pub struct EditorLink {
    binding: Mutex<Binding>,
    handler2: Mutex<usize>,
    dirty: std::sync::atomic::AtomicBool,
    /// Whether the first "setDirty ok" evidence was already logged.
    dirty_logged: std::sync::atomic::AtomicBool,
    /// Lease held by a direct link itself (VST3 holds it on the component side).
    lease: Mutex<Option<RouteLease>>,
}
fn release_handler(pointer: usize) {
    if pointer != 0 {
        unsafe {
            let pointer = pointer as *mut c_void;
            ((**pointer.cast::<*const UnknownVtbl>()).release)(pointer);
        }
    }
}
impl EditorLink {
    /// Registers in the heartbeat table (once, after the `Arc` exists; duplicates are ignored).
    pub fn register_heartbeat(self: &Arc<Self>) {
        let mut all = links().lock_or_recover();
        if all
            .iter()
            .any(|link| std::ptr::eq(link.as_ptr(), Arc::as_ptr(self)))
        {
            return;
        }
        all.push(Arc::downgrade(self));
    }
}
impl Drop for EditorLink {
    fn drop(&mut self) {
        release_handler(*self.handler2.get_mut().unwrap_or_else(|e| e.into_inner()));
    }
}
impl EditorLink {
    /// Keeps an independent COM reference to the host `IComponentHandler2` (VST3 shell only).
    ///
    /// # Safety
    /// `handler` must point to a live `IComponentHandler` (passed by the host under the
    /// `IEditController::setComponentHandler` contract) and be readable for this call; this only
    /// does `queryInterface` and reference counting and never stores the raw pointer.
    pub unsafe fn set_component_handler(&self, handler: *mut c_void) -> Result<(), String> {
        let next = if handler.is_null() {
            0
        } else {
            let mut out = std::ptr::null_mut();
            // `platform_iid`: hosts compare IIDs bytewise in their own convention.
            let iid = platform_iid(IID_COMPONENT_HANDLER2);
            let result = unsafe {
                ((**handler.cast::<*const UnknownVtbl>()).query)(handler, iid.as_ptr(), &mut out)
            };
            if result != K_RESULT_OK || out.is_null() {
                0
            } else {
                out as usize
            }
        };
        let old = {
            let mut current = self.handler2.lock_or_recover();
            std::mem::replace(&mut *current, next)
        };
        // Log only on change; `available=false` warns (the host would never prompt to save).
        if old != next {
            if next == 0 {
                hifishifter_kernel::log_limiter::emit_limited_key(
                    log::Level::Warn,
                    "undo.component-handler-missing",
                    format_args!(
                        "[undo] IComponentHandler2 available=false; the host will not be told when the project is dirty"
                    ),
                );
            } else {
                crate::log_line("[undo] IComponentHandler2 available=true");
            }
        }
        release_handler(old);
        Ok(())
    }
    pub(crate) fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }
    /// Flushes this link's dirty flag; returns whether the host `setDirty` was really called.
    pub(crate) fn flush_dirty(&self) -> bool {
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return false;
        }
        self.declare_dirty()
    }

    /// Declares "component state changed" again unconditionally (`setDirty(1)`); an event, not a
    /// level (see the design notes).
    pub(crate) fn declare_dirty(&self) -> bool {
        let pointer = *self.handler2.lock_or_recover();
        if pointer == 0 {
            return false;
        }
        let pointer = pointer as *mut c_void;
        let vtbl = unsafe { &*(*(pointer as *const *const Handler2Vtbl)) };
        let result = unsafe { (vtbl.set_dirty)(pointer, 1) };
        // Log only the first success (runs every 20 ms while dirty); failures are rate limited.
        if result != K_RESULT_OK {
            hifishifter_kernel::log_limiter::emit_limited_key(
                log::Level::Warn,
                "undo.set-dirty",
                format_args!("[undo] IComponentHandler2::setDirty failed: result={result}"),
            );
        } else if !self.dirty_logged.swap(true, Ordering::AcqRel) {
            crate::log_line("[undo] IComponentHandler2::setDirty ok (first flush for this view)");
        }
        true
    }
    /// Binds only when both PID and token match a real local component.
    pub fn bind(&self, pid: i64, token: &str) -> Result<(), String> {
        if pid != std::process::id() as i64 || token.len() != 64 {
            return Err("editor route is not local".into());
        }
        let owner = routes()
            .lock_or_recover()
            .get(token)
            .and_then(Weak::upgrade);
        if owner.is_none() {
            return Err("editor route expired or unknown".into());
        }
        let mut binding = self.binding.lock_or_recover();
        binding.generation = binding
            .generation
            .checked_add(1)
            .ok_or("editor route generation exhausted")?;
        binding.token = Some(token.to_owned());
        binding.origin = Some(RouteOrigin::HostHandshake);
        binding.failure = None;
        binding.ever_bound = true;
        Ok(())
    }
    pub fn clear(&self) {
        let mut binding = self.binding.lock_or_recover();
        binding.token = None;
        binding.origin = None;
        binding.generation = binding.generation.saturating_add(1);
    }
    /// Re-validates the lease on every request.
    pub fn owner(&self) -> Result<Arc<ExtensionOwner>, String> {
        let token = {
            let binding = self.binding.lock_or_recover();
            match binding.token.clone() {
                Some(token) => token,
                // Bound before and gone now: the processor disconnected; terminal, not "not yet".
                None if binding.ever_bound => {
                    return Err(crate::editor::errors::FX_PROCESSOR_CLOSED.error())
                }
                None => return Err("FX editor not connected to its processor yet".into()),
            }
        };
        routes()
            .lock_or_recover()
            .get(&token)
            .and_then(Weak::upgrade)
            .filter(|owner| !owner.is_closed())
            .ok_or_else(|| crate::editor::errors::FX_PROCESSOR_CLOSED.error())
    }
    /// Checks the real document and binding generation at queueing and at execution.
    pub(super) fn authorize(
        &self,
        document: &Arc<crate::render::document::DocumentSession>,
    ) -> Result<u64, String> {
        let binding = self.binding.lock_or_recover();
        let token = binding.token.as_ref().ok_or_else(|| {
            if binding.ever_bound {
                crate::editor::errors::FX_PROCESSOR_CLOSED.error()
            } else {
                "FX editor not connected to its processor yet".to_owned()
            }
        })?;
        let owner = routes()
            .lock_or_recover()
            .get(token)
            .and_then(Weak::upgrade)
            .ok_or(crate::editor::errors::FX_PROCESSOR_CLOSED.error())?;
        if !Arc::ptr_eq(&owner.editor_document()?, document) {
            return Err(crate::editor::errors::ROUTE_OTHER_DOCUMENT.error());
        }
        Ok(binding.generation)
    }
    /// Stable identity of this binding (route token + rebind generation), for cache keys.
    pub(super) fn route_identity(&self) -> Option<(String, u64)> {
        let binding = self.binding.lock_or_recover();
        Some((binding.token.as_ref()?.clone(), binding.generation))
    }
}
impl EditorLink {
    /// Builds a direct link for a non-VST3 shell (CLAP): ownership is known, nothing to guess.
    pub fn for_owner(owner: &Arc<ExtensionOwner>) -> Result<Arc<Self>, String> {
        let lease = RouteLease::new(owner);
        let link = Arc::new(Self::default());
        {
            let mut binding = link.binding.lock_or_recover();
            binding.generation = 1;
            binding.token = Some(lease.token().to_owned());
            binding.origin = Some(RouteOrigin::Direct);
            binding.failure = None;
            binding.ever_bound = true;
        }
        *link.lease.lock_or_recover() = Some(lease);
        // Direct links must register for the heartbeat too (`live_links()` drives wrap-up work).
        link.register_heartbeat();
        Ok(link)
    }

    pub(crate) fn is_bound(&self) -> bool {
        self.binding.lock_or_recover().token.is_some()
    }

    pub(crate) fn route_state(&self) -> RouteState {
        let binding = self.binding.lock_or_recover();
        match (&binding.token, binding.origin) {
            (Some(_), Some(RouteOrigin::SoleOwnerFallback)) => RouteState::Fallback,
            (Some(_), _) => RouteState::Bound,
            (None, _) if binding.failure.is_some() => RouteState::Unbound,
            // Bound before and gone: the processor disconnected; the UI must stop spinning.
            (None, _) if binding.ever_bound => RouteState::Unbound,
            (None, _) => RouteState::WaitingHost,
        }
    }

    pub(crate) fn route_failure(&self) -> Option<String> {
        self.binding.lock_or_recover().failure.clone()
    }

    /// Records a fallback failure; only the first is kept.
    pub(crate) fn note_route_failure(&self, reason: String) {
        let mut binding = self.binding.lock_or_recover();
        if binding.failure.is_none() && binding.token.is_none() {
            binding.failure = Some(reason);
        }
    }

    /// Fallback binding to the sole live instance; called only by [`bind_sole_owner`].
    fn bind_fallback(&self, token: &str) {
        let mut binding = self.binding.lock_or_recover();
        binding.generation = binding.generation.saturating_add(1);
        binding.token = Some(token.to_owned());
        binding.origin = Some(RouteOrigin::SoleOwnerFallback);
        binding.failure = None;
        binding.ever_bound = true;
    }
}

/// Structured reason of a fallback binding failure (an enum: no substring matching on strings).
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum FallbackError {
    /// No live plugin instance in the process (the view outlived the component).
    NoOwner,
    /// Several live instances: the mapping is not unique, refuse instead of guessing.
    Ambiguous(usize),
}

impl std::fmt::Display for FallbackError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FallbackError::NoOwner => write!(formatter, "no live plug-in instance"),
            FallbackError::Ambiguous(count) => write!(
                formatter,
                "{count} live plug-in instances; refusing to guess which one owns this editor"
            ),
        }
    }
}

/// The only fallback binding when the handshake did not happen: bind iff exactly one live owner
/// exists, otherwise refuse so two instances' edits are never mixed.
pub(crate) fn bind_sole_owner(link: &EditorLink) -> Result<(), FallbackError> {
    if link.is_bound() {
        return Ok(());
    }
    let owners = live_owners();
    let token = sole_token(&owners)?;
    link.bind_fallback(&token);
    Ok(())
}

/// Test entry: runs the fallback over a given candidate set.
#[cfg(test)]
fn bind_sole_owner_with(
    link: &EditorLink,
    candidates: &[Arc<ExtensionOwner>],
) -> Result<(), FallbackError> {
    let token = sole_token(candidates)?;
    link.bind_fallback(&token);
    Ok(())
}

/// Picks the sole instance from the candidates and takes its lease token (pure function).
fn sole_token(candidates: &[Arc<ExtensionOwner>]) -> Result<String, FallbackError> {
    match candidates {
        [] => Err(FallbackError::NoOwner),
        [only] => token_of(only).ok_or(FallbackError::NoOwner),
        many => Err(FallbackError::Ambiguous(many.len())),
    }
}

fn token_of(owner: &Arc<ExtensionOwner>) -> Option<String> {
    let all = routes().lock_or_recover();
    all.iter().find_map(|(token, weak)| {
        weak.upgrade()
            .filter(|candidate| Arc::ptr_eq(candidate, owner))
            .map(|_| token.clone())
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod heartbeat_leader_tests {
    use super::choose_leader;

    /// The instance with a view always wins: it is the only one that can drive the document-level
    /// heartbeat.
    #[test]
    fn the_view_attached_owner_wins_over_playback_owners() {
        // 53 instances: 1 with a view (rank 0), 52 playback (rank 2).
        let mut ranks = vec![2u8; 53];
        ranks[37] = 0;
        assert_eq!(choose_leader(&ranks), 37);
    }

    /// Without a view fall back to the "non-playback" role (a background-loaded project).
    #[test]
    fn without_a_view_the_non_playback_role_is_the_fallback() {
        let ranks = [2u8, 1, 2, 2];
        assert_eq!(choose_leader(&ranks), 1);
    }

    /// Ties go to the first member: the order in a group must be stable or the leader changes on
    /// every tick.
    #[test]
    fn ties_are_broken_by_the_first_member() {
        let ranks = [2u8, 2, 2];
        assert_eq!(choose_leader(&ranks), 0);
        assert_eq!(choose_leader(&[0u8]), 0);
    }
}
