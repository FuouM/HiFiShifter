//! 对照锁定SDK IBStream的组件state读写，短读写必须循环，不允许损坏state伪成功。
//!
//! 【为什么 pub】IBStream 的形状（vtable 槽位、短读循环、长度前缀）是 VST3 与 CLAP
//! 共有的宿主契约（CLAP 的 `clap_istream_t` 同形）：两个外壳都调这里，状态字节层面
//! 只有这一份实现。
use std::ffi::c_void;

#[repr(C)]
struct StreamVtbl {
    query: unsafe extern "system" fn(*mut c_void, *const u8, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    read: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, *mut i32) -> i32,
    write: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, *mut i32) -> i32,
    seek: unsafe extern "system" fn(*mut c_void, i64, i32, *mut i64) -> i32,
    tell: unsafe extern "system" fn(*mut c_void, *mut i64) -> i32,
}

/// 宿主拥有有效IBStream，生命周期覆盖调用；空旧state合法。
///
/// # Safety
/// `stream` 必须指向宿主本次 `getState`/`setState` 回调给出的有效 `IBStream`
/// 实例（其 vtable 与锁定 SDK 的 `IBStream` 逐槽一致），且只在本次调用内使用；
/// 宿主保证回调期间可读/可写。
pub unsafe fn read_state(stream: *mut c_void) -> Result<Vec<u8>, String> {
    if stream.is_null() {
        return Err("null state stream".into());
    }
    let vtbl = unsafe { &**stream.cast::<*const StreamVtbl>() };
    let mut prefix = [0; 4];
    let mut done = 0;
    while done < prefix.len() {
        let mut actual = 0;
        let result = unsafe {
            (vtbl.read)(
                stream,
                prefix[done..].as_mut_ptr().cast(),
                (4 - done) as i32,
                &mut actual,
            )
        };
        if actual == 0 && done == 0 && result >= 0 {
            // 只有宿主明确回报成功的空流才是合法的空 state。`result < 0` 且
            // `actual == 0` 是**读失败**，绝不能伪装成空 state 让恢复静默 no-op。
            return Ok(Vec::new());
        }
        if result < 0 || actual <= 0 || actual as usize > 4 - done {
            return Err("truncated state prefix".into());
        }
        done += actual as usize;
    }
    let length = u32::from_le_bytes(prefix) as usize;
    if length > hifishifter_host_link::MAX_COMPONENT_STATE {
        return Err("state too large".into());
    }
    let mut bytes = vec![0; length];
    let mut done = 0;
    while done < length {
        let mut actual = 0;
        let result = unsafe {
            (vtbl.read)(
                stream,
                bytes[done..].as_mut_ptr().cast(),
                (length - done) as i32,
                &mut actual,
            )
        };
        if result < 0 || actual <= 0 || actual as usize > length - done {
            return Err("truncated state content".into());
        }
        done += actual as usize;
    }
    Ok(bytes)
}
/// 宿主拥有有效可写IBStream；全部字节完成前不报告成功。
///
/// # Safety
/// `stream` 必须指向宿主本次 `setState` 回调给出的可写 `IBStream` 实例，
/// 且只在本次调用内使用。
pub unsafe fn write_state(stream: *mut c_void, bytes: &[u8]) -> Result<(), String> {
    if stream.is_null() || bytes.len() > hifishifter_host_link::MAX_COMPONENT_STATE {
        return Err("invalid state stream/length".into());
    }
    let vtbl = unsafe { &**stream.cast::<*const StreamVtbl>() };
    let prefix = (bytes.len() as u32).to_le_bytes();
    for segment in [prefix.as_slice(), bytes] {
        let mut done = 0;
        while done < segment.len() {
            let mut actual = 0;
            let result = unsafe {
                (vtbl.write)(
                    stream,
                    segment[done..].as_ptr().cast_mut().cast(),
                    (segment.len() - done) as i32,
                    &mut actual,
                )
            };
            if result < 0 || actual <= 0 || actual as usize > segment.len() - done {
                return Err("incomplete state write".into());
            }
            done += actual as usize;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
