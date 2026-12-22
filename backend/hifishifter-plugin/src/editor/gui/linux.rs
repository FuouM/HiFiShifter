//! Linux primitives: `GtkPlug` (XEmbed) + `WebKitWebView`.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/gui/linux.md

use super::client::{self, EditorClient};
use super::port::{EditorHost, EditorPort, GuiFidelity, NativeWindow};
use super::protocol;
use hifishifter_plugin_core::sync::MutexExt;
// Querying `IRunLoop` from `IPlugFrame` is the one place the shared view stack consumes the
// VST3 ABI; vocabulary comes from the shared layer's `vst3_abi`.
use crate::vst3_abi::{platform_iid, UnknownVtbl};
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use javascriptcore::ValueExt;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use webkit2gtk::{
    NavigationPolicyDecisionExt, PolicyDecisionExt, SecurityManagerExt, SettingsExt, URIRequestExt,
    URISchemeRequestExt, UserContentManagerExt, WebContextExt, WebViewExt,
};

/// Reply pump beat, same rate as Windows `WM_TIMER` / macOS `NSTimer`. Do not raise it to
/// save power: reply latency shows directly in knob feel.
const TICK: Duration = Duration::from_millis(20);

/// Limit for `attached()` waiting on the GTK thread to build the view; on timeout fail (empty
/// panel + one log line) rather than hang the host UI thread.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(2);

/// Limit for `ExitDll` waiting for the GTK thread to confirm exit.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Hand-declared `gdkx.h` / `Xlib` functions (gdk 0.18 has no `x11` module; these are stable
/// across gtk-rs versions).
mod x11 {
    use std::ffi::c_void;

    pub type XWindow = libc::c_ulong;

    // The link attribute is required: the test executable (unlike the cdylib) may not keep
    // undefined symbols.
    #[link(name = "X11")]
    extern "C" {
        /// `Display *gdk_x11_get_default_xdisplay (void)`
        pub fn gdk_x11_get_default_xdisplay() -> *mut c_void;
        /// `Window gdk_x11_window_get_xid (GdkWindow*)`
        pub fn gdk_x11_window_get_xid(window: *mut c_void) -> XWindow;
        /// `void gdk_window_set_override_redirect (GdkWindow*, gboolean)`
        pub fn gdk_window_set_override_redirect(window: *mut c_void, override_redirect: i32);
        /// `int XReparentWindow (Display*, Window, Window, int, int)`
        pub fn XReparentWindow(
            display: *mut c_void,
            window: XWindow,
            parent: XWindow,
            x: i32,
            y: i32,
        ) -> i32;
        /// `int XMoveResizeWindow (Display*, Window, int, int, unsigned, unsigned)`
        pub fn XMoveResizeWindow(
            display: *mut c_void,
            window: XWindow,
            x: i32,
            y: i32,
            width: u32,
            height: u32,
        ) -> i32;
        /// `int XSync (Display*, Bool)`
        pub fn XSync(display: *mut c_void, discard: i32) -> i32;
        /// `Status XGetGeometry (Display*, Drawable, Window*, int*, int*,
        ///                     unsigned int*, unsigned int*, unsigned int*, unsigned int*)`
        ///
        /// Avoids a hand-copied `XWindowAttributes` layout; other return parameters may be NULL.
        pub fn XGetGeometry(
            display: *mut c_void,
            drawable: XWindow,
            root_return: *mut XWindow,
            x_return: *mut i32,
            y_return: *mut i32,
            width_return: *mut u32,
            height_return: *mut u32,
            border_width_return: *mut u32,
            depth_return: *mut u32,
        ) -> i32;
    }
}

/// Hand-declared `cairo_surface_write_to_png`: `write_to_png` lives on `ImageSurface` while
/// WebKit's snapshot callback gives a generic `Surface`.
mod cairo_ffi {
    extern "C" {
        pub fn cairo_surface_write_to_png(
            surface: *mut std::ffi::c_void,
            filename: *const std::ffi::c_char,
        ) -> i32;
    }
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Log the "host callbacks no longer do host-side work" note only once.
static ONCE_HOST_TICK: std::sync::Once = std::sync::Once::new();

/// Reply pump beats run so far (see `tick`).
static TICKS: AtomicU64 = AtomicU64::new(0);
/// Live view count (readable across threads; `VIEWS` is thread_local).
static LIVE_VIEWS: AtomicUsize = AtomicUsize::new(0);

// View state lives on its owning thread (thread_local: `GtkPlug` / `WebKitWebView` are `!Send`).
thread_local! {
    static VIEWS: RefCell<HashMap<usize, View>> = RefCell::new(HashMap::new());
}

struct View {
    client: Rc<RefCell<EditorClient>>,
    port: Rc<LinuxPort>,
    /// Our own X window id when embedded (`0` = floating); resize sends X requests to it.
    embedded_xid: u64,
    /// Whether the pump runs on the host UI thread (case A: `client::tick`; case B may only
    /// `client::pump`, as host APIs are host-thread only).
    on_host_thread: bool,
    /// `GtkPlug` (XEmbed) or `GtkWindow` (floating).
    container: gtk::Widget,
    webview: webkit2gtk::WebView,
}

/// Outbound port of WebKitGTK.
struct LinuxPort {
    /// The `WebView` exists only after `attach_view`; before that delivery reports failure.
    webview: RefCell<Option<webkit2gtk::WebView>>,
    closed: Cell<bool>,
}

impl EditorPort for LinuxPort {
    /// Always `true`: no synchronous result; failures arrive as the `web-process-terminated` /
    /// `load-failed` signals (see `attach_view`).
    fn post_message(&self, text: &str) -> bool {
        if self.closed.get() {
            return false;
        }
        let webview = self.webview.borrow().clone();
        let Some(webview) = webview else {
            return false;
        };
        let expression = protocol::js_expression(text);
        webview.evaluate_javascript(
            &expression,
            None,
            None,
            None::<&gio::Cancellable>,
            |result| {
                if let Err(error) = result {
                    crate::gui_log_line(&format!("page delivery failed: {error}"));
                }
            },
        );
        true
    }

    fn show_error(&self, text: &str) {
        crate::gui_log_line(&format!("Native editor error: {text}"));
        // WebKit has no "draw an error widget" API; write the error into `document.title` and the
        // body so the user sees a line instead of a blank screen.
        let webview = self.webview.borrow().clone();
        if let Some(webview) = webview {
            let text = text.replace('\\', " ").replace('\'', " ");
            let script = format!(
                "document.title = 'HiFiShifter editor: {text}'; if (document.body) {{ document.body.textContent = 'HiFiShifter editor: {text}'; }}"
            );
            webview.evaluate_javascript(&script, None, None, None::<&gio::Cancellable>, |_| {});
        }
    }

    fn close(&self) {
        self.closed.set(true);
        *self.webview.borrow_mut() = None;
    }
}

/// Handle held by the host; only cross-thread items (token / thread identity / channel / route).
pub(super) struct LinuxHost {
    token: usize,
    owner: std::thread::ThreadId,
    /// Case B only: commands go to the private GTK thread; case A runs inline.
    control: Option<Sender<Control>>,
    fidelity: GuiFidelity,
    link: Arc<crate::editor::routing::EditorLink>,
}

impl EditorHost for LinuxHost {
    fn fidelity(&self) -> GuiFidelity {
        self.fidelity
    }

    fn resize(&self, width: i32, height: i32) -> Result<(), String> {
        self.submit(Control::Resize {
            token: self.token,
            width,
            height,
        })
    }

    fn focus(&self) -> Result<(), String> {
        self.submit(Control::Focus { token: self.token })
    }

    /// Edit keys are not forwarded on Linux: keyboard events go straight to `WebKitWebView` and
    /// the host never offers Ctrl+C via `IPlugView::keyDown`.
    #[allow(dead_code)]
    fn forward_edit_key(&self, _key: char, _mods: i16, _down: bool) -> bool {
        false
    }

    fn host_tick(&self) {
        // Deliberately nothing: this runs in the host's callback stack (`onSize` / `onFocus` /
        // `setFrame`); host calls from here can deadlock against our GTK thread. The reply pump
        // does the work.
        ONCE_HOST_TICK.call_once(|| {
            crate::gui_log_line("host callbacks no longer run host-side work; the pump owns it");
        });
    }

    fn close(&self) {
        let _ = self.submit(Control::Close { token: self.token });
    }
}

impl LinuxHost {
    /// Commands run in place (already on the thread) or go to the thread that owns the view.
    fn submit(&self, command: Control) -> Result<(), String> {
        if std::thread::current().id() == self.owner {
            run_inline(command);
            return Ok(());
        }
        match &self.control {
            Some(control) => control
                .send(command)
                .map_err(|_| "the GTK thread is gone".to_string()),
            // In case A, "not the view thread" means the host calls `IPlugView` from another
            // thread, violating the VST3 contract; reject rather than touch GTK there.
            None => Err("GTK view touched off its own thread".into()),
        }
    }
}

/// Cross-thread commands.
enum Control {
    Resize {
        token: usize,
        width: i32,
        height: i32,
    },
    Focus {
        token: usize,
    },
    Close {
        token: usize,
    },
    /// Case B only: build the view and report `(token, achieved fidelity)`.
    Attach {
        request: AttachRequest,
        reply: SyncSender<Result<(usize, GuiFidelity), String>>,
    },
    /// `ExitDll`: stop the GTK main loop.
    Shutdown {
        reply: SyncSender<()>,
    },
}

struct AttachRequest {
    parent: NativeWindow,
    width: i32,
    height: i32,
    embedded: bool,
    link: Arc<crate::editor::routing::EditorLink>,
}

/// Process-wide private GUI thread (case B).
struct GuiThread {
    control: Sender<Control>,
    owner: std::thread::ThreadId,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

static GUI_THREAD: OnceLock<Option<GuiThread>> = OnceLock::new();

/// Host-side proxy of the render process (`hfs-gui`): no GTK in the host process, JSON lines
/// over a pipe.
mod remote {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{channel, Receiver, Sender};

    /// Remote driver threads still alive; the unload path logs it (see `super::shutdown`).
    pub(super) static REMOTE_DRIVERS: AtomicUsize = AtomicUsize::new(0);

    /// Liveness lease of the driver thread: decremented on Drop (normal exit, `?` or panic).
    struct DriverLease;

    impl Drop for DriverLease {
        fn drop(&mut self) {
            REMOTE_DRIVERS.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Host thread -> driver thread.
    pub(super) enum Command {
        Resize(i32, i32),
        Focus,
        Close,
    }

    /// Outbound port of the render process: hands one serialized JSON to the page.
    struct RemotePort {
        out: Sender<String>,
    }

    impl EditorPort for RemotePort {
        fn post_message(&self, text: &str) -> bool {
            let expression = protocol::js_expression(text);
            self.out
                .send(serde_json::json!({"type":"eval","js":expression}).to_string())
                .is_ok()
        }

        fn show_error(&self, text: &str) {
            crate::gui_log_line(&format!("Native editor error: {text}"));
            let text = text.replace('\\', " ").replace('\'', " ");
            let script = format!(
                "document.title = 'HiFiShifter editor: {text}'; if (document.body) {{ document.body.textContent = 'HiFiShifter editor: {text}'; }}"
            );
            let _ = self
                .out
                .send(serde_json::json!({"type":"eval","js":script}).to_string());
        }

        fn close(&self) {
            let _ = self
                .out
                .send(serde_json::json!({"type":"close"}).to_string());
        }
    }

    /// Handle held by the host: only channel and identity, cross-thread.
    pub(super) struct RemoteHost {
        pub(super) control: Sender<Command>,
        pub(super) fidelity: GuiFidelity,
    }

    impl EditorHost for RemoteHost {
        fn fidelity(&self) -> GuiFidelity {
            self.fidelity
        }

        fn resize(&self, width: i32, height: i32) -> Result<(), String> {
            self.control
                .send(Command::Resize(width, height))
                .map_err(|_| "the editor process is gone".to_string())
        }

        fn focus(&self) -> Result<(), String> {
            self.control
                .send(Command::Focus)
                .map_err(|_| "the editor process is gone".to_string())
        }

        fn forward_edit_key(&self, _key: char, _mods: i16, _down: bool) -> bool {
            false
        }

        fn host_tick(&self) {}

        fn close(&self) {
            let _ = self.control.send(Command::Close);
        }
    }

    /// Finds `hfs-gui`: environment variable first, then next to `HiFiShifter.so`. Not
    /// `current_exe` (that is the host's path); our .so path comes from `/proc/self/maps`.
    pub(super) fn helper_path() -> Option<std::path::PathBuf> {
        if let Some(path) = std::env::var_os("HIFISHIFTER_GUI_HELPER") {
            return Some(path.into());
        }
        let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
        for line in maps.lines() {
            let Some(path) = line.split_whitespace().last() else {
                continue;
            };
            if !path.contains("HiFiShifter.vst3") || !path.ends_with(".so") {
                continue;
            }
            let dir = std::path::Path::new(path).parent()?;
            for name in ["hfs-gui", "hfs-gui.bin"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    pub(super) fn attach(request: AttachRequest) -> Result<Rc<dyn EditorHost>, String> {
        let assets = crate::editor::resources::frontend_directory()?;
        let helper = helper_path()
            .ok_or_else(|| "the editor process (hfs-gui) is not next to the plug-in".to_string())?;
        let (commands, incoming) = channel::<Command>();
        let link = request.link.clone();
        // Carry `embedded`: a Wayland surface id is not an X window, so pass no `--parent`.
        let (parent, width, height, embedded) = (
            request.parent,
            request.width,
            request.height,
            request.embedded,
        );

        // The driver thread is outside unload negotiation (the host does not know it): pin the
        // module first, then start the thread, so `ExitDll`'s FreeLibrary is a harmless decrement.
        crate::editor::pin_module();
        REMOTE_DRIVERS.fetch_add(1, Ordering::AcqRel);
        let spawned = std::thread::Builder::new()
            .name("hfs-editor".into())
            .spawn(move || {
                let _lease = DriverLease;
                driver(
                    link, helper, assets, parent, width, height, embedded, incoming,
                )
            })
            .map_err(|error| {
                REMOTE_DRIVERS.fetch_sub(1, Ordering::AcqRel);
                format!("could not start the editor thread: {error}")
            });
        if let Err(error) = spawned {
            return Err(error);
        }
        // The driver thread owns the remaining channels; return at once.

        crate::gui_log_line("editor runs out of process (hfs-gui)");
        Ok(Rc::new(RemoteHost {
            control: commands,
            fidelity: GuiFidelity::Embedded,
        }))
    }

    /// Panic guard + child reaper of the driver thread; wraps the whole body so a panic cannot
    /// skip `child.kill()` / `child.wait()` ([`ChildReaper`] reaps on every exit path).
    #[allow(clippy::too_many_arguments)]
    fn driver(
        link: Arc<crate::editor::routing::EditorLink>,
        helper: std::path::PathBuf,
        assets: std::path::PathBuf,
        parent: NativeWindow,
        width: i32,
        height: i32,
        embedded: bool,
        commands: Receiver<Command>,
    ) {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            driver_session(
                link, helper, assets, parent, width, height, embedded, commands,
            )
        }));
        if outcome.is_err() {
            crate::gui_log_line("the editor driver thread panicked; the helper process was reaped");
        }
    }

    /// RAII reaper of the child and bootstrap file: kill + wait on normal exit, `?` and panic,
    /// then remove the bootstrap file (unique per view, see `driver_session`).
    struct ChildReaper<'a> {
        child: std::process::Child,
        boot_path: &'a std::path::Path,
    }

    impl Drop for ChildReaper<'_> {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_file(self.boot_path);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn driver_session(
        link: Arc<crate::editor::routing::EditorLink>,
        helper: std::path::PathBuf,
        assets: std::path::PathBuf,
        parent: NativeWindow,
        width: i32,
        height: i32,
        embedded: bool,
        commands: Receiver<Command>,
    ) {
        let (events_tx, events) = channel::<serde_json::Value>();
        let (out_tx, out_rx) = channel::<String>();
        let client = EditorClient::open(link);
        let boot = {
            let state = client.borrow();
            client::bootstrap_json(&state.link, &state.view_id)
        };
        // Per-view unique name: a shared `hfs-boot-<pid>.json` would mix up viewIds.
        let view_token = client.borrow().view_id.clone();
        let boot_path =
            std::env::temp_dir().join(format!("hfs-boot-{}-{view_token}.json", std::process::id()));
        if let Err(error) = std::fs::write(&boot_path, boot.to_string()) {
            crate::gui_log_line(&format!("could not write the bootstrap file: {error}"));
            client
                .borrow_mut()
                .mark_dead("the editor bootstrap could not be written");
            return;
        }
        let mut command = std::process::Command::new(&helper);
        // embedded=false (Wayland surface id): parent is not an X window, so no --parent and
        // hfs-gui uses its floating path (see attach).
        if embedded {
            command.arg("--parent").arg(format!("0x{parent:x}"));
        }
        let mut child = match command
            .arg("--width")
            .arg(width.to_string())
            .arg("--height")
            .arg(height.to_string())
            .arg("--root")
            .arg(&assets)
            .arg("--bootstrap-file")
            .arg(&boot_path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                crate::gui_log_line(&format!("could not start {helper:?}: {error}"));
                client
                    .borrow_mut()
                    .mark_dead("the editor process could not be started");
                return;
            }
        };
        let Some(stdin) = child.stdin.take() else {
            return;
        };
        let Some(stdout) = child.stdout.take() else {
            return;
        };
        // From here every exit path (normal / `?` / panic) is covered by the reaper guard.
        let mut reaper = ChildReaper {
            child,
            boot_path: &boot_path,
        };
        {
            let mut stdin = stdin;
            std::thread::Builder::new()
                .name("hfs-editor-in".into())
                .spawn(move || {
                    for line in out_rx {
                        if writeln!(stdin, "{line}").is_err() || stdin.flush().is_err() {
                            break;
                        }
                    }
                })
                .ok();
        }
        {
            std::thread::Builder::new()
                .name("hfs-editor-out".into())
                .spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                            continue;
                        };
                        if events_tx.send(value).is_err() {
                            break;
                        }
                    }
                })
                .ok();
        }

        let port: Rc<dyn EditorPort> = Rc::new(RemotePort {
            out: out_tx.clone(),
        });
        client.borrow_mut().set_port(port);

        let mut closed = false;
        while !closed {
            for value in events.try_iter() {
                match value["type"].as_str().unwrap_or_default() {
                    "message" => {
                        if let Some(text) = value["text"].as_str() {
                            if text.len() <= protocol::MAX_MESSAGE_BYTES {
                                client::on_message(&client, text);
                            }
                        }
                    }
                    "page-ready" => client.borrow_mut().on_page_ready(),
                    // Facts only the render process knows; not errors but readable in the log.
                    "note" => crate::gui_log_line(&format!(
                        "the editor process: {}",
                        value["text"].as_str().unwrap_or_default()
                    )),
                    "ready" => crate::gui_log_line(&format!(
                        "the editor process embedded its window ({})",
                        value["xid"]
                    )),
                    "error" => {
                        let text = value["text"].as_str().unwrap_or("unknown error");
                        crate::gui_log_line(&format!("the editor process reported: {text}"));
                        client.borrow_mut().mark_dead(text);
                    }
                    _ => {}
                }
            }
            while let Ok(command) = commands.try_recv() {
                match command {
                    Command::Resize(width, height) => {
                        let _ = out_tx.send(
                            serde_json::json!({"type":"resize","width":width,"height":height})
                                .to_string(),
                        );
                    }
                    Command::Focus => {
                        let _ = out_tx.send(serde_json::json!({"type":"focus"}).to_string());
                    }
                    Command::Close => {
                        let _ = out_tx.send(serde_json::json!({"type":"close"}).to_string());
                        closed = true;
                    }
                }
            }
            client::pump(&client);
            if client.borrow().is_dead() {
                break;
            }
            if let Ok(Some(_)) = reaper.child.try_wait() {
                client.borrow_mut().mark_dead("the editor process exited");
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // The reaper guard drops here: kill + wait + remove the bootstrap file (shared by normal
        // and panic paths).
        drop(reaper);
    }
}

pub(super) fn create(
    parent: NativeWindow,
    width: i32,
    height: i32,
    embedded: bool,
    frame: usize,
    link: Arc<crate::editor::routing::EditorLink>,
) -> Result<Rc<dyn EditorHost>, String> {
    let request = AttachRequest {
        parent,
        width,
        height,
        embedded,
        link: link.clone(),
    };
    // Preferred: the render process. The host process touches no GTK symbol at all (see the
    // note at the top of `remote`).
    if !std::env::var("HIFISHIFTER_INPROCESS_GUI").is_ok_and(|v| v.trim() == "1") {
        match remote::attach(request) {
            Ok(host) => return Ok(host),
            Err(error) => crate::gui_log_line(&format!(
                "the out-of-process editor is unavailable ({error}); falling back in-process"
            )),
        }
    }
    let request = AttachRequest {
        parent,
        width,
        height,
        embedded,
        link: link.clone(),
    };
    // Whether the host provides `Linux::IRunLoop` (plan section 10.3). Probed only, not
    // registered (a wrong step on a real host would freeze the UI); read-only.
    let run_loop = probe_run_loop(frame);
    crate::gui_log_line(&format!(
        "host IRunLoop: {} (frame={}, embedded={embedded})",
        if run_loop { "available" } else { "absent" },
        if frame == 0 { "unset" } else { "set" }
    ));
    // Do not borrow the host's GTK main loop by default (the whole host froze): case B, and
    // `HIFISHIFTER_GUI_HOST_LOOP=1` restores case A.
    let host_loop =
        std::env::var("HIFISHIFTER_GUI_HOST_LOOP").is_ok_and(|value| value.trim() == "1");
    if gtk3_initialized() && host_loop {
        // Case A: the host's GTK runs on this thread. With `unsafe-assume-initialized` gtk-rs no
        // longer guards threads; `VIEWS` and `LinuxHost::submit` do.
        let (token, fidelity) = attach_view(request, true)?;
        crate::gui_log_line(&format!(
            "hosting the host's GTK main loop ({})",
            fidelity.as_str()
        ));
        return Ok(Rc::new(LinuxHost {
            token,
            owner: std::thread::current().id(),
            control: None,
            fidelity,
            link,
        }));
    }
    // Case B: our own GTK thread. A bet: if the host already initialized GTK this is strictly UB,
    // but borrowing the host loop froze the host.
    if gtk3_initialized() {
        crate::gui_log_line(
            "the host had already initialised GTK; running the editor on a private thread anyway",
        );
    }
    // Pin GDK to X11: the host gives an X11 Window ID, GDK defaults to Wayland, and embedding
    // there fails silently (empty panel). Only possible when we initialize GTK ourselves.
    if request.embedded && std::env::var_os("GDK_BACKEND").is_none() {
        // Known trade-off: `set_var` races with concurrent `getenv`; narrow trigger (embedded,
        // unset) and needed before in-process GTK init.
        std::env::set_var("GDK_BACKEND", "x11");
        crate::gui_log_line("pinning GDK_BACKEND=x11 so the host's X11 window can be embedded");
    }
    // No `Err` for "no usable GTK/WebKit" (an environment fact: empty panel + a log line).
    let thread = match gui_thread() {
        Ok(thread) => thread,
        Err(_) => {
            crate::gui_log_line(
                "no usable GTK/WebKit in this process; the editor panel stays empty",
            );
            return Ok(Rc::new(super::unavailable::UnavailableHost::new(
                "no usable GTK/WebKit in this host",
            )));
        }
    };
    let (reply, replies) = std::sync::mpsc::sync_channel(1);
    thread
        .control
        .send(Control::Attach { request, reply })
        .map_err(|_| "the GTK thread is gone".to_string())?;
    match replies.recv_timeout(ATTACH_TIMEOUT) {
        Ok(Ok((token, fidelity))) => {
            crate::gui_log_line(&format!(
                "hosting our own GTK thread ({})",
                fidelity.as_str()
            ));
            Ok(Rc::new(LinuxHost {
                token,
                owner: thread.owner,
                control: Some(thread.control.clone()),
                fidelity,
                link,
            }))
        }
        Ok(Err(error)) => Err(error),
        Err(_) => Err("the GTK thread did not create the editor view in time".into()),
    }
}

/// Unload epilogue: stop the private GUI thread. Not joined to the end: a GTK callback stuck on
/// a host API would deadlock `ExitDll`; only wait for the "command received" ack, then give up.
pub(super) fn shutdown() -> bool {
    if LIVE_VIEWS.load(Ordering::Acquire) != 0 {
        crate::gui_log_line("ExitDll refused: native editor views still alive");
        return false;
    }
    if remote::REMOTE_DRIVERS.load(Ordering::Acquire) > 0 {
        // A remote driver thread is still alive: the module is pinned by `pin_module`, so unload
        // is a safe decrement; leave a log line to explain "editor still there after ExitDll".
        crate::gui_log_line(
            "ExitDll: the remote editor driver is still running; the module stays resident",
        );
    }
    let Some(Some(thread)) = GUI_THREAD.get() else {
        return true;
    };
    let (reply, replies) = std::sync::mpsc::sync_channel(1);
    if thread.control.send(Control::Shutdown { reply }).is_err() {
        return true;
    }
    if replies.recv_timeout(SHUTDOWN_TIMEOUT).is_err() {
        crate::gui_log_line("ExitDll: the GTK thread did not stop in time; abandoning it");
    }
    // Drop the handle (detach the thread), see above.
    let _ = thread.handle.lock_or_recover().take();
    true
}

/// Whether **GTK 3** was already initialized (GTK2 exports the same symbol, hence the `dladdr`
/// library check; `RTLD_DEFAULT` loads nothing).
fn gtk3_initialized() -> bool {
    type GetDefault = unsafe extern "C" fn() -> *mut std::ffi::c_void;
    // SAFETY: dlopen/dlsym/dladdr only read the process module table; the symbol name and
    // signature are fixed by GDK 3 (`GdkDisplay *gdk_display_get_default(void)`).
    unsafe {
        let handle = libc::dlopen(std::ptr::null(), libc::RTLD_LAZY);
        if handle.is_null() {
            return false;
        }
        let symbol = libc::dlsym(handle, c"gdk_display_get_default".as_ptr());
        if symbol.is_null() {
            libc::dlclose(handle);
            return false;
        }
        let mut info = std::mem::MaybeUninit::<libc::Dl_info>::uninit();
        let located = libc::dladdr(symbol, info.as_mut_ptr());
        libc::dlclose(handle);
        if located == 0 {
            return false;
        }
        let info = info.assume_init();
        if info.dli_fname.is_null() {
            return false;
        }
        let library = std::ffi::CStr::from_ptr(info.dli_fname)
            .to_string_lossy()
            .into_owned();
        let is_gtk3 = library.contains("libgtk-3") || library.contains("libgdk-3");
        if !is_gtk3 {
            crate::gui_log_line(&format!(
                "a GDK from {library} is loaded, but that is not GTK 3; initializing our own"
            ));
            return false;
        }
        let get_default: GetDefault = std::mem::transmute(symbol);
        !get_default().is_null()
    }
}

fn gui_thread() -> Result<&'static GuiThread, String> {
    GUI_THREAD
        .get_or_init(|| {
            start_gui_thread()
                .map_err(|error| {
                    crate::gui_log_line(&format!("GTK thread unavailable: {error}"));
                    error
                })
                .ok()
        })
        .as_ref()
        .ok_or_else(|| "GTK could not be initialized in this process".to_string())
}

fn start_gui_thread() -> Result<GuiThread, String> {
    let (control, commands) = channel::<Control>();
    let (ready, ready_reply) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
    let handle = std::thread::Builder::new()
        .name("hfs-gui".into())
        .spawn(move || {
            // Not `gtk::init()` (it returns early under `unsafe-assume-initialized`).
            // SAFETY: called once, only in a process without initialized GDK, on the thread built
            // by this module.
            let initialized =
                unsafe { gtk::ffi::gtk_init_check(std::ptr::null_mut(), std::ptr::null_mut()) };
            if initialized == glib::ffi::GFALSE {
                let _ = ready.send(Err("gtk_init_check failed (no display?)".into()));
                return;
            }
            let _ = ready.send(Ok(()));
            CONTROL.with(|slot| *slot.borrow_mut() = Some(commands));
            ensure_tick();
            gtk::main();
            // Epilogue: destroy leftover views (normally `ExitDll` closed them first).
            VIEWS.with(|views| {
                for (_, view) in views.borrow_mut().drain() {
                    view.port.close();
                    view.webview.stop_loading();
                }
            });
        })
        .map_err(|error| error.to_string())?;
    match ready_reply.recv_timeout(ATTACH_TIMEOUT) {
        Ok(Ok(())) => Ok(GuiThread {
            control,
            owner: handle.thread().id(),
            handle: Mutex::new(Some(handle)),
        }),
        Ok(Err(error)) => Err(error),
        Err(_) => Err("GTK did not initialize in time".into()),
    }
}

/// Runs one command on the thread that owns the view.
fn run_inline(command: Control) {
    match command {
        Control::Resize {
            token,
            width,
            height,
        } => VIEWS.with(|views| {
            if let Some(view) = views.borrow().get(&token) {
                // Coordinates are physical pixels (the iplugview.h X11 convention), as on Windows.
                view.container.set_size_request(width, height);
                if view.embedded_xid != 0 {
                    // After reparenting GTK's resize only updates its own record: send the X
                    // request directly. SAFETY: embedded_xid is our window on the same display.
                    unsafe {
                        let dpy = x11::gdk_x11_get_default_xdisplay();
                        x11::XMoveResizeWindow(
                            dpy,
                            view.embedded_xid,
                            0,
                            0,
                            width as u32,
                            height as u32,
                        );
                        x11::XSync(dpy, 0);
                    }
                }
            }
        }),
        Control::Focus { token } => VIEWS.with(|views| {
            if let Some(view) = views.borrow().get(&token) {
                view.webview.grab_focus();
            }
        }),
        Control::Close { token } => close_view(token),
        Control::Attach { request, reply } => {
            let _ = reply.send(attach_view(request, false));
        }
        Control::Shutdown { reply } => {
            let _ = reply.send(());
            gtk::main_quit();
        }
    }
}

/// 20 ms beat: take commands, then advance each view's reply pump (case B runs only
/// `client::ui_tick` and delivery; the host beat does host-side work). Watchdog: an entry on the
/// host UI thread longer than this (50 ms) logs one WARN.
const SLOW_ENTRY: Duration = Duration::from_millis(50);

fn tick() -> glib::ControlFlow {
    // Called from glib's C stack: a panic across C frames aborts the DAW process (as the Windows
    // `window_proc` guard / `guard_ffi`); the pump keeps going (Continue) after a panic.
    crate::guard_ffi(glib::ControlFlow::Continue, tick_inner)
}

fn tick_inner() -> glib::ControlFlow {
    // Count beats: on the host thread `g_timeout_add` runs only while the host iterates the GTK
    // main loop, and this number tells "host not iterating" from "we are slow".
    let ticks = TICKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let started = std::time::Instant::now();
    if ticks == 250 || ticks == 1000 {
        crate::gui_log_line(&format!(
            "pump: {ticks} ticks (~{} ms of wall clock at 20 ms)",
            ticks * 20
        ));
    }
    CONTROL.with(|slot| {
        if let Some(commands) = slot.borrow().as_ref() {
            while let Ok(command) = commands.try_recv() {
                run_inline(command);
            }
        }
    });
    let clients = VIEWS.with(|views| {
        views
            .borrow()
            .values()
            .map(|view| (view.client.clone(), view.on_host_thread))
            .collect::<Vec<_>>()
    });
    for (client, on_host_thread) in clients {
        if on_host_thread {
            // Case A: the beat is on the host thread, so host-side work (private state
            // notification, host clock, yield state machine) runs here, as `WM_TIMER` / `NSTimer`.
            client::tick(&client);
        } else {
            // Case B: not the host thread. Touch no host API; the host heartbeat is driven by
            // `host/reaper/host_timer` (see `client::host_heartbeat`). Only client-side work here.
            client::ui_tick(&client);
            client::pump(&client);
        }
        if client.borrow().is_dead() {
            let dead = VIEWS.with(|views| {
                views
                    .borrow()
                    .iter()
                    .find(|(_, view)| Rc::ptr_eq(&view.client, &client))
                    .map(|(token, _)| *token)
            });
            if let Some(token) = dead {
                crate::gui_log_line("closing the editor view: the page is gone");
                close_view(token);
            }
        }
    }
    // Measure here too: the reply pump runs on the host UI thread, and slowness freezes the host.
    let elapsed = started.elapsed();
    if elapsed > SLOW_ENTRY {
        hifishifter_kernel::log_limiter::emit_limited_key(
            log::Level::Warn,
            "gui.slow.pump",
            format_args!("[gui] slow entry: pump took {} ms", elapsed.as_millis()),
        );
    }
    glib::ControlFlow::Continue
}

fn ensure_tick() {
    TICK_SOURCE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(glib::timeout_add_local(TICK, tick));
        }
    })
}

fn close_view(token: usize) {
    let view = VIEWS.with(|views| views.borrow_mut().remove(&token));
    let Some(view) = view else {
        return;
    };
    view.client.borrow_mut().close();
    view.port.close();
    // Destroy explicitly: a surviving GTK reference would leave a black click-eating rectangle.
    if let Some(window) = view.container.downcast_ref::<gtk::Window>() {
        // SAFETY: only we hold this window; destroyed after removal from the registry.
        unsafe { window.destroy() };
    }
    view.webview.stop_loading();
    // SAFETY: the container is exclusive to this view; GTK destroy only requires the same thread.
    unsafe { view.container.destroy() };
    LIVE_VIEWS.fetch_sub(1, Ordering::AcqRel);
}

// -- Probe for Steinberg::Linux::IRunLoop (hand-written: the vst3sdk sparse checkout lacks
// `base/irunloop.h`; a wrong copy only keeps the probe `false`, i.e. case B) --

/// `IRunLoop` IID:`18C35366-9776-4F1A-9C5B-83857A871389`
/// (`DECLARE_CLASS_IID (IRunLoop, 0x18C35366, 0x97764F1A, 0x9C5B8385, 0x7A871389)`).
///
/// Four 32-bit words, not bytes: expand with `platform_iid` before sending to the host.
const IID_RUN_LOOP: [u32; 4] = [0x18C35366, 0x97764F1A, 0x9C5B8385, 0x7A871389];

/// Whether the host's `IPlugFrame*` has `Linux::IRunLoop`. Released at once: a probe must not
/// change reference counts, and the host may swap frames after `attached`.
fn probe_run_loop(frame: usize) -> bool {
    if frame == 0 {
        return false;
    }
    // SAFETY: the frame is given by the host under the `IPlugFrame::queryInterface` contract
    // (valid during this call); we read only the first two vtable entries and release at once.
    unsafe {
        let object = frame as *mut std::ffi::c_void;
        let vtbl = *(frame as *const *const UnknownVtbl);
        if vtbl.is_null() {
            return false;
        }
        let mut out: *mut std::ffi::c_void = std::ptr::null_mut();
        let iid = platform_iid(IID_RUN_LOOP);
        let result = ((*vtbl).query)(object, iid.as_ptr().cast(), &mut out);
        if result != 0 || out.is_null() {
            return false;
        }
        let vtbl = *(out as *const *const UnknownVtbl);
        if !vtbl.is_null() {
            ((*vtbl).release)(out);
        }
        true
    }
}

/// Actually builds the view on the thread that owns it.
fn attach_view(
    request: AttachRequest,
    on_host_thread: bool,
) -> Result<(usize, GuiFidelity), String> {
    // The private GTK thread is abandoned by `gui::shutdown` after 5 s, and its next tick would
    // run in unloaded code; pinning the module makes abandonment harmless.
    super::super::pin_module();
    let assets = crate::editor::resources::frontend_directory()?;
    let context = web_context(&assets);
    let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed) as usize;

    let webview = webkit2gtk::WebView::with_context(&context);
    // Accelerated compositing is off by default (the host's GL/EGL state cannot be assumed;
    // failure shape: black screen, green log). `HIFISHIFTER_WEBKIT_ACCEL=1` turns it on.
    let accelerate =
        std::env::var("HIFISHIFTER_WEBKIT_ACCEL").is_ok_and(|value| value.trim() == "1");
    if let Some(settings) = WebViewExt::settings(&webview) {
        settings.set_hardware_acceleration_policy(if accelerate {
            webkit2gtk::HardwareAccelerationPolicy::OnDemand
        } else {
            webkit2gtk::HardwareAccelerationPolicy::Never
        });
        crate::gui_log_line(&format!(
            "webkit hardware acceleration: {}",
            if accelerate {
                "on-demand"
            } else {
                "never (CPU compositing)"
            }
        ));
    }
    let manager = webview
        .user_content_manager()
        .ok_or_else(|| "the web view has no user content manager".to_string())?;
    // The bridge script must be injected before bootstrap: it must exist when `pluginHost.ts`
    // reads `window.chrome.webview`.
    manager.add_script(&webkit2gtk::UserScript::new(
        BRIDGE,
        webkit2gtk::UserContentInjectedFrames::TopFrame,
        webkit2gtk::UserScriptInjectionTime::Start,
        &[],
        &[],
    ));

    // Build the decision state first: bootstrap's `viewId` and message callbacks need it.
    let client = EditorClient::open(request.link);
    let boot = {
        let state = client.borrow();
        client::bootstrap_json(&state.link, &state.view_id)
    };
    manager.add_script(&webkit2gtk::UserScript::new(
        &format!("window.__HFS_PLUGIN_BOOTSTRAP__={boot};"),
        webkit2gtk::UserContentInjectedFrames::TopFrame,
        webkit2gtk::UserScriptInjectionTime::Start,
        &[],
        &[],
    ));

    let port = Rc::new(LinuxPort {
        webview: RefCell::new(Some(webview.clone())),
        closed: Cell::new(false),
    });
    let dyn_port: Rc<dyn EditorPort> = port.clone();
    {
        let mut state = client.borrow_mut();
        state.set_port(dyn_port);
        // The handle is an opaque token: dialogs and the yield primitive only need "which view".
        state.set_window(token);
    }

    install_messages(&manager, &client);
    install_policy(&webview, &client);
    install_drop(&webview, &client);

    // Embed: neither `GtkPlug` (WebKit renders nothing) nor `set_parent_window` works, so use a
    // normal toplevel `GtkWindow(override-redirect)` + `XReparentWindow` (see the design notes).
    let display =
        gdk::Display::default().ok_or_else(|| "GTK has no default display".to_string())?;
    let display_kind = display.type_().name().to_string();
    // Not embedded by default (`XReparentWindow` corrupts the compositor scene under WSLg's
    // Weston); embedding is opt-in via `HIFISHIFTER_GUI_EMBED=1`.
    let embed_requested =
        std::env::var("HIFISHIFTER_GUI_EMBED").is_ok_and(|value| value.trim() == "1");
    let embedded_ok = request.embedded && display_kind.contains("X11") && embed_requested;
    if request.embedded && !embed_requested {
        crate::gui_log_line(
            "opening the editor as a floating window (set HIFISHIFTER_GUI_EMBED=1 to embed)",
        );
    }
    let fidelity = if embedded_ok {
        GuiFidelity::Embedded
    } else {
        GuiFidelity::FloatingWindow
    };
    // Use the host window's geometry, not `request.width/height` (0x0 or too small leaves a
    // black border).
    let mut width = request.width;
    let mut height = request.height;
    if embedded_ok {
        // SAFETY: parent is a valid XID from the host; only width/height of the return parameters
        // matter and the rest may be NULL per X11.
        unsafe {
            let dpy = x11::gdk_x11_get_default_xdisplay();
            let mut host_width = 0_u32;
            let mut host_height = 0_u32;
            if x11::XGetGeometry(
                dpy,
                request.parent as x11::XWindow,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut host_width,
                &mut host_height,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ) != 0
                && host_width > 0
                && host_height > 0
            {
                width = host_width as i32;
                height = host_height as i32;
            }
        }
    }
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_decorated(false);
    window.set_title("HiFiShifter");
    // Focus off: our window is only a canvas inside the host window, and grabbing focus would
    // stop the host responding to the keyboard after a click on the plugin.
    window.set_accept_focus(false);
    window.set_focus_on_map(false);
    // No Dock hint / skip-taskbar flags: they broke WSLg's compositor scene.
    window.set_default_size(width, height);
    // Probe: HIFISHIFTER_NO_WEBKIT=1 shows only a label (GTK vs WebKit drawing problems).
    let no_webkit = std::env::var("HIFISHIFTER_NO_WEBKIT").is_ok_and(|v| v.trim() == "1");
    if no_webkit {
        crate::gui_log_line("webkit disabled by HIFISHIFTER_NO_WEBKIT (plain GTK window)");
        window.add(&gtk::Label::new(Some("HiFiShifter (no webkit)")));
    } else {
        window.add(&webview);
    }
    let mut embedded_xid = 0u64;
    if embedded_ok {
        // Realize, mark override-redirect (the WM ignores it), then show and move into the host.
        window.realize();
        if let Some(gdk_window) = window.window() {
            use gtk::glib::translate::ToGlibPtr;
            let raw: *mut gdk::ffi::GdkWindow = gdk_window.to_glib_none().0;
            // SAFETY: raw is this window's GdkWindow*; both calls only touch its own state.
            unsafe {
                x11::gdk_window_set_override_redirect(raw.cast(), 1);
                embedded_xid = x11::gdk_x11_window_get_xid(raw.cast());
            }
        }
        // Reparent before `show_all`, so the window manager never sees a standalone
        // override-redirect window (host windows would go black).
        if embedded_xid != 0 {
            // SAFETY: both XIDs come from the same display connection, and the host window is valid
            // while attached.
            unsafe {
                let dpy = x11::gdk_x11_get_default_xdisplay();
                x11::XReparentWindow(dpy, embedded_xid, request.parent as x11::XWindow, 0, 0);
                x11::XMoveResizeWindow(dpy, embedded_xid, 0, 0, width as u32, height as u32);
                x11::XSync(dpy, 0);
            }
            crate::gui_log_line(&format!(
                "reparented editor window 0x{embedded_xid:x} into host 0x{:x} (before mapping)",
                request.parent
            ));
        } else {
            crate::gui_log_line("could not resolve our X window id; the editor may stay hidden");
        }
        window.show_all();
    } else {
        let reason = if !request.embedded {
            "the host did not hand us an embeddable X11 window"
        } else if !display_kind.contains("X11") {
            // This line is the field evidence under WSLg / Wayland sessions: no foreign windows
            // exist on non-X11 backends.
            "GTK is running on a non-X11 backend, so the host's X11 window cannot be embedded"
        } else {
            "embedding is opt-in on Linux (HIFISHIFTER_GUI_EMBED=1); the reparented window breaks the compositor"
        };
        crate::gui_log_line(&format!("falling back to a floating window: {reason}"));
        let weak = Rc::downgrade(&client);
        window.connect_delete_event(move |_, _| {
            // C-stack callback: a panic is caught as "continue destroying"; the window itself is
            // destroyed by `close_view`.
            crate::guard_ffi(gtk::glib::Propagation::Proceed, || {
                if let Some(client) = weak.upgrade() {
                    client.borrow_mut().close();
                }
                gtk::glib::Propagation::Proceed
            })
        });
        window.show_all();
    }
    let container: gtk::Widget = window.clone().upcast();
    // Use the resolved width/height (the embedded branch swapped in the host window's real
    // size); two size sources for one window must agree, or the request size would win.
    container.set_size_request(width, height);
    container.show_all();

    // One-time self check: log whether the view is mapped, its size and whether the parent is
    // visible ("attached + page loaded" is not "on screen").
    {
        let widget = container.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(1500), move || {
            crate::guard_ffi((), || {
                let window = widget.window();
                crate::gui_log_line(&format!(
                    "view self-check: widget_mapped={} window_viewable={} size={}x{}",
                    widget.is_mapped(),
                    window.as_ref().is_some_and(|w| w.is_viewable()),
                    window.as_ref().map(|w| w.width()).unwrap_or(0),
                    window.as_ref().map(|w| w.height()).unwrap_or(0),
                ));
            });
        });
    }

    VIEWS.with(|views| {
        views.borrow_mut().insert(
            token,
            View {
                client: client.clone(),
                port: port.clone(),
                container: container.clone(),
                webview: webview.clone(),
                embedded_xid,
                on_host_thread,
            },
        );
    });
    LIVE_VIEWS.fetch_add(1, Ordering::AcqRel);
    ensure_tick();

    // Paint self check: write WebKit's own rendering as a PNG (host pixels cannot be read from
    // outside under WSLg); a flat image is hundreds of bytes, a real UI tens of KB.
    {
        let view = webview.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(3000), move || {
            crate::guard_ffi((), || {
                view.snapshot(
                    webkit2gtk::SnapshotRegion::Visible,
                    webkit2gtk::SnapshotOptions::NONE,
                    None::<&gio::Cancellable>,
                    move |result| {
                        // This callback is also invoked from WebKitGTK's C stack.
                        crate::guard_ffi((), move || {
                            let surface = match result {
                                Ok(surface) => surface,
                                Err(error) => {
                                    // A failed `snapshot` (WebKit cannot produce a render) says
                                    // which step failed.
                                    crate::gui_log_line(&format!(
                                        "paint self-check: snapshot failed: {error}"
                                    ));
                                    return;
                                }
                            };
                            // Fixed file name: each window overwrites the previous one, no pile-up.
                            let path = crate::diagnostics::log_directory().join("gui-snapshot.png");
                            let Ok(c_path) =
                                std::ffi::CString::new(path.to_string_lossy().as_bytes())
                            else {
                                return;
                            };
                            use gtk::glib::translate::ToGlibPtr;
                            let status = unsafe {
                                cairo_ffi::cairo_surface_write_to_png(
                                    surface.to_glib_none().0.cast(),
                                    c_path.as_ptr(),
                                )
                            };
                            let bytes =
                                std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                            crate::gui_log_line(&format!(
                                "paint self-check: status={status} png_bytes={bytes} path={}",
                                path.display()
                            ));
                        });
                    },
                );
            });
        });
    }

    webview.load_uri(protocol::PAGE_URL);
    crate::gui_log_line(&format!(
        "webkit view {token} created ({}x{}, backend={display_kind}, {})",
        request.width,
        request.height,
        fidelity.as_str()
    ));
    Ok((token, fidelity))
}

/// Process-wide single WebContext (the custom scheme is registered once); ephemeral user data.
fn web_context(assets: &std::path::Path) -> webkit2gtk::WebContext {
    // thread_local, not `static`: `WebContext` is a `!Send` GObject, one per view-owning thread.
    CONTEXT.with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.get_or_insert_with(|| {
            let context = webkit2gtk::WebContext::new_ephemeral();
            let security = context
                .security_manager()
                .expect("a WebContext always has a security manager");
            // Register explicitly: a custom scheme is not a secure context by default, so APIs such
            // as `crypto.subtle` would be unavailable (today's frontend does not use them).
            security.register_uri_scheme_as_secure(protocol::SCHEME);
            security.register_uri_scheme_as_cors_enabled(protocol::SCHEME);
            let root = assets.to_path_buf();
            context.register_uri_scheme(protocol::SCHEME, move |request| {
                serve_asset(&root, request);
            });
            context
        })
        .clone()
    })
}

/// Maps `hfs-plugin://local/<path>` to a real file in the bundle.
fn serve_asset(root: &std::path::Path, request: &webkit2gtk::URISchemeRequest) {
    let path = request.path().unwrap_or_default();
    let Some(file) = protocol::resolve_asset(root, &path) else {
        // Explicit body: a missing asset is a common packaging mistake.
        let body = format!("not found: {path}");
        let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(body.as_bytes()));
        request.finish(&stream, body.len() as i64, Some("text/plain"));
        return;
    };
    let Ok(bytes) = std::fs::read(&file) else {
        let body = format!("unreadable: {path}");
        let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(body.as_bytes()));
        request.finish(&stream, body.len() as i64, Some("text/plain"));
        return;
    };
    let mime = protocol::mime_for(&file);
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(&bytes));
    request.finish(&stream, bytes.len() as i64, Some(mime));
}

/// JS to native: accepts strings only, length-limited, then handed to Policy.
fn install_messages(manager: &webkit2gtk::UserContentManager, client: &Rc<RefCell<EditorClient>>) {
    if !manager.register_script_message_handler("hfs") {
        crate::gui_log_line("could not register the script message handler");
        return;
    }
    let weak = Rc::downgrade(client);
    manager.connect_script_message_received(None, move |_, result| {
        // Called from WebKitGTK's C stack (guard as in `tick`). Clone again: the outer closure
        // is `Fn` and the inner `move` closure consumes `weak`.
        let weak = weak.clone();
        crate::guard_ffi((), move || {
            let Some(client) = weak.upgrade() else {
                return;
            };
            let Some(value) = result.js_value() else {
                return;
            };
            // Only strings are accepted (see protocol.rs); structured objects are rejected here.
            if !value.is_string() {
                return;
            }
            let text = value.to_str();
            if text.len() > protocol::MAX_MESSAGE_BYTES {
                return;
            }
            client::on_message(&client, text.as_str());
        });
    });
}

/// Navigation allow-list, new windows, page ready, page death.
fn install_policy(webview: &webkit2gtk::WebView, client: &Rc<RefCell<EditorClient>>) {
    webview.connect_decide_policy(|_, decision, kind| {
        // Called from WebKitGTK's C stack; a panic must be caught as the default (false).
        crate::guard_ffi(false, || {
            if kind == webkit2gtk::PolicyDecisionType::NavigationAction {
                if let Some(navigation) =
                    decision.downcast_ref::<webkit2gtk::NavigationPolicyDecision>()
                {
                    // `request()` is deprecated since WebKit 2.6; use `navigation_action()`.
                    let allowed = navigation
                        .navigation_action()
                        .and_then(|action| action.request())
                        .and_then(|request| request.uri())
                        .is_some_and(|uri| protocol::is_allowed_navigation(&uri));
                    if !allowed {
                        decision.ignore();
                        return true;
                    }
                }
            }
            false
        })
    });
    // New windows are always refused: the editor has a single page.
    webview.connect_create(|_, _| None::<gtk::Widget>);
    let weak = Rc::downgrade(client);
    webview.connect_load_changed(move |_, event| {
        crate::guard_ffi((), || {
            if event == webkit2gtk::LoadEvent::Finished {
                if let Some(client) = weak.upgrade() {
                    client.borrow_mut().on_page_ready();
                }
            }
        });
    });
    // Mark page death directly: after a WebKitGTK web process crash all deliveries fail silently
    // and pretending otherwise would fill the budget and queue.
    let weak = Rc::downgrade(client);
    webview.connect_web_process_terminated(move |_, reason| {
        crate::guard_ffi((), || {
            if let Some(client) = weak.upgrade() {
                client
                    .borrow_mut()
                    .mark_dead(&format!("the web process terminated ({reason:?})"));
            }
        });
    });
    let weak = Rc::downgrade(client);
    webview.connect_load_failed(move |_, _, uri, error| {
        // false = leave the failure to WebKit's default handling (same as the original closure).
        let weak = weak.clone();
        crate::guard_ffi(false, move || {
            crate::gui_log_line(&format!("page load failed for {uri}: {error}"));
            if let Some(client) = weak.upgrade() {
                client
                    .borrow_mut()
                    .mark_dead("the editor page could not be loaded");
            }
            false
        })
    });
}

/// Real file drop: converts the URI list to absolute paths and pushes them to the page as an
/// event (a WebKit `File` has no disk path).
fn install_drop(webview: &webkit2gtk::WebView, client: &Rc<RefCell<EditorClient>>) {
    let targets = [gtk::TargetEntry::new(
        "text/uri-list",
        gtk::TargetFlags::OTHER_APP,
        0,
    )];
    webview.drag_dest_set(gtk::DestDefaults::ALL, &targets, gtk::gdk::DragAction::COPY);
    let weak = Rc::downgrade(client);
    webview.connect_drag_data_received(move |_, _, _, _, data, _, _| {
        // Called from GTK's drag-and-drop C stack (same guard reason as `tick`).
        let weak = weak.clone();
        crate::guard_ffi((), move || {
            let Some(client) = weak.upgrade() else {
                return;
            };
            let paths = data
                .uris()
                .iter()
                .filter_map(|uri| gio::File::for_uri(uri).path())
                // Dragging in a deleted file is common; skip a missing file quietly.
                .filter(|path| path.is_file())
                .map(|path| path.to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            if paths.is_empty() {
                return;
            }
            let view_id = client.borrow().view_id.clone();
            client.borrow_mut().post(serde_json::json!({
                "version": 1,
                "viewId": view_id,
                "event": "native_drop",
                "payload": { "paths": paths },
            }));
        });
    });
}

/// Platform shim: makes WebKit pose as WebView2's `chrome.webview`.
const BRIDGE: &str = include_str!("bridge.js");

// One per view-owning thread: the 20 ms beat, cross-thread commands and the WebContext (a
// `!Send` GObject, so it cannot live in a static `OnceLock`).
thread_local! {
    static TICK_SOURCE: RefCell<Option<glib::SourceId>> = RefCell::new(None);
    static CONTROL: RefCell<Option<std::sync::mpsc::Receiver<Control>>> = RefCell::new(None);
    static CONTEXT: RefCell<Option<webkit2gtk::WebContext>> = RefCell::new(None);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invariant: the `IRunLoop` IID expands to those 16 bytes in the platform's `INLINE_UID`
    /// layout (`queryInterface` compares byte by byte; a mistake silently means case B).
    ///
    /// Expected values come verbatim from `DECLARE_CLASS_IID (IRunLoop, 0x18C35366, 0x97764F1A,
    /// 0x9C5B8385, 0x7A871389)`, expanded per `funknown.h` `INLINE_UID`: Windows uses the COM
    /// layout (word 1 little-endian, word 2 split into two u16, words 3/4 big-endian), Linux /
    /// macOS use big-endian per word.
    #[test]
    fn the_run_loop_iid_uses_the_platform_inline_uid_layout() {
        #[cfg(windows)]
        let expected: [u8; 16] = [
            0x66, 0x53, 0xC3, 0x18, // 0x18C35366, word 1 little-endian
            0x76, 0x97, 0x1A,
            0x4F, // 0x97764F1A: Data2/Data3 as little-endian u16 (as uid_guid in vst3.rs)
            0x9C, 0x5B, 0x83, 0x85, // 0x9C5B8385
            0x7A, 0x87, 0x13, 0x89, // 0x7A871389
        ];
        #[cfg(not(windows))]
        let expected: [u8; 16] = [
            0x18, 0xC3, 0x53, 0x66, // 0x18C35366, big-endian per word
            0x97, 0x76, 0x4F, 0x1A, // 0x97764F1A
            0x9C, 0x5B, 0x83, 0x85, // 0x9C5B8385
            0x7A, 0x87, 0x13, 0x89, // 0x7A871389
        ];
        assert_eq!(platform_iid(IID_RUN_LOOP), expected);
    }

    /// Without a frame the probe must say "none", never dereference a null pointer.
    #[test]
    fn probing_without_a_host_frame_is_a_no_op() {
        assert!(!probe_run_loop(0));
    }
}
