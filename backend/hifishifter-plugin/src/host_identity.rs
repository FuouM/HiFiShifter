//! Host identification: an evidence chain instead of "what the host calls itself".
//!
//! Design notes: docs/backend/hifishifter-plugin/host_identity.md

/// Where one piece of evidence came from (logged, so the alias table can be extended later).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceSource {
    EnvOverride,
    AraName,
    ProcessImage,
    Ancestor,
    Vst3Name,
}

impl EvidenceSource {
    /// Stable code (logs and diagnostics bundle only; **append-only**).
    pub fn as_str(self) -> &'static str {
        match self {
            EvidenceSource::EnvOverride => "env-override",
            EvidenceSource::AraName => "ara-name",
            EvidenceSource::Vst3Name => "vst3-name",
            EvidenceSource::ProcessImage => "process-image",
            EvidenceSource::Ancestor => "process-ancestor",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    pub source: EvidenceSource,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostIdentity {
    /// Display name (used for log file names and the UI); "unknown" when unrecognised.
    pub display: String,
    /// Source of the evidence that hit the alias table.
    pub source: Option<EvidenceSource>,
    /// The matched text (alias table key or the host's own words).
    pub matched: Option<String>,
    /// When the host was recognised through a wrapper, the wrapper's name.
    pub via: Option<String>,
    /// All evidence (in collection order) for logs and the diagnostics bundle.
    pub evidence: Vec<Evidence>,
}

impl HostIdentity {
    pub fn unknown() -> Self {
        Self {
            display: "unknown".to_string(),
            source: None,
            matched: None,
            via: None,
            evidence: Vec::new(),
        }
    }

    /// First log line: who the host is and what it was recognised by.
    pub fn describe(&self) -> String {
        let mut parts = vec![format!("display=\"{}\"", self.display)];
        match self.source {
            Some(source) => parts.push(format!("source={}", source.as_str())),
            None => parts.push("source=none".to_string()),
        }
        if let Some(matched) = &self.matched {
            parts.push(format!("matched=\"{matched}\""));
        }
        if let Some(via) = &self.via {
            parts.push(format!("via=\"{via}\""));
        }
        let evidence: Vec<String> = self
            .evidence
            .iter()
            .map(|item| format!("{}:{}", item.source.as_str(), item.name))
            .collect();
        parts.push(format!("evidence=[{}]", evidence.join(", ")));
        format!("host identity: {}", parts.join(" "))
    }
}

/// Process-level reading "the host belongs to the VEGAS Creative Software family".
/// A global atomic so the audio thread can read it lock-free; written once on success.
static HOST_IS_VEGAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the host identity was resolved successfully once (diagnostics; `false` = unknown only).
static HOST_IDENTITY_RESOLVED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// Whether the first identification result was already logged (not once per setupProcessing).
static HOST_IDENTITY_REPORTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Record one identification result (called only by `resolve_and_record_host_identity`).
pub fn note_identity(identity: &HostIdentity) {
    let display = identity.display.to_ascii_lowercase();
    let is_vegas = display.contains("vegas")
        || display.contains("acid")
        || display.contains("sound forge")
        || identity.evidence.iter().any(|item| {
            let name = item.name.to_ascii_lowercase();
            name.contains("sfvstwrap")
                || name.contains("audio_plugin_scan_server")
                || name.contains("vegas")
        });
    if identity.display != "unknown" {
        HOST_IDENTITY_RESOLVED.store(true, std::sync::atomic::Ordering::Release);
    }
    if is_vegas {
        HOST_IS_VEGAS.store(true, std::sync::atomic::Ordering::Release);
    }
    // "Who was the host recognised as" is the only prior of the preview decision; see design
    // notes.
    if !HOST_IDENTITY_REPORTED.swap(true, std::sync::atomic::Ordering::AcqRel) {
        log::warn!(
            "[host] identity resolved at create/setup: display=\"{}\" vegas_family={} evidence={}",
            identity.display,
            is_vegas,
            identity.evidence.len()
        );
    }
}

#[allow(dead_code)]
pub fn identity_resolved() -> bool {
    HOST_IDENTITY_RESOLVED.load(std::sync::atomic::Ordering::Acquire)
}

pub fn is_vegas_family() -> bool {
    HOST_IS_VEGAS.load(std::sync::atomic::Ordering::Acquire)
}

/// Whether the VST3 component **hides** the ARA entry points (`IPlugInEntryPoint` /
/// `IPlugInEntryPoint2`) from this host.
///
/// Only the VEGAS family (`is_vegas_family`) is covered: its bridge refuses to load a module
/// the scanner marked as ARA. This gates **load compatibility**, not editor capability; the
/// evidence chain is in the design notes.
pub fn hide_ara_entry_points() -> bool {
    let no_ara = std::env::var("HIFISHIFTER_NO_ARA").ok();
    let force_ara = std::env::var("HIFISHIFTER_FORCE_ARA").ok();
    ara_entry_points_hidden(is_vegas_family(), no_ara.as_deref(), force_ara.as_deref())
}

/// Pure decision of [`hide_ara_entry_points`] (for unit tests).
///
/// `no_ara` / `force_ara` are the readings of `HIFISHIFTER_NO_ARA` / `HIFISHIFTER_FORCE_ARA`
/// (`None` = unset). Priority: `NO_ARA=1` is a global kill switch and beats everything;
/// `FORCE_ARA=1` only overrides the family gate; with both set to 1, **hide** wins.
fn ara_entry_points_hidden(
    vegas_family: bool,
    no_ara: Option<&str>,
    force_ara: Option<&str>,
) -> bool {
    if no_ara.map(str::trim) == Some("1") {
        return true;
    }
    if force_ara.map(str::trim) == Some("1") {
        return false;
    }
    vegas_family
}

/// The host's **self-reported** application name (VST3: the latest result of
/// `IHostApplication::getName`). Process-level fact; only the VST3 shell writes it.
/// Never branch on it: differences must be decided by capability probing.
static HOST_APPLICATION_NAME: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Register the host's self-reported application name (the VST3 shell calls this after a
/// successful `IHostApplication` handshake).
pub fn note_host_application_name(name: &str) {
    *HOST_APPLICATION_NAME
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(name.to_owned());
}

/// Read back the host's self-reported application name (`None` if unknown). Read-only, for the
/// evidence chain and diagnostics output.
pub fn host_application_name() -> Option<String> {
    HOST_APPLICATION_NAME
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Collect all evidence, decide the host and switch the log to `plugin-<format>-<host>.log`.
///
/// Shared by the VST3 and CLAP shells. It may be called repeatedly: once a non-unknown result
/// exists it is not recomputed, so the log file name does not flip.
pub fn resolve_and_record(evidence: &[Evidence]) -> HostIdentity {
    let identity = resolve_identity(evidence);
    note_identity(&identity);
    /*
     * 【身份是**进程级事实**，不是每个实例的事件】宿主为每个 playback region 建一个
     * 实例，于是这一行在 53 实例的工程里出现 53 次（现场 315 行），内容逐字相同。
     * 边沿触发保留它真正的语义：识别结果**变了**才重新出现（Cubase 的"先 unknown、
     * 后拿到名字"正需要这一条），而同一份结果只写一次。
     */
    let described = identity.describe();
    hifishifter_kernel::log_limiter::emit_on_change(
        log::Level::Info,
        "host.identity",
        described.as_str(),
        || format!("[{}] {described}", crate::log_tag()),
    );
    if identity.display != "unknown" {
        // Logs are split per host: switch at the moment the name is known (earlier lines are
        // written along, see `diagnostics::note_host_application`).
        crate::diagnostics::note_host_application(&identity.display);
    }
    identity
}

/// Resolve the host identity from process evidence only (entry for CLAP and a future AU: no
/// format-specific evidence to append). The shell's `lib.rs::resolve_host_identity` forwards
/// here, so the orchestration exists once.
pub fn resolve_and_record_host_identity() -> HostIdentity {
    resolve_and_record(&process_evidence())
}

/// Alias table: **substring** match (lower-case, extension removed); a new host is one line.
/// Substring, not equality, so variants like `vegas180.exe` / `VEGAS Pro 21` hit one entry.
const HOST_ALIASES: &[(&str, &str)] = &[
    ("reaper", "REAPER"),
    // VEGAS Creative Software family: product names come only from each executable's name;
    // the shared shell and scanner are **not** in this table, see `FAMILY_MARKERS`.
    ("vegas", "VEGAS Pro"),
    ("acidpro", "ACID Pro"),
    ("acid", "ACID Pro"),
    ("sound forge", "Sound Forge"),
    ("sound_forge", "Sound Forge"),
    ("soundforge", "Sound Forge"),
    ("movie studio", "Movie Studio"),
    ("movie_studio", "Movie Studio"),
    ("moviestudio", "Movie Studio"),
    ("fruity-wrapper", "FL Studio"),
    ("fl64", "FL Studio"),
    ("cubase", "Cubase"),
    ("nuendo", "Nuendo"),
    ("studio one", "Studio One"),
    ("studioone", "Studio One"),
    ("bitwig", "Bitwig Studio"),
    ("ableton", "Ableton Live"),
    ("live", "Ableton Live"),
    ("resolve", "DaVinci Resolve"),
    ("audition", "Adobe Audition"),
    ("wavelab", "WaveLab"),
    ("samplitude", "Samplitude"),
    ("sequoia", "Sequoia"),
    ("pyramix", "Pyramix"),
    ("renoise", "Renoise"),
    ("reason", "Reason"),
    ("maschine", "Maschine"),
    ("ardour", "Ardour"),
    ("mixbus", "Mixbus"),
    ("tracktion", "Tracktion"),
    ("cakewalk", "Cakewalk"),
    ("harrison", "Harrison Mixbus"),
    ("sadie", "SADiE"),
];

/// Wrapper processes: an isolation layer the host adds on purpose; the display name must come
/// from an ancestor. Only real isolation layers belong here: `sfvstwrap` (VEGAS family VST
/// host shell) and `fruity-wrapper` (FL Studio).
const WRAPPER_MARKERS: &[&str] = &["sfvstwrap", "fruity-wrapper"];

/// Family-level markers: **one name shared by several products of a family**, so they prove
/// only the family, not the product. Kept apart from the alias table, whose values are product
/// names (see design notes).
const FAMILY_MARKERS: &[(&str, &str)] = &[
    ("sfvstwrap", "VEGAS Creative Software"),
    ("audio_plugin_scan_server", "VEGAS Creative Software"),
];

fn normalize(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let lower = base.to_ascii_lowercase();
    lower
        .strip_suffix(".exe")
        .map(|stripped| stripped.to_string())
        .unwrap_or(lower)
}

fn lookup(name: &str) -> Option<&'static str> {
    let key = normalize(name);
    if key.is_empty() || key == "unknown" {
        return None;
    }
    HOST_ALIASES
        .iter()
        .find(|(needle, _)| key.contains(needle))
        .map(|(_, display)| *display)
}

fn is_wrapper(name: &str) -> bool {
    let key = normalize(name);
    WRAPPER_MARKERS.iter().any(|marker| key.contains(marker))
}

/// Family-level hit: returns the family display name (**no product**, see [`FAMILY_MARKERS`]).
fn family_of(name: &str) -> Option<&'static str> {
    let key = normalize(name);
    if key.is_empty() || key == "unknown" {
        return None;
    }
    FAMILY_MARKERS
        .iter()
        .find(|(needle, _)| key.contains(needle))
        .map(|(_, family)| *family)
}

/// Decide the host from the evidence chain (order: see the design notes). When a wrapper hits,
/// **keep looking for an ancestor**: the wrapper only says whose shell it is, the user wants
/// the DAW's name.
pub fn resolve_identity(evidence: &[Evidence]) -> HostIdentity {
    let identity = HostIdentity {
        evidence: evidence.to_vec(),
        ..HostIdentity::unknown()
    };

    // 1. Environment override first, and not run through the alias table (the user's name is
    // the answer).
    if let Some(item) = evidence
        .iter()
        .find(|item| item.source == EvidenceSource::EnvOverride)
    {
        let name = item.name.trim();
        if !name.is_empty() {
            return HostIdentity {
                display: name.to_string(),
                source: Some(EvidenceSource::EnvOverride),
                matched: Some(name.to_string()),
                via: None,
                ..identity
            };
        }
    }

    // 2. The ARA name is the most trusted: it comes from the host's own document controller,
    // not through a wrapper.
    if let Some(item) = evidence
        .iter()
        .find(|item| item.source == EvidenceSource::AraName)
    {
        if let Some(display) = lookup(&item.name) {
            return HostIdentity {
                display: display.to_string(),
                source: Some(EvidenceSource::AraName),
                matched: Some(item.name.clone()),
                via: None,
                ..identity
            };
        }
    }

    // 3/4. Process image and ancestor chain: first look for the first **non-wrapper** hit.
    for item in evidence.iter().filter(|item| {
        item.source == EvidenceSource::ProcessImage || item.source == EvidenceSource::Ancestor
    }) {
        if is_wrapper(&item.name) {
            continue;
        }
        if let Some(display) = lookup(&item.name) {
            return HostIdentity {
                display: display.to_string(),
                source: Some(item.source),
                matched: Some(item.name.clone()),
                via: None,
                ..identity
            };
        }
    }

    // 4a. Only family-level evidence (shared shell / scanner): report the family and say via
    //     whom. The product is not known here and is **not guessed**, see `FAMILY_MARKERS`.
    let family_hit = evidence
        .iter()
        .filter(|item| {
            item.source == EvidenceSource::ProcessImage
                || item.source == EvidenceSource::Ancestor
                || item.source == EvidenceSource::Vst3Name
        })
        .find_map(|item| family_of(&item.name).map(|family| (item, family)));
    if let Some((item, family)) = family_hit {
        let via = evidence
            .iter()
            .filter(|other| {
                other.source == EvidenceSource::ProcessImage
                    || other.source == EvidenceSource::Ancestor
            })
            .find(|other| is_wrapper(&other.name))
            .map(|other| normalize(&other.name));
        return HostIdentity {
            display: match &via {
                Some(wrapper) => format!("{family} (via {wrapper})"),
                None => family.to_string(),
            },
            source: Some(item.source),
            matched: Some(item.name.clone()),
            via,
            ..identity
        };
    }

    // 4b. Only a **product-named wrapper** hit is left (`fruity-wrapper`): report it, noting
    //     via whom.
    if let Some(wrapper) = evidence
        .iter()
        .find(|item| {
            item.source == EvidenceSource::ProcessImage || item.source == EvidenceSource::Ancestor
        })
        .filter(|item| is_wrapper(&item.name))
    {
        if let Some(display) = lookup(&wrapper.name) {
            return HostIdentity {
                display: format!("{display} (via {})", normalize(&wrapper.name)),
                source: Some(wrapper.source),
                matched: Some(wrapper.name.clone()),
                via: Some(normalize(&wrapper.name)),
                ..identity
            };
        }
    }

    // 5. VST3's self-declaration comes last: it may just be a wrapper name.
    if let Some(item) = evidence
        .iter()
        .find(|item| item.source == EvidenceSource::Vst3Name)
    {
        if let Some(display) = lookup(&item.name) {
            return HostIdentity {
                display: display.to_string(),
                source: Some(EvidenceSource::Vst3Name),
                matched: Some(item.name.clone()),
                via: None,
                ..identity
            };
        }
    }

    identity
}

/// Collect this process's evidence (everything except the ARA / VST3 names). Done once and
/// cached: the process tree does not change during a session and enumeration walks a Toolhelp
/// snapshot.
pub fn process_evidence() -> Vec<Evidence> {
    let mut evidence = Vec::new();
    if let Ok(name) = std::env::var("HIFISHIFTER_HOST_NAME") {
        evidence.push(Evidence {
            source: EvidenceSource::EnvOverride,
            name,
        });
    }
    #[cfg(windows)]
    {
        if let Some(image) = win::current_image_name() {
            evidence.push(Evidence {
                source: EvidenceSource::ProcessImage,
                name: image,
            });
        }
        for ancestor in win::ancestor_names(4) {
            evidence.push(Evidence {
                source: EvidenceSource::Ancestor,
                name: ancestor,
            });
        }
    }
    evidence
}

// ── DPI promotion of the VEGAS family wrapper layer (DllMain stage) ───────────
//
// The wrapper window hosting the editor is created on a DPI-unaware thread, which makes the
// plugin panel blurry or overflowing under an aware host. Escape hatch:
// `HIFISHIFTER_NO_DPI_PROMOTE=1`. Facts and rationale: design notes.

/// Promotion outcome (read by `wrapper_thread_dpi_promote_outcome`; logged at the attach point).
#[cfg(windows)]
static WRAPPER_PROMOTE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

#[cfg(windows)]
const PROMOTE_NOT_ATTEMPTED: u8 = 0;
#[cfg(windows)]
const PROMOTE_APPLIED: u8 = 1;
#[cfg(windows)]
const PROMOTE_THREAD_ALREADY_AWARE: u8 = 2;
#[cfg(windows)]
const PROMOTE_NOT_VEGAS_FAMILY: u8 = 3;
#[cfg(windows)]
const PROMOTE_ESCAPE_HATCH: u8 = 4;
#[cfg(windows)]
const PROMOTE_FAILED: u8 = 5;

/// Called at the `DllMain` stage: promote a DPI-unaware loading thread to PMv2 (VEGAS family
/// images only).
///
/// Loader-lock safe: only unsynchronised kernel32 queries / context set (no COM, thread
/// synchronisation or other DLLs). The result lands in an atomic and logging is deferred to the
/// attach point (`log_host_dpi_facts`): file I/O inside `DllMain` is a loader-lock accident.
#[cfg(windows)]
pub fn promote_wrapper_thread_dpi() {
    use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
    use windows::Win32::UI::HiDpi::{
        GetThreadDpiAwarenessContext, SetThreadDpiAwarenessContext,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, DPI_AWARENESS_CONTEXT_UNAWARE,
    };

    // Try once per process: repeated LoadLibrary (scan + instantiate) does not act again.
    let previous = WRAPPER_PROMOTE.swap(PROMOTE_NOT_ATTEMPTED, std::sync::atomic::Ordering::AcqRel);
    if previous != PROMOTE_NOT_ATTEMPTED {
        WRAPPER_PROMOTE.store(previous, std::sync::atomic::Ordering::Release);
        return;
    }
    if std::env::var_os("HIFISHIFTER_NO_DPI_PROMOTE").is_some_and(|value| value == "1") {
        WRAPPER_PROMOTE.store(PROMOTE_ESCAPE_HATCH, std::sync::atomic::Ordering::Release);
        return;
    }
    // The image name (GetModuleFileNameW(NULL)) is far lighter than a Toolhelp snapshot; this
    // runs under the loader lock.
    let mut buffer = [0_u16; 512];
    let length = unsafe { GetModuleFileNameW(None, &mut buffer) } as usize;
    let image = String::from_utf16_lossy(&buffer[..length.min(buffer.len())]).to_ascii_lowercase();
    let in_vegas_family = ["acidpro", "vegas", "soundforge", "sound forge", "sfvst"]
        .iter()
        .any(|marker| image.contains(marker));
    if !in_vegas_family {
        WRAPPER_PROMOTE.store(
            PROMOTE_NOT_VEGAS_FAMILY,
            std::sync::atomic::Ordering::Release,
        );
        return;
    }
    // SAFETY: read-only query, pseudo-handle comparison.
    let thread_context = unsafe { GetThreadDpiAwarenessContext() };
    let thread_unaware = unsafe {
        windows::Win32::UI::HiDpi::AreDpiAwarenessContextsEqual(
            thread_context,
            DPI_AWARENESS_CONTEXT_UNAWARE,
        )
    }
    .as_bool();
    if !thread_unaware {
        // Leave aware threads alone (VEGAS's system-aware wrapper layer / PMv2 hosts like REAPER).
        WRAPPER_PROMOTE.store(
            PROMOTE_THREAD_ALREADY_AWARE,
            std::sync::atomic::Ordering::Release,
        );
        return;
    }
    // SAFETY: the argument is a constant pseudo-handle; failure returns a null pseudo-handle.
    // Deliberately **not restored**: the point is that windows created later on this thread land
    // in the aware context.
    let switched =
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let outcome = if switched.0.is_null() {
        PROMOTE_FAILED
    } else {
        PROMOTE_APPLIED
    };
    WRAPPER_PROMOTE.store(outcome, std::sync::atomic::Ordering::Release);
}

/// Log reading of the promotion outcome (the `editor DPI facts` line at the attach point).
pub fn wrapper_thread_dpi_promote_outcome() -> &'static str {
    #[cfg(windows)]
    {
        match WRAPPER_PROMOTE.load(std::sync::atomic::Ordering::Acquire) {
            PROMOTE_APPLIED => "applied",
            PROMOTE_THREAD_ALREADY_AWARE => "thread-already-aware",
            PROMOTE_NOT_VEGAS_FAMILY => "not-vegas-family",
            PROMOTE_ESCAPE_HATCH => "escape-hatch",
            PROMOTE_FAILED => "failed",
            _ => "not-attempted",
        }
    }
    #[cfg(not(windows))]
    {
        "not-applicable"
    }
}

#[cfg(windows)]
mod win {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::GetCurrentProcessId;

    /// pid -> (parent pid, image name).
    fn process_table() -> Vec<(u32, u32, String)> {
        let mut table = Vec::new();
        // SAFETY: the snapshot handle is closed at the end of the function; PROCESSENTRY32W gets
        // `dwSize` before it is passed to the API.
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return table;
            };
            let mut entry = PROCESSENTRY32W::default();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snapshot, &mut entry).is_ok() {
                loop {
                    let name = String::from_utf16_lossy(
                        &entry.szExeFile[..entry
                            .szExeFile
                            .iter()
                            .position(|unit| *unit == 0)
                            .unwrap_or(entry.szExeFile.len())],
                    );
                    table.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
                    if Process32NextW(snapshot, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = windows::Win32::Foundation::CloseHandle(snapshot);
        }
        table
    }

    /// This process's image name.
    pub(super) fn current_image_name() -> Option<String> {
        let table = process_table();
        let pid = unsafe { GetCurrentProcessId() };
        table
            .into_iter()
            .find(|(process, _, _)| *process == pid)
            .map(|(_, _, name)| name)
    }

    /// Ancestor process names (near to far, at most `max_depth` levels, empty names and System
    /// Idle removed).
    pub(super) fn ancestor_names(max_depth: usize) -> Vec<String> {
        let table = process_table();
        let mut names = Vec::new();
        let mut pid = unsafe { GetCurrentProcessId() };
        for _ in 0..max_depth {
            let Some(parent) = table
                .iter()
                .find(|(process, _, _)| *process == pid)
                .map(|(_, parent, _)| *parent)
            else {
                break;
            };
            if parent == 0 || parent == pid {
                break;
            }
            match table.iter().find(|(process, _, _)| *process == parent) {
                Some((_, _, name)) if !name.is_empty() => names.push(name.clone()),
                _ => break,
            }
            pid = parent;
        }
        names
    }
}

#[cfg(test)]
mod tests;
