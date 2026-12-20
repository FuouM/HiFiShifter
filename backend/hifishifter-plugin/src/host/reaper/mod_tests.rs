use super::*;
use std::sync::atomic::{AtomicU32, Ordering};
/// 新旧版本边界与未知字符串明确区分，未来minor不能误按小数比较。
///
/// 【为什么把边界单独钉住】它是官方头文件文档化的区间（`v7.80 and earlier` /
/// `v7.81 and later`），取错一边就会把"权威的轴"读错，而表现是"拖了滑杆但淡变
/// 没变"这种很难归因的现象。字符串格式取自头文件里 `GetAppVersion` 的注释。
#[test]
fn fade_axis_version_boundary_does_not_guess_unknown_versions() {
    // 边界两侧：正好 7.80 是旧轴，正好 7.81 是新轴。
    assert_eq!(new_fade_axes("7.80/x64"), Some(false));
    assert_eq!(new_fade_axes("7.81/x64"), Some(true));
    // 头文件列出的平台后缀形态。
    assert_eq!(new_fade_axes("7.80/macOS-arm64"), Some(false));
    assert_eq!(new_fade_axes("7.81/linux-x86_64"), Some(true));
    assert_eq!(new_fade_axes("7.81"), Some(true));
    // minor 必须按整数比较：7.100 不是 7.10。
    assert_eq!(new_fade_axes("7.100+dev1005/x64"), Some(true));
    assert_eq!(new_fade_axes("8.0"), Some(true));
    // 读不出来 → None → 上层保持只读，不猜。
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
        // 【FFI 守卫】本入口被宿主调用：panic 越界 = abort（宿主崩溃）。
        // 拦成 `0` 并记日志 —— 全部入口的统一纪律（thread-model.md）。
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
        // 【FFI 守卫】本入口被宿主调用：panic 越界 = abort（宿主崩溃）。
        // 拦成 `0` 并记日志 —— 全部入口的统一纪律（thread-model.md）。
        crate::guard_ffi(0, || unsafe {
            (&*this.cast::<Host>()).refs.fetch_add(1, Ordering::AcqRel) + 1
        })
    }
}
unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    {
        // 【FFI 守卫】本入口被宿主调用：panic 越界 = abort（宿主崩溃）。
        // 拦成 `0` 并记日志 —— 全部入口的统一纪律（thread-model.md）。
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
        // 【FFI 守卫】本入口被宿主调用：panic 越界 = abort（宿主崩溃）。
        // 拦成 `std::ptr::null_mut()` 并记日志 —— 全部入口的统一纪律（thread-model.md）。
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
        // 【FFI 守卫】本入口被宿主调用：panic 越界 = abort（宿主崩溃）。
        // 拦成 `std::ptr::null_mut()` 并记日志 —— 全部入口的统一纪律（thread-model.md）。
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
        // 【FFI 守卫】本入口被宿主调用：panic 越界 = abort（宿主崩溃）。
        // 拦成 `std::ptr::null_mut()` 并记日志 —— 全部入口的统一纪律（thread-model.md）。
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
        // 【FFI 守卫】本入口被宿主调用：panic 越界 = abort（宿主崩溃）。
        // 拦成 `std::ptr::null_mut()` 并记日志 —— 全部入口的统一纪律（thread-model.md）。
        crate::guard_ffi(std::ptr::null_mut(), || {
            if unsafe { std::ffi::CStr::from_ptr(name) }.to_bytes() == b"GetPlayStateEx" {
                reentrant_state as *const () as *mut c_void
            } else {
                unsafe { api(this, name) }
            }
        })
    }
}
/// state读取关闭文档后必须停止，strong host引用不能保活project。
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
/// 通过真实QI/函数表适配测试所属project、pause/stop区别、引用平衡和跨线程拒绝。
// 测试故意改写fixture的state来验证transport读取，旧值不再读取。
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
    // client中的project是fixture稳定地址；不得换用active project或GetPlayPosition2Ex。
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
/// 从别的线程调用宿主必须**成功**，前提是宿主线程在泵。
///
/// 【为什么这条是整套改造的验收用例】上面那条只证明了"不在宿主线程上会被
/// 拒绝"——那正是 Linux 上所有命令失败的原因。这里补上另一半：投递回宿主线程
/// 之后，同一个调用要给出与同线程调用**完全一样**的读数。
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
    // 本线程扮演宿主 model/UI 线程：一直泵，直到拿到结果。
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
