//! Platform convergence layer: form, capabilities and facades; the only place for `cfg(target_os)`.
//!
//! Design notes: docs/backend/src-tauri/platform/mod.md

use serde::Serialize;

pub mod audio_session;
pub mod dialog;
pub mod logging;
pub mod mime;
pub mod native;
pub mod paths;
pub mod resources;
pub mod share;
pub mod trash;
pub mod window;

// ── Form and target system ──────────────────────────────────────────────────

/// Application form (orthogonal to the frontend `hostMode()`: window size and input, not host).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Form {
    Desktop,
    Mobile,
}

/// Target operating system, from compile-time constants (not the run-time `consts::OS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OsId {
    Windows,
    Macos,
    Linux,
    Android,
    Ios,
}

/// Current form: the only form predicate in the repository.
pub fn form() -> Form {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        Form::Mobile
    } else {
        Form::Desktop
    }
}

/// Whether the form is mobile; equivalent to `form() == Form::Mobile`.
pub fn is_mobile() -> bool {
    matches!(form(), Form::Mobile)
}

/// Current target system.
pub fn os() -> OsId {
    if cfg!(target_os = "windows") {
        OsId::Windows
    } else if cfg!(target_os = "macos") {
        OsId::Macos
    } else if cfg!(target_os = "android") {
        OsId::Android
    } else if cfg!(target_os = "ios") {
        OsId::Ios
    } else {
        OsId::Linux
    }
}

// ── Capability table ────────────────────────────────────────────────────────

/// Verdict of one capability; carries a `reason` because a disabled control owes the user one.
#[derive(Debug, Clone, Serialize)]
pub struct CapabilityDecision {
    pub allowed: bool,
    /// Reason key when unavailable (frontend `i18n` `MessageKey`); `None` when available.
    pub reason: Option<&'static str>,
}

impl CapabilityDecision {
    const fn yes() -> Self {
        Self {
            allowed: true,
            reason: None,
        }
    }

    const fn no(reason: &'static str) -> Self {
        Self {
            allowed: false,
            reason: Some(reason),
        }
    }
}

/// Input channel profile.
#[derive(Debug, Clone, Serialize)]
pub struct InputSurface {
    /// Primary pointer channel: `"pointer"` (mouse/pen) or `"touch"`.
    pub primary: &'static str,
    pub hover: bool,
    pub wheel: bool,
    pub secondary_button: bool,
    pub modifier_keys: bool,
    pub pressure: bool,
    /// Whether the device can report several touches at once (hardware fact, true on both).
    pub multi_touch: bool,
    /// Whether the canvas implements two-finger pinch zoom + pan (a product decision: true
    /// on mobile, false on desktop; the frontend gesture layer reads only this bit).
    pub two_finger_gesture: bool,
    /// Whether a long press equals right click (object menu); true on mobile.
    pub long_press_menu: bool,
}

/// Viewport profile.
#[derive(Debug, Clone, Serialize)]
pub struct ViewportSurface {
    /// Whether a system safe area must be yielded to (notch / gesture bar / status bar).
    pub safe_area: bool,
    /// Real safe-area insets (CSS px), taken from `WindowInsets` (see [`native`]) because
    /// Android `env()` ignores the system bars. Always zero on desktop and iOS.
    pub insets: native::Insets,
    /// Whether the user can freely resize the window.
    pub resizable: bool,
    /// Whether a second window can be opened.
    pub multi_window: bool,
}

/// Storage profile.
#[derive(Debug, Clone, Serialize)]
pub struct StorageSurface {
    /// Whether any absolute path can be read/written (false in the mobile sandbox).
    pub path_access: bool,
    /// Whether inside the app sandbox (written files can only be read back by this app).
    pub sandboxed: bool,
    /// Whether an import always makes a copy (mobile cannot reference the original location).
    pub import_copies: bool,
    /// Whether output can be located in the system file manager.
    pub reveal_in_folder: bool,
    /// Whether output can be handed to the system share sheet.
    pub share_sheet: bool,
}

/// Audio profile.
#[derive(Debug, Clone, Serialize)]
pub struct AudioSurface {
    pub output: bool,
    pub microphone: bool,
    /// Whether sound can continue in the background (mobile needs extra declarations).
    pub background: bool,
    /// Whether the system reports interruptions (incoming call / other apps) to us.
    pub focus_events: bool,
}

/// The complete surface profile handed to the frontend in one piece (needed at mount time).
#[derive(Debug, Clone, Serialize)]
pub struct SurfaceProfile {
    pub form: Form,
    pub os: OsId,
    pub input: InputSurface,
    pub viewport: ViewportSurface,
    pub storage: StorageSurface,
    pub audio: AudioSurface,
    /// Capability table: id to verdict. Ids match the frontend `SurfaceCapabilityId` exactly.
    pub capabilities: std::collections::BTreeMap<&'static str, CapabilityDecision>,
}

// Capability ids; they match the frontend `SurfaceCapabilityId` one to one (renaming needs both
// sides; `surfaceProfileContract.test.ts` checks it).
const CAP_INPUT_HOVER: &str = "input.hover";
const CAP_INPUT_WHEEL: &str = "input.wheel";
const CAP_INPUT_SECONDARY: &str = "input.secondaryButton";
const CAP_INPUT_MODIFIERS: &str = "input.modifierKeys";
const CAP_INPUT_PRESSURE: &str = "input.pressure";
const CAP_INPUT_MULTI_TOUCH: &str = "input.multiTouch";
const CAP_WINDOW_MULTI: &str = "window.multi";
const CAP_WINDOW_RESIZABLE: &str = "window.resizable";
const CAP_FS_PATH_ACCESS: &str = "fs.pathAccess";
const CAP_EXPORT_SHARE: &str = "export.share";
const CAP_EXPORT_REVEAL: &str = "export.revealInFolder";
const CAP_AUDIO_BACKGROUND: &str = "audio.background";
const CAP_AUDIO_FOCUS: &str = "audio.focusEvents";
const CAP_DIALOG_NATIVE_PICKER: &str = "dialog.nativeFilePicker";

// Reason keys; same-named entries (`surface_reason_*`) exist in the frontend `messages.ts`.
const REASON_TOUCH_INPUT: &str = "surface_reason_touch_input";
const REASON_NO_PATH_ACCESS: &str = "surface_reason_no_path_access";
const REASON_NOT_ON_THIS_SURFACE: &str = "surface_reason_not_on_this_surface";

/// The complete profile of the current form.
pub fn profile(app: &tauri::AppHandle) -> SurfaceProfile {
    // Only the native layer knows the real system bar heights; desktop and iOS get zeros.
    let insets = if is_mobile() {
        native::insets(app)
    } else {
        native::Insets::default()
    };
    profile_with_insets(insets)
}

/// Profile without touching the native bridge (insets are zero); the fallback when the
/// blocking-pool task fails, since the native bridge must not be called on the main thread.
pub fn profile_fallback() -> SurfaceProfile {
    profile_with_insets(native::Insets::default())
}

fn profile_with_insets(insets: native::Insets) -> SurfaceProfile {
    let mobile = is_mobile();
    let mut capabilities = std::collections::BTreeMap::new();

    // ── input ───────────────────────────────────────────────────────────
    // Mobile hard facts: no hover, no wheel, no right click, and no modifier keys to rely on.
    capabilities.insert(
        CAP_INPUT_HOVER,
        if mobile {
            CapabilityDecision::no(REASON_TOUCH_INPUT)
        } else {
            CapabilityDecision::yes()
        },
    );
    capabilities.insert(
        CAP_INPUT_WHEEL,
        if mobile {
            CapabilityDecision::no(REASON_TOUCH_INPUT)
        } else {
            CapabilityDecision::yes()
        },
    );
    capabilities.insert(
        CAP_INPUT_SECONDARY,
        if mobile {
            CapabilityDecision::no(REASON_TOUCH_INPUT)
        } else {
            CapabilityDecision::yes()
        },
    );
    capabilities.insert(
        CAP_INPUT_MODIFIERS,
        if mobile {
            CapabilityDecision::no(REASON_TOUCH_INPUT)
        } else {
            CapabilityDecision::yes()
        },
    );
    // Pressure: desktop tablets have it, mobile screens do not.
    capabilities.insert(CAP_INPUT_PRESSURE, CapabilityDecision::yes());
    // Multi-touch: mobile has it, and it is the only zoom channel there.
    capabilities.insert(CAP_INPUT_MULTI_TOUCH, CapabilityDecision::yes());

    // ── window ──────────────────────────────────────────────────────────
    capabilities.insert(
        CAP_WINDOW_MULTI,
        if mobile {
            CapabilityDecision::no(REASON_NOT_ON_THIS_SURFACE)
        } else {
            CapabilityDecision::yes()
        },
    );
    capabilities.insert(
        CAP_WINDOW_RESIZABLE,
        if mobile {
            CapabilityDecision::no(REASON_NOT_ON_THIS_SURFACE)
        } else {
            CapabilityDecision::yes()
        },
    );

    // ── storage ─────────────────────────────────────────────────────────
    // The mobile sandbox rules out arbitrary absolute paths; when false the frontend file
    // browser becomes a workspace browser (design document 5.10).
    capabilities.insert(
        CAP_FS_PATH_ACCESS,
        if mobile {
            CapabilityDecision::no(REASON_NO_PATH_ACCESS)
        } else {
            CapabilityDecision::yes()
        },
    );

    // ── export delivery ─────────────────────────────────────────────────
    // `share` is allowed on both forms with different implementations (locate in the file
    // manager versus write to the documents directory and announce); one bit, two implementations.
    capabilities.insert(CAP_EXPORT_SHARE, CapabilityDecision::yes());
    capabilities.insert(
        CAP_EXPORT_REVEAL,
        if mobile {
            CapabilityDecision::no(REASON_NOT_ON_THIS_SURFACE)
        } else {
            CapabilityDecision::yes()
        },
    );

    // ── audio ───────────────────────────────────────────────────────────
    capabilities.insert(
        CAP_AUDIO_BACKGROUND,
        CapabilityDecision::no(REASON_NOT_ON_THIS_SURFACE),
    );
    // False on both forms: desktop has no audio focus concept, and mobile's is not wired yet
    // (see `audio_session.rs`); the table reflects the present, not wishes.
    capabilities.insert(
        CAP_AUDIO_FOCUS,
        CapabilityDecision::no(REASON_NOT_ON_THIS_SURFACE),
    );

    // ── native file picker ──────────────────────────────────────────────
    // True on both forms: it asks "does this form have a system picker", not "is it rfd"
    // (mobile uses SAF through [`native`]; see `dialog.rs`).
    capabilities.insert(CAP_DIALOG_NATIVE_PICKER, CapabilityDecision::yes());

    SurfaceProfile {
        form: form(),
        os: os(),
        input: InputSurface {
            primary: if mobile { "touch" } else { "pointer" },
            hover: !mobile,
            wheel: !mobile,
            secondary_button: !mobile,
            modifier_keys: !mobile,
            // Pressure: not a required capability anywhere; stay true so the frontend keeps
            // its device self-report check (`penInput.ts`).
            pressure: true,
            multi_touch: true,
            // The touch input layer (pan / pinch / long-press menu) mounts only on mobile.
            two_finger_gesture: mobile,
            long_press_menu: mobile,
        },
        viewport: ViewportSurface {
            safe_area: mobile,
            insets,
            resizable: !mobile,
            multi_window: !mobile,
        },
        storage: StorageSurface {
            path_access: !mobile,
            sandboxed: mobile,
            import_copies: mobile,
            reveal_in_folder: !mobile,
            share_sheet: true,
        },
        audio: AudioSurface {
            output: true,
            microphone: true,
            background: false,
            focus_events: false,
        },
        capabilities,
    }
}

/// One-time platform preparation at app startup. Called from `setup` because it needs the
/// `AppHandle`; logging init is the separate [`logging::init`] before the `Builder`.
pub fn init(app: &tauri::AppHandle) {
    audio_session::configure(app);
    window::prepare_main_window(app);
    log::info!(
        "surface: form={:?} os={:?} mobile={}",
        form(),
        os(),
        is_mobile()
    );
}
