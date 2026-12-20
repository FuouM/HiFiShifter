use super::*;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};

/// A host that does not implement `IHostApplication::createInstance`: connection points present,
/// message factory absent. `send` used to return `K_RESULT_FALSE` here, so the editor never got an
/// owner and every command answered "FX editor not connected to its processor yet".
#[repr(C)]
struct FakeHost {
    vtbl: *const HostVtbl,
    refs: AtomicU32,
}

/// A proxy connection point the host puts between the two components.
#[repr(C)]
struct FakePeer {
    vtbl: *const ConnectionVtbl,
    refs: AtomicU32,
    seen: Arc<Mutex<Option<(String, i64)>>>,
}

unsafe extern "system" fn fake_query(
    _this: *mut c_void,
    _iid: *const u8,
    out: *mut *mut c_void,
) -> TResult {
    if !out.is_null() {
        // SAFETY: out is a caller-provided output slot.
        unsafe { *out = std::ptr::null_mut() };
    }
    K_NO_INTERFACE
}

unsafe extern "system" fn fake_add_ref(_this: *mut c_void) -> u32 {
    2
}

unsafe extern "system" fn fake_release(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn fake_host_name(_this: *mut c_void, _name: *mut u16) -> TResult {
    K_RESULT_OK
}

/// This is the compatibility watershed: real hosts answer `kNotImplemented` here.
unsafe extern "system" fn fake_host_create(
    _this: *mut c_void,
    _cid: *const u8,
    _iid: *const u8,
    out: *mut *mut c_void,
) -> TResult {
    if !out.is_null() {
        // SAFETY: out is a caller-provided output slot.
        unsafe { *out = std::ptr::null_mut() };
    }
    K_NOT_IMPLEMENTED
}

unsafe extern "system" fn fake_connect(_this: *mut c_void, _other: *mut c_void) -> TResult {
    K_RESULT_OK
}

unsafe extern "system" fn fake_disconnect(_this: *mut c_void, _other: *mut c_void) -> TResult {
    K_RESULT_OK
}

unsafe extern "system" fn fake_notify(this: *mut c_void, message: *mut c_void) -> TResult {
    // SAFETY: this is a FakePeer; message is built by send and valid during notify.
    let peer = unsafe { &*(this as *const FakePeer) };
    match unsafe { read(message) } {
        Ok(Message::Route { pid, token }) => {
            *peer.seen.lock().unwrap() = Some((token, pid));
            K_RESULT_OK
        }
        _ => K_RESULT_FALSE,
    }
}

static FAKE_HOST_VTBL: HostVtbl = HostVtbl {
    base: UnknownVtbl {
        query: fake_query,
        add: fake_add_ref,
        release: fake_release,
    },
    name: fake_host_name,
    create: fake_host_create,
};

static FAKE_PEER_VTBL: ConnectionVtbl = ConnectionVtbl {
    base: UnknownVtbl {
        query: fake_query,
        add: fake_add_ref,
        release: fake_release,
    },
    connect: fake_connect,
    disconnect: fake_disconnect,
    notify: fake_notify,
};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Invariant: the route is still delivered when the host has no message factory. The chain no
/// longer depends on optional host capabilities: we bring our own message object and the host only
/// needs the `IConnectionPoint` it must implement anyway.
#[test]
fn a_route_is_delivered_even_when_the_host_has_no_message_factory() {
    let seen = Arc::new(Mutex::new(None));
    let host = Box::new(FakeHost {
        vtbl: &FAKE_HOST_VTBL,
        refs: AtomicU32::new(1),
    });
    let peer = Box::new(FakePeer {
        vtbl: &FAKE_PEER_VTBL,
        refs: AtomicU32::new(1),
        seen: Arc::clone(&seen),
    });
    let state = ConnectionState::default();
    // SAFETY: both fake objects live until the end of this case; ConnectionState only holds
    // references to them.
    unsafe {
        let host_ptr = (&*host as *const FakeHost).cast::<c_void>() as *mut c_void;
        let peer_ptr = (&*peer as *const FakePeer).cast::<c_void>() as *mut c_void;
        state.initialize(host_ptr);
        assert_eq!(state.connect(peer_ptr), K_RESULT_OK);
        assert_eq!(
            state.send(Some(TOKEN)),
            K_RESULT_OK,
            "宿主没有消息工厂时也必须送得出去"
        );
    }
    let captured = seen
        .lock()
        .unwrap()
        .clone()
        .expect("代理必须收到一条可读的 Route 消息");
    assert_eq!(captured.0, TOKEN);
    assert_eq!(captured.1, std::process::id() as i64);
}

/// Invariant: with no peer the send fails honestly instead of pretending. A silent failure was the
/// hardest shape of this chain to diagnose; now there is at least one explicit refusal.
#[test]
fn a_route_without_a_peer_is_refused() {
    let host = Box::new(FakeHost {
        vtbl: &FAKE_HOST_VTBL,
        refs: AtomicU32::new(1),
    });
    let state = ConnectionState::default();
    // SAFETY: same as above.
    unsafe {
        let host_ptr = (&*host as *const FakeHost).cast::<c_void>() as *mut c_void;
        state.initialize(host_ptr);
        assert_eq!(state.send(Some(TOKEN)), K_RESULT_FALSE);
    }
}
