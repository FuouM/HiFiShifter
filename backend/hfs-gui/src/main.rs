//! `hfs-gui`: the editor rendering process (GTK and WebKit live here, never in the host).
//!
//! Design notes: docs/backend/hfs-gui/main.md
//!
//! Protocol with the host over stdin/stdout, one JSON per line: host sends `eval` /
//! `resize` / `focus` / `close`; this process sends `ready` / `message` / `error`.

use std::io::{BufRead, Write};

use gtk::glib::translate::ToGlibPtr;
use gtk::prelude::*;
use javascriptcore::ValueExt;
use webkit2gtk::{
    NavigationPolicyDecisionExt, PolicyDecisionExt, SecurityManagerExt, SettingsExt, URIRequestExt,
    URISchemeRequestExt, UserContentManagerExt, WebContextExt, WebViewExt,
};

/// The same bridge script as the plugin (provides `window.chrome.webview` on WebKitGTK).
const BRIDGE: &str = include_str!("../../hifishifter-plugin/src/editor/gui/bridge.js");

mod x11 {
    use std::ffi::c_void;

    pub type XWindow = libc::c_ulong;

    // GDK's X11 backend symbols live in libgdk-3, not libX11.
    #[link(name = "gdk-3")]
    extern "C" {
        pub fn gdk_x11_get_default_xdisplay() -> *mut c_void;
        pub fn gdk_x11_window_get_xid(window: *mut c_void) -> XWindow;
        pub fn gdk_window_set_override_redirect(window: *mut c_void, override_redirect: i32);
    }

    #[link(name = "X11")]
    extern "C" {
        pub fn XReparentWindow(
            display: *mut c_void,
            window: XWindow,
            parent: XWindow,
            x: i32,
            y: i32,
        ) -> i32;
        pub fn XMoveResizeWindow(
            display: *mut c_void,
            window: XWindow,
            x: i32,
            y: i32,
            width: u32,
            height: u32,
        ) -> i32;
        pub fn XSync(display: *mut c_void, discard: i32) -> i32;
    }
}

fn send(value: serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

/// Rendering-process copy of the contract of the plugin side's
/// `editor/gui/protocol.rs::resolve_asset`. Any change to the criteria on one side MUST be
/// mirrored on the other.
fn resolve_asset(root: &std::path::Path, request_path: &str) -> Option<std::path::PathBuf> {
    let relative = request_path.trim_start_matches('/');
    if relative.is_empty() || relative.contains('\\') || relative.contains('\0') {
        return None;
    }
    let mut path = root.to_path_buf();
    for segment in relative.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return None;
        }
        path.push(segment);
    }
    let canonical_root = root.canonicalize().ok()?;
    let canonical = path.canonicalize().ok()?;
    if !canonical.starts_with(&canonical_root) || !canonical.is_file() {
        return None;
    }
    Some(canonical)
}

/// Logs the effective acceleration policy, so an A/B run shows which one was used.
fn log_policy(policy: webkit2gtk::HardwareAccelerationPolicy) {
    let name = match policy {
        webkit2gtk::HardwareAccelerationPolicy::Never => "never",
        webkit2gtk::HardwareAccelerationPolicy::Always => "always",
        _ => "on-demand",
    };
    send(serde_json::json!({
        "type": "note",
        "text": format!("hardware acceleration policy: {name}")
    }));
}

fn mime_for(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        "map" => "application/json",
        "ico" => "image/x-icon",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

fn main() {
    // Use args_os: a non-UTF-8 argument must not panic before the diagnostics below. Paths
    // stay OsString.
    let mut args = std::env::args_os().skip(1);
    let mut parent: u64 = 0;
    let mut width: i32 = 900;
    let mut height: i32 = 600;
    let mut root = std::path::PathBuf::new();
    let mut bootstrap = String::from("{}");
    while let Some(arg) = args.next() {
        let arg = arg.to_string_lossy().into_owned();
        match arg.as_str() {
            // The host passes hexadecimal (`0x60002c`); `u64::from_str` rejects the prefix.
            "--parent" => {
                parent = args
                    .next()
                    .and_then(|v| {
                        u64::from_str_radix(v.to_string_lossy().trim_start_matches("0x"), 16).ok()
                    })
                    .unwrap_or(0)
            }
            "--width" => {
                width = args
                    .next()
                    .and_then(|v| v.to_string_lossy().parse().ok())
                    .unwrap_or(900)
            }
            "--height" => {
                height = args
                    .next()
                    .and_then(|v| v.to_string_lossy().parse().ok())
                    .unwrap_or(600)
            }
            "--root" => {
                root = args
                    .next()
                    .map(std::path::PathBuf::from)
                    .unwrap_or_default()
            }
            "--bootstrap-file" => {
                if let Some(path) = args.next() {
                    bootstrap = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
                }
            }
            _ => {}
        }
    }

    // Reject a missing `--root` here: an empty path would give a blank page with no visible
    // error. This crate has no `log` dependency, so report over stderr and the pipe.
    if root.as_os_str().is_empty() {
        eprintln!("hfs-gui: missing required --root <frontend assets directory>");
        send(serde_json::json!({
            "type": "error",
            "text": "hfs-gui: missing required --root <frontend assets directory>"
        }));
        std::process::exit(2);
    }

    // Pin the X11 backend FIRST: on Wayland the window has no XID and cannot be reparented
    // into the host window.
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        std::env::set_var("GDK_BACKEND", "x11");
    }
    if gtk::init().is_err() {
        send(serde_json::json!({"type":"error","text":"gtk_init failed"}));
        std::process::exit(1);
    }

    let context = webkit2gtk::WebContext::new_ephemeral();
    if let Some(security) = context.security_manager() {
        security.register_uri_scheme_as_secure("hfs-plugin");
        security.register_uri_scheme_as_cors_enabled("hfs-plugin");
    }
    {
        let root = root.clone();
        context.register_uri_scheme("hfs-plugin", move |request| {
            let uri = request.uri().unwrap_or_default();
            // `hfs-plugin://local/<path>` to a file system path, same contract as the plugin
            // side's `resolve_asset`. Do not only block `..`: `Path::join` with a leading `/`
            // replaces the root. The host segment must be pinned to `local`; the security
            // boundary is scheme + host, not the path.
            let (host, path) = uri
                .strip_prefix("hfs-plugin://")
                .map(|rest| rest.split_once('/').unwrap_or((rest, "")))
                .unwrap_or(("", ""));
            if host != "local" {
                request.finish_error(&mut gtk::glib::Error::new(
                    gtk::gio::IOErrorEnum::InvalidArgument,
                    "invalid origin",
                ));
                return;
            }
            let path = path.split(['?', '#']).next().unwrap_or("");
            // `root` is a command-line string; `resolve_asset` wants a `&Path`.
            let resolved = resolve_asset(std::path::Path::new(&root), path);
            match resolved {
                Some(full) => match std::fs::read(&full) {
                    Ok(bytes) => {
                        let mime = mime_for(path);
                        let stream = gtk::gio::MemoryInputStream::from_bytes(
                            &gtk::glib::Bytes::from(&bytes),
                        );
                        request.finish(&stream, bytes.len() as i64, Some(mime));
                    }
                    Err(error) => request.finish_error(&mut gtk::glib::Error::new(
                        gtk::gio::IOErrorEnum::NotFound,
                        &format!("{error}: {}", full.display()),
                    )),
                },
                None => request.finish_error(&mut gtk::glib::Error::new(
                    gtk::gio::IOErrorEnum::InvalidArgument,
                    "invalid path",
                )),
            }
        });
    }

    let webview = webkit2gtk::WebView::with_context(&context);
    if let Some(settings) = WebViewExt::settings(&webview) {
        // Hardware acceleration: default `OnDemand`, `HFS_GUI_ACCEL=never|always` overrides.
        // `Never` desyncs DOM layers from the WebGL canvases while scrolling, so it is not
        // the default.
        let policy = match std::env::var("HFS_GUI_ACCEL").ok().as_deref() {
            Some("never") => webkit2gtk::HardwareAccelerationPolicy::Never,
            Some("always") => webkit2gtk::HardwareAccelerationPolicy::Always,
            _ => webkit2gtk::HardwareAccelerationPolicy::OnDemand,
        };
        log_policy(policy);
        settings.set_hardware_acceleration_policy(policy);
    }
    let Some(manager) = webview.user_content_manager() else {
        send(serde_json::json!({"type":"error","text":"no user content manager"}));
        std::process::exit(1);
    };
    // Serialize the bootstrap to a string literal and `JSON.parse` it: a syntax error in a
    // UserScript fails silently, so the payload must stay data, never code.
    let bootstrap_literal =
        serde_json::to_string(&bootstrap).unwrap_or_else(|_| "\"{}\"".to_owned());
    // One merged script: with two `add_script` calls the second never took effect on a real
    // machine, so the bootstrap rides along with the bridge.
    manager.add_script(&webkit2gtk::UserScript::new(
        &format!(
            "{BRIDGE}\n\
             try{{window.__HFS_PLUGIN_BOOTSTRAP__=JSON.parse({bootstrap_literal});}}\
             catch(e){{window.__HFS_PLUGIN_BOOTSTRAP__={{}};}}\n"
        ),
        webkit2gtk::UserContentInjectedFrames::TopFrame,
        webkit2gtk::UserScriptInjectionTime::Start,
        &[],
        &[],
    ));
    // Report failure (the UI would show but nothing would respond); stay silent on success.
    if !manager.register_script_message_handler("hfs") {
        send(serde_json::json!({
            "type": "error",
            "text": "the webview refused the 'hfs' script message handler; \
                     the editor cannot send any command"
        }));
    } else {
        manager.connect_script_message_received(None, move |_, result| {
            // Strings only (same as the plugin side's install_messages): drop every
            // non-string, since `to_str()` coerces by JS semantics.
            let Some(value) = result.js_value() else {
                return;
            };
            if !value.is_string() {
                return;
            }
            send(serde_json::json!({"type":"message","text": value.to_str().to_string()}));
        });
    }
    {
        let webview = webview.clone();
        webview.connect_decide_policy(|_, decision, kind| {
            if kind == webkit2gtk::PolicyDecisionType::NavigationAction {
                if let Some(navigation) =
                    decision.downcast_ref::<webkit2gtk::NavigationPolicyDecision>()
                {
                    let allowed = navigation
                        .navigation_action()
                        .and_then(|action| action.request())
                        .and_then(|request| request.uri())
                        .is_some_and(|uri| uri.starts_with("hfs-plugin://local/"));
                    if !allowed {
                        decision.ignore();
                        return true;
                    }
                }
            }
            false
        });
        webview.connect_create(|_, _| None::<gtk::Widget>);
        // Inject the bootstrap again after load: the UserScript world may differ from the
        // page context. Same literal as the UserScript, so the payloads cannot differ.
        let boot_webview = webview.clone();
        let boot_script =
            format!("window.__HFS_PLUGIN_BOOTSTRAP__=JSON.parse({bootstrap_literal});");
        webview.connect_load_changed(move |_, event| {
            if event == webkit2gtk::LoadEvent::Finished {
                boot_webview.evaluate_javascript(
                    &boot_script,
                    None,
                    None,
                    None::<&gtk::gio::Cancellable>,
                    |_result| {},
                );
                send(serde_json::json!({"type":"page-ready"}));
            }
        });
        webview.connect_web_process_terminated(|_, reason| {
            send(serde_json::json!({"type":"error","text":format!("web process terminated: {reason:?}")}));
        });
    }

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_decorated(false);
    window.set_default_size(width, height);
    window.add(&webview);
    window.realize();

    let mut xid = 0u64;
    if let Some(gdk_window) = window.window() {
        let raw: *mut gtk::gdk::ffi::GdkWindow = gdk_window.to_glib_none().0;
        // SAFETY: `raw` is the realized GdkWindow of `window`, borrowed from `gdk_window`, which
        // outlives this block; GDK runs the X11 backend (pinned before `gtk::init` above).
        unsafe {
            // Turn off WM management only when embedded (parent != 0): standalone keeps an
            // ordinary toplevel.
            if parent != 0 {
                x11::gdk_window_set_override_redirect(raw.cast(), 1);
            }
            xid = x11::gdk_x11_window_get_xid(raw.cast());
        }
    }
    if parent != 0 && xid != 0 {
        // SAFETY: the default display is open (GTK is initialized and `window` realized); `xid`
        // is our own live X window and `parent` is the host's window id from the protocol.
        unsafe {
            let dpy = x11::gdk_x11_get_default_xdisplay();
            x11::XReparentWindow(dpy, xid, parent as x11::XWindow, 0, 0);
            x11::XMoveResizeWindow(dpy, xid, 0, 0, width as u32, height as u32);
            x11::XSync(dpy, 0);
        }
    }
    window.show_all();
    send(serde_json::json!({"type":"ready","xid": xid}));
    webview.load_uri("hfs-plugin://local/plugin.html");

    // Host to this process: the stdin thread only parses; GTK calls must return to the main
    // thread (Gtk objects are not `Send`), hence a channel.
    let (commands, incoming) = std::sync::mpsc::channel::<serde_json::Value>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if commands.send(value).is_err() {
                break;
            }
        }
        // EOF without "close" means the host died: reuse "close" to quit the main loop,
        // otherwise this process would be orphaned.
        let _ = commands.send(serde_json::json!({"type":"close"}));
    });
    gtk::glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
        while let Ok(value) = incoming.try_recv() {
            match value["type"].as_str().unwrap_or_default() {
                "eval" => {
                    if let Some(js) = value["js"].as_str() {
                        webview.evaluate_javascript(
                            js,
                            None,
                            None,
                            None::<&gtk::gio::Cancellable>,
                            |_| {},
                        );
                    }
                }
                "resize" => {
                    let w = value["width"].as_i64().unwrap_or(0) as i32;
                    let h = value["height"].as_i64().unwrap_or(0) as i32;
                    if w > 0 && h > 0 {
                        window.resize(w, h);
                        if xid != 0 {
                            // SAFETY: same display and our own live X window as at creation.
                            unsafe {
                                let dpy = x11::gdk_x11_get_default_xdisplay();
                                x11::XMoveResizeWindow(dpy, xid, 0, 0, w as u32, h as u32);
                                x11::XSync(dpy, 0);
                            }
                        }
                    }
                }
                "focus" => {
                    window.grab_focus();
                }
                "close" => {
                    gtk::main_quit();
                    return gtk::glib::ControlFlow::Break;
                }
                _ => {}
            }
        }
        gtk::glib::ControlFlow::Continue
    });

    gtk::main();
}
