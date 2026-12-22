use super::*;
use std::sync::atomic::{AtomicU32, Ordering};
/// Old/new version boundary and unknown strings are told apart; a future minor must not be
/// compared as a decimal. The boundary is documented in the official header (`v7.80 and
/// earlier` / `v7.81 and later`); the wrong side reads the wrong fade axis.
#[test]
fn fade_axis_version_boundary_does_not_guess_unknown_versions() {
    // Both sides of the boundary: exactly 7.80 is the old axis, 7.81 the new axis.
    assert_eq!(new_fade_axes("7.80/x64"), Some(false));
    assert_eq!(new_fade_axes("7.81/x64"), Some(true));
    // Platform suffix forms listed in the header.
    assert_eq!(new_fade_axes("7.80/macOS-arm64"), Some(false));
    assert_eq!(new_fade_axes("7.81/linux-x86_64"), Some(true));
    assert_eq!(new_fade_axes("7.81"), Some(true));
    // The minor must compare as an integer: 7.100 is not 7.10.
    assert_eq!(new_fade_axes("7.100+dev1005/x64"), Some(true));
    assert_eq!(new_fade_axes("8.0"), Some(true));
    // Unreadable -> None -> upper layer stays read-only, no guessing.
    assert_eq!(new_fade_axes("unknown"), None);
    assert_eq!(new_fade_axes(""), None);
}
struct Project {
    position: f64,
    cursor: f64,
    state: i32,
}
#[repr(C)]
struct Host {
    table: *const HostVtbl,
    refs: AtomicU32,
    project: *mut Project,
}
unsafe extern "system" fn query(this: *mut c_void, iid: *const u8, out: *mut *mut c_void) -> i32 {
    {
        // FFI guard: a panic across this host-called entry aborts the host; catch it, return
        // `0` and log (uniform rule, thread-model.md).
        crate::guard_ffi(0, || {
            let expected = [
                0x36, 0x5e, 0x65, 0x79, 0xee, 0x77, 0x67, 0x42, 0xa5, 0x73, 0xfe, 0xf7, 0x49, 0x12,
                0xc2, 0x7c,
            ];
            if unsafe { std::slice::from_raw_parts(iid, 16) } != expected {
                return crate::vst3_abi::K_NO_INTERFACE;
            }
            unsafe {
                add(this);
                *out = this;
            }
            K_RESULT_OK
        })
    }
}
unsafe extern "system" fn add(this: *mut c_void) -> u32 {
    {
        // FFI guard: a panic across this host-called entry aborts the host; catch it, return
        // `0` and log (uniform rule, thread-model.md).
        crate::guard_ffi(0, || unsafe {
            (&*this.cast::<Host>()).refs.fetch_add(1, Ordering::AcqRel) + 1
        })
    }
}
unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    {
        // FFI guard: a panic across this host-called entry aborts the host; catch it, return
        // `0` and log (uniform rule, thread-model.md).
        crate::guard_ffi(0, || unsafe {
            (&*this.cast::<Host>()).refs.fetch_sub(1, Ordering::AcqRel) - 1
        })
    }
}
unsafe extern "C" fn position(project: *mut c_void) -> f64 {
    unsafe { (&*project.cast::<Project>()).position }
}
unsafe extern "C" fn cursor(project: *mut c_void) -> f64 {
    unsafe { (&*project.cast::<Project>()).cursor }
}
unsafe extern "C" fn state(project: *mut c_void) -> i32 {
    unsafe { (&*project.cast::<Project>()).state }
}
unsafe extern "system" fn api(_: *mut c_void, name: *const c_char) -> *mut c_void {
    {
        // FFI guard: a panic across this host-called entry aborts the host; catch it, return
        // `null_mut()` and log (uniform rule, thread-model.md).
        crate::guard_ffi(std::ptr::null_mut(), || {
            match unsafe { std::ffi::CStr::from_ptr(name) }.to_bytes() {
                b"GetPlayPositionEx" => position as *const () as *mut c_void,
                b"GetCursorPositionEx" => cursor as *const () as *mut c_void,
                b"GetPlayStateEx" => state as *const () as *mut c_void,
                _ => std::ptr::null_mut(),
            }
        })
    }
}
unsafe extern "system" fn parent(this: *mut c_void, selector: u32) -> *mut c_void {
    {
        // FFI guard: a panic across this host-called entry aborts the host; catch it, return
        // `null_mut()` and log (uniform rule, thread-model.md).
        crate::guard_ffi(std::ptr::null_mut(), || {
            if selector == 3 {
                unsafe { (&*this.cast::<Host>()).project.cast() }
            } else {
                std::ptr::null_mut()
            }
        })
    }
}
unsafe extern "system" fn extended(
    _: *mut c_void,
    _: u32,
    _: *mut c_void,
    _: *mut c_void,
    _: *mut c_void,
) -> *mut c_void {
    {
        // FFI guard: a panic across this host-called entry aborts the host; catch it, return
        // `null_mut()` and log (uniform rule, thread-model.md).
        crate::guard_ffi(std::ptr::null_mut(), std::ptr::null_mut)
    }
}
static TABLE: HostVtbl = HostVtbl {
    base: UnknownVtbl {
        query,
        add,
        release,
    },
    api,
    parent,
    extended,
};
thread_local! {static REVOKED:std::cell::Cell<bool>=const {std::cell::Cell::new(false)};}
unsafe extern "C" fn reentrant_state(_: *mut c_void) -> i32 {
    REVOKED.set(true);
    1
}
unsafe extern "system" fn reentrant_api(this: *mut c_void, name: *const c_char) -> *mut c_void {
    {
        // FFI guard: a panic across this host-called entry aborts the host; catch it, return
        // `null_mut()` and log (uniform rule, thread-model.md).
        crate::guard_ffi(std::ptr::null_mut(), || {
            if unsafe { std::ffi::CStr::from_ptr(name) }.to_bytes() == b"GetPlayStateEx" {
                reentrant_state as *const () as *mut c_void
            } else {
                unsafe { api(this, name) }
            }
        })
    }
}
/// State reads must stop after the document closes; a strong host reference must not keep the
/// project alive.
#[test]
fn task38a_transport_reentry_revokes_the_next_project_getter() {
    REVOKED.set(false);
    let table = HostVtbl {
        base: UnknownVtbl {
            query,
            add,
            release,
        },
        api: reentrant_api,
        parent,
        extended,
    };
    let mut project = Project {
        position: 4.5,
        cursor: 1.,
        state: 1,
    };
    let mut host = Host {
        table: &table,
        refs: AtomicU32::new(1),
        project: &raw mut project,
    };
    let client =
        unsafe { NativeHost::from_context((&raw mut host).cast(), || !REVOKED.get()) }.unwrap();
    assert!(
        client.sample(|| !REVOKED.get()).is_err(),
        "重入关闭必须丢弃本次transport结果"
    );
}
/// Real QI / function-table adaptation: owning project, pause vs stop, reference balance and
/// cross-thread rejection.
// The test rewrites fixture state on purpose to verify transport reads.
#[allow(unused_assignments)]
#[test]
fn bound_project_transport_uses_actual_position_and_never_calls_from_a_worker() {
    let mut project = Project {
        position: 4.5,
        cursor: 1.0,
        state: 1,
    };
    let mut host = Host {
        table: &TABLE,
        refs: AtomicU32::new(1),
        project: &raw mut project,
    };
    let client = unsafe { NativeHost::from_context((&raw mut host).cast(), || true) }.unwrap();
    assert_eq!(client.sample(|| true).unwrap(), (4.5, true));
    assert_eq!(host.refs.load(Ordering::Acquire), 2);
    project.state = 2;
    assert_eq!(client.sample(|| true).unwrap(), (4.5, false));
    project.state = 0;
    assert_eq!(client.sample(|| true).unwrap(), (1.0, false));
    // The client's project is the fixture's stable address; do not use the active project or
    // GetPlayPosition2Ex.
    std::thread::scope(|scope| {
        assert!(scope
            .spawn(|| client.sample(|| true))
            .join()
            .unwrap()
            .is_err());
    });
    drop(client);
    assert_eq!(host.refs.load(Ordering::Acquire), 1);
}
/// A host call from another thread must succeed while the host thread pumps: after marshaling
/// back to the host thread the call must read exactly as a same-thread call (the other half of
/// the "rejected off the host thread" test above).
#[test]
fn a_worker_thread_reaches_the_host_through_the_pump() {
    let mut project = Project {
        position: 4.5,
        cursor: 1.0,
        state: 1,
    };
    let mut host = Host {
        table: &TABLE,
        refs: AtomicU32::new(1),
        project: &raw mut project,
    };
    let client = std::sync::Arc::new(
        unsafe { NativeHost::from_context((&raw mut host).cast(), || true) }.unwrap(),
    );
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = {
        let client = std::sync::Arc::clone(&client);
        std::thread::spawn(move || {
            let _ = sender.send(client.sample(|| true));
        })
    };
    // This thread plays the host model/UI thread: pump until the result arrives.
    let mut reading = None;
    for _ in 0..2_000 {
        crate::host::marshal::pump();
        if let Ok(value) = receiver.try_recv() {
            reading = Some(value);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    worker.join().unwrap();
    assert_eq!(
        reading.expect("宿主线程一直在泵，投递却始终没被取走"),
        Ok((4.5, true)),
    );
}
