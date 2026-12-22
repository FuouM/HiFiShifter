//! macOS primitives: a child `NSView` hosting a `WKWebView`.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/gui/macos.md

use super::client::{self, EditorClient};
use super::port::{EditorHost, EditorPort, GuiFidelity, NativeWindow};
use super::protocol;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    define_class, msg_send, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSDragOperation, NSDraggingDestination, NSDraggingInfo,
    NSPasteboardType, NSPasteboardTypeFileURL, NSView,
};
use objc2_foundation::{
    NSArray, NSData, NSError, NSHTTPURLResponse, NSMutableDictionary, NSRunLoop,
    NSRunLoopCommonModes, NSString, NSTimer, NSURLRequest, NSURL,
};
use objc2_web_kit::{
    WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
    WKScriptMessage, WKScriptMessageHandler, WKURLSchemeHandler, WKURLSchemeTask,
    WKUserContentController, WKUserScript, WKUserScriptInjectionTime, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const TICK: f64 = 0.02;

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
static LIVE_VIEWS: AtomicUsize = AtomicUsize::new(0);

/// Must match `messageHandlers.hfs` in `gui/bridge.js`.
const HANDLER: &str = "hfs";

// ─────────────────────── four small ObjC classes ───────────────────────
//
// Each holds an `Rc<RefCell<EditorClient>>`; safe on the main thread (`MainThreadOnly`).

struct ScriptIvars {
    client: Rc<RefCell<EditorClient>>,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ScriptIvars]
    struct HFSScriptHandler;

    unsafe impl NSObjectProtocol for HFSScriptHandler {}

    unsafe impl WKScriptMessageHandler for HFSScriptHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // Accept only string messages from the main frame (like the Windows `Source` check).
            // SAFETY: both accessors are read-only; WebKit calls this on the main thread.
            let is_main_frame = unsafe { message.frameInfo().isMainFrame() };
            if !is_main_frame {
                return;
            }
            let body = unsafe { message.body() };
            let Ok(text) = body.downcast::<NSString>() else {
                return;
            };
            let text = text.to_string();
            if text.len() > protocol::MAX_MESSAGE_BYTES {
                return;
            }
            // UI callback: forward only; no analysis, inference, file reads or worker waits.
            let client = self.ivars().client.clone();
            client::on_message(&client, &text);
        }
    }
);

struct NavigationIvars {
    client: Rc<RefCell<EditorClient>>,
}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = NavigationIvars]
    struct HFSNavigation;

    unsafe impl NSObjectProtocol for HFSNavigation {}

    unsafe impl WKNavigationDelegate for HFSNavigation {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide(
            &self,
            _webview: &WKWebView,
            action: &WKNavigationAction,
            handler: &block2::Block<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let allowed = unsafe { action.request() }
                .URL()
                .and_then(|url| url.absoluteString())
                .is_some_and(|uri| protocol::is_allowed_navigation(&uri.to_string()));
            let policy = if allowed {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            };
            handler.call((policy,));
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, _webview: &WKWebView, _navigation: &WKNavigation) {
            let client = self.ivars().client.clone();
            client.borrow_mut().on_page_ready();
        }

        /// The render process died. Do not auto-reload (it would replay the handshake).
        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn terminated(&self, _webview: &WKWebView) {
            let client = self.ivars().client.clone();
            client
                .borrow_mut()
                .mark_dead("the web content process terminated");
        }
    }
);

/// Container view in the host `NSView`; turns dropped files into `native_drop` events.
struct ContainerIvars {
    client: Rc<RefCell<EditorClient>>,
}
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ContainerIvars]
    struct HFSContainerView;

    unsafe impl NSObjectProtocol for HFSContainerView {}

    unsafe impl NSDraggingDestination for HFSContainerView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(
            &self,
            _sender: &ProtocolObject<dyn NSDraggingInfo>,
        ) -> NSDragOperation {
            NSDragOperation::Copy
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drop(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            // The closure keeps `return` local (the macro body returns `Bool`).
            (|| -> bool {
                let pasteboard = sender.draggingPasteboard();
                // SAFETY: an AppKit constant string.
                let file_url_type = unsafe { NSPasteboardTypeFileURL };
                let Some(text) = pasteboard.stringForType(file_url_type) else {
                    return false;
                };
                let Some(url) = NSURL::URLWithString(&text) else {
                    return false;
                };
                let Some(path) = url.path() else {
                    return false;
                };
                let path = std::path::PathBuf::from(path.to_string());
                if !path.is_file() {
                    return false;
                }
                let client = self.ivars().client.clone();
                let view_id = client.borrow().view_id.clone();
                client.borrow_mut().post(serde_json::json!({
                    "version": 1,
                    "viewId": view_id,
                    "event": "native_drop",
                    "payload": { "paths": [path.to_string_lossy()] },
                }));
                true
            })()
        }
    }
);

struct SchemeIvars {
    root: std::path::PathBuf,
}
define_class!(
    #[unsafe(super(NSObject))]
    // `MainThreadOnly` too (WebKit calls it on the main thread).
    #[thread_kind = MainThreadOnly]
    #[ivars = SchemeIvars]
    struct HFSSchemeHandler;

    unsafe impl NSObjectProtocol for HFSSchemeHandler {}

    unsafe impl WKURLSchemeHandler for HFSSchemeHandler {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start(&self, _webview: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            serve_asset(&self.ivars().root, task);
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop(&self, _webview: &WKWebView, _task: &ProtocolObject<dyn WKURLSchemeTask>) {}
    }
);

fn serve_asset(root: &std::path::Path, task: &ProtocolObject<dyn WKURLSchemeTask>) {
    let request = unsafe { task.request() };
    let Some(url) = request.URL() else {
        return;
    };
    let path = url.path().map(|path| path.to_string()).unwrap_or_default();
    let (status, mime, body) = match protocol::resolve_asset(root, &path) {
        Some(file) => match std::fs::read(&file) {
            Ok(bytes) => (200_i32, protocol::mime_for(&file), bytes),
            Err(error) => (
                500,
                "text/plain",
                format!("unreadable: {path} ({error})").into_bytes(),
            ),
        },
        // Explicit body: an empty response would look like a blank page.
        None => (404, "text/plain", format!("not found: {path}").into_bytes()),
    };
    let headers = NSMutableDictionary::<NSString, NSString>::new();
    // Bind to locals before `&*`: deref coercion needs concrete types.
    let content_type = NSString::from_str("Content-Type");
    let content_length = NSString::from_str("Content-Length");
    let mime = NSString::from_str(mime);
    let length = NSString::from_str(&body.len().to_string());
    headers.insert(&*content_type, &mime);
    headers.insert(&*content_length, &length);
    let version = NSString::from_str("HTTP/1.1");
    let response = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
        NSHTTPURLResponse::alloc(),
        &url,
        status as objc2_foundation::NSInteger,
        Some(&version),
        Some(&headers),
    );
    // On init failure leave the task unanswered (a clear network error, not empty data).
    let Some(response) = response else {
        crate::gui_log_line(&format!("could not build a response for {path}"));
        return;
    };
    let data = NSData::from_vec(body);
    // SAFETY: one task lifetime, right order (response, data, finish).
    unsafe {
        task.didReceiveResponse(&response);
        task.didReceiveData(&data);
        task.didFinish();
    }
}

// ─────────────────────── port and view ───────────────────────

struct MacPort {
    webview: RefCell<Option<Retained<WKWebView>>>,
    closed: Cell<bool>,
}

impl EditorPort for MacPort {
    fn post_message(&self, text: &str) -> bool {
        if self.closed.get() {
            return false;
        }
        let webview = self.webview.borrow().clone();
        let Some(webview) = webview else {
            return false;
        };
        let script = NSString::from_str(&protocol::js_expression(text));
        // SAFETY: the callback only logs; it holds no Rust borrow.
        unsafe {
            let handler = RcBlock::new(move |_value: *mut AnyObject, error: *mut NSError| {
                if !error.is_null() {
                    crate::gui_log_line("page delivery failed");
                }
            });
            webview.evaluateJavaScript_completionHandler(&script, Some(&handler));
        }
        true
    }

    fn show_error(&self, text: &str) {
        crate::gui_log_line(&format!("Native editor error: {text}"));
        // No error-widget API in WebKit: write the error into the page.
        let webview = self.webview.borrow().clone();
        if let Some(webview) = webview {
            let text = text.replace('\\', " ").replace('\'', " ");
            let script = NSString::from_str(&format!(
                "document.title = 'HiFiShifter editor: {text}'; if (document.body) {{ document.body.textContent = 'HiFiShifter editor: {text}'; }}"
            ));
            unsafe {
                webview.evaluateJavaScript_completionHandler(&script, None);
            }
        }
    }

    fn close(&self) {
        self.closed.set(true);
        *self.webview.borrow_mut() = None;
    }
}

/// Handle held by the host: a token; the objects live in `VIEWS` (main thread).
pub(super) struct MacHost {
    token: usize,
}

impl EditorHost for MacHost {
    fn fidelity(&self) -> GuiFidelity {
        GuiFidelity::Embedded
    }

    fn resize(&self, width: i32, height: i32) -> Result<(), String> {
        with_view(self.token, |view| {
            // Logical points: do not scale by `backingScaleFactor`.
            let size = objc2_foundation::NSSize {
                width: width as f64,
                height: height as f64,
            };
            view.container.setFrameSize(size);
            Ok(())
        })
        .unwrap_or(Ok(()))
    }

    fn focus(&self) -> Result<(), String> {
        with_view(self.token, |view| {
            if let Some(window) = view.webview.window() {
                let _ = window.makeFirstResponder(Some(&view.webview));
            }
            Ok(())
        })
        .unwrap_or(Ok(()))
    }

    fn forward_edit_key(&self, _key: char, _mods: i16, _down: bool) -> bool {
        // Keys reach the `WKWebView` through the responder chain; no such path here.
        false
    }

    fn host_tick(&self) {}

    fn close(&self) {
        close_view(self.token);
    }
}

struct View {
    client: Rc<RefCell<EditorClient>>,
    port: Rc<MacPort>,
    container: Retained<HFSContainerView>,
    webview: Retained<WKWebView>,
    timer: Retained<NSTimer>,
    /// We must own the delegates (WebKit holds them weakly).
    delegates: Vec<Retained<AnyObject>>,
}

thread_local! {
    static VIEWS: RefCell<HashMap<usize, View>> = RefCell::new(HashMap::new());
}

fn with_view<T>(token: usize, action: impl FnOnce(&View) -> T) -> Option<T> {
    VIEWS.with(|views| views.borrow().get(&token).map(action))
}

impl MacHost {
    pub(super) fn attach(
        parent: NativeWindow,
        width: i32,
        height: i32,
        link: std::sync::Arc<crate::editor::routing::EditorLink>,
    ) -> Result<Self, String> {
        let marker = MainThreadMarker::new()
            .ok_or_else(|| "the editor view must be created on the main thread".to_string())?;
        let root = crate::editor::resources::frontend_directory()?;
        let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed) as usize;

        let configuration = unsafe { WKWebViewConfiguration::new(marker) };
        // Non-persistent store: preferences persist via the backend config.
        unsafe {
            configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(marker));
        }
        let scheme = HFSSchemeHandler::alloc(marker).set_ivars(SchemeIvars { root: root.clone() });
        let scheme: Retained<HFSSchemeHandler> = unsafe { msg_send![super(scheme), init] };
        unsafe {
            configuration.setURLSchemeHandler_forURLScheme(
                Some(ProtocolObject::from_ref(&*scheme)),
                &NSString::from_str(protocol::SCHEME),
            );
        }

        let frame = objc2_foundation::NSRect {
            origin: objc2_foundation::NSPoint { x: 0.0, y: 0.0 },
            size: objc2_foundation::NSSize {
                width: width as f64,
                height: height as f64,
            },
        };
        let client = EditorClient::open(link);
        let webview = unsafe {
            WKWebView::initWithFrame_configuration(WKWebView::alloc(marker), frame, &configuration)
        };
        let container = {
            let this = marker
                .alloc::<HFSContainerView>()
                .set_ivars(ContainerIvars {
                    client: client.clone(),
                });
            // SAFETY: designated initializer, ivars set.
            let container: Retained<HFSContainerView> =
                unsafe { msg_send![super(this), initWithFrame: frame] };
            container
        };
        container.setAutoresizesSubviews(true);
        container.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        webview.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        // SAFETY: an AppKit constant; the array lives for this call.
        unsafe {
            container.registerForDraggedTypes(&NSArray::<NSPasteboardType>::from_slice(&[
                NSPasteboardTypeFileURL,
            ]));
        }
        container.addSubview(&webview);
        let port = Rc::new(MacPort {
            webview: RefCell::new(Some(webview.clone())),
            closed: Cell::new(false),
        });
        let dyn_port: Rc<dyn EditorPort> = port.clone();
        {
            let mut state = client.borrow_mut();
            state.set_port(dyn_port);
            state.set_window(token);
        }

        // Bridge script before bootstrap. SAFETY: read-only accessor.
        let controller = unsafe { configuration.userContentController() };
        let script_handler = HFSScriptHandler::alloc(marker).set_ivars(ScriptIvars {
            client: client.clone(),
        });
        let script_handler: Retained<HFSScriptHandler> =
            unsafe { msg_send![super(script_handler), init] };
        unsafe {
            controller.addScriptMessageHandler_name(
                ProtocolObject::from_ref(&*script_handler),
                &NSString::from_str(HANDLER),
            );
        }
        add_script(&controller, marker, BRIDGE);
        let boot = {
            let state = client.borrow();
            client::bootstrap_json(&state.link, &state.view_id)
        };
        add_script(
            &controller,
            marker,
            &format!("window.__HFS_PLUGIN_BOOTSTRAP__={boot};"),
        );

        let navigation = HFSNavigation::alloc(marker).set_ivars(NavigationIvars {
            client: client.clone(),
        });
        let navigation: Retained<HFSNavigation> = unsafe { msg_send![super(navigation), init] };
        unsafe {
            webview.setNavigationDelegate(Some(ProtocolObject::from_ref(&*navigation)));
        }

        let weak = Rc::downgrade(&client);
        let block = RcBlock::new(move |_timer: NonNull<NSTimer>| {
            if let Some(client) = weak.upgrade() {
                client::tick(&client);
            }
        });
        let timer = unsafe { NSTimer::timerWithTimeInterval_repeats_block(TICK, true, &block) };
        // CommonModes: the default mode stalls during drags and menus.
        unsafe {
            NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }

        VIEWS.with(|views| {
            views.borrow_mut().insert(
                token,
                View {
                    client: client.clone(),
                    port: port.clone(),
                    container: container.clone(),
                    webview: webview.clone(),
                    timer,
                    delegates: vec![script_handler.into(), navigation.into(), scheme.into()],
                },
            );
        });
        LIVE_VIEWS.fetch_add(1, Ordering::AcqRel);

        let parent = parent as *mut NSView;
        if parent.is_null() {
            return Err("parent is not a live NSView".into());
        }
        // SAFETY: the host keeps `parent` alive for this call (VST3 contract).
        let parent = unsafe { &*parent };
        parent.addSubview(&container);

        let url = NSURL::URLWithString(&NSString::from_str(protocol::PAGE_URL))
            .ok_or_else(|| "invalid editor page URL".to_string())?;
        unsafe {
            webview.loadRequest(&NSURLRequest::requestWithURL(&url));
        }
        crate::gui_log_line(&format!("wkwebview {token} created ({}x{})", width, height));
        Ok(Self { token })
    }
}

fn add_script(controller: &WKUserContentController, marker: MainThreadMarker, source: &str) {
    // SAFETY: injected at documentStart into the main frame; the string outlives the call.
    unsafe {
        let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
            WKUserScript::alloc(marker),
            &NSString::from_str(source),
            WKUserScriptInjectionTime::AtDocumentStart,
            true,
        );
        controller.addUserScript(&script);
    }
}

fn close_view(token: usize) {
    let view = VIEWS.with(|views| views.borrow_mut().remove(&token));
    let Some(view) = view else {
        return;
    };
    view.timer.invalidate();
    view.client.borrow_mut().close();
    // Remove the strong message handler before teardown, via `view.webview` (the port's copy is
    // cleared by `MacPort::close()`).
    let webview = view.webview.clone();
    // SAFETY: main-thread `removed()` path, in order.
    unsafe {
        let controller = webview.configuration().userContentController();
        controller.removeScriptMessageHandlerForName(&NSString::from_str(HANDLER));
        webview.stopLoading();
        webview.setNavigationDelegate(None);
    }
    view.port.close();
    view.webview.removeFromSuperview();
    view.container.removeFromSuperview();
    drop(view.delegates);
    LIVE_VIEWS.fetch_sub(1, Ordering::AcqRel);
}

/// Pre-unload check: refuse while views are alive.
pub(super) fn shutdown() -> bool {
    if LIVE_VIEWS.load(Ordering::Acquire) != 0 {
        crate::gui_log_line("ExitDll refused: native editor views still alive");
        return false;
    }
    true
}

const BRIDGE: &str = include_str!("bridge.js");
