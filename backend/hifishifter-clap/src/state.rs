//! CLAP state：宿主的不透明字节块 ⇄ 共享组件存档（`ComponentState`）。
//!
//! 【为什么外壳不再自己存字节】VST3 的 `getState` / `setState` 与 CLAP 的 `clap.state`
//! 是同一件事：把本实例的编辑编码成宿主能保管的字节块，再读回来。此前 CLAP 侧把宿主
//! 编来的字节**原样缓存**再原样写回 —— 保存时不编码当前编辑，加载时也不把编辑合入
//! 会话，于是 CLAP 实例的存档是一条只有透传、没有内容的通路（重开工程后编辑全丢，
//! 而日志里一切正常）。现在两条格式都走 `ExtensionOwner::encode_state` /
//! `restore_state`：存档格式（编辑 + 捕获清单 + 捕获曲线）与"什么时候合入"的规则
//! 只有一份，跨格式复制粘贴实例也仍然可读。
//!
//! 【为什么流读写必须循环】`clap/stream.h` 明确写了宿主可以限制单次读/写的字节数，
//! 并提示「You need to use a loop to ensure that you read or write the entirety of your
//! state」。单次 `write` 只写出一部分就返回 true 的相反面是**保存失败**；短读立刻
//! 退出则会把尾部截掉，重载后编辑凭空少一截。两者在宿主日志里都只是"存档失败"，
//! 没有别的线索，因此这里把短读/短写都当成正常进度继续推进。

use crate::abi::clap_plugin_t;
use std::ffi::c_void;

/// 组件 state 的硬上限；与 `ComponentState` 的 64 MiB 约定一致。
///
/// 【为什么需要上限】宿主若一直返回同一个正数而从不给 EOF，循环就永不结束；
/// 音频插件不能把宿主线程挂死。超过上限按明确错误返回，而不是静默截断。
const MAX_STATE_BYTES: usize = 64 * 1024 * 1024;
/// `clap_ostream_t`（`.ctx` 必须在函数指针之前，见 clap/stream.h）。
#[repr(C)]
pub struct clap_ostream_t {
    pub ctx: *mut c_void,
    pub write: Option<unsafe extern "C" fn(*const clap_ostream_t, *const c_void, u64) -> i64>,
}
/// `clap_istream_t`。
#[repr(C)]
pub struct clap_istream_t {
    pub ctx: *mut c_void,
    pub read: Option<unsafe extern "C" fn(*const clap_istream_t, *mut c_void, u64) -> i64>,
}
/// `clap_plugin_state_t`。
#[repr(C)]
pub struct clap_plugin_state_t {
    pub save: Option<unsafe extern "C" fn(*const clap_plugin_t, *const clap_ostream_t) -> bool>,
    pub load: Option<unsafe extern "C" fn(*const clap_plugin_t, *const clap_istream_t) -> bool>,
}

/// 读完宿主输入流；`0` = EOF，负数 = IO 错误，正数 = 本次实际读到的字节数。
///
/// # Safety
/// `stream` 与其 `ctx` 必须在整个调用期间有效；`read` 回调须遵守 CLAP 的流契约。
pub unsafe fn read_all(stream: *const clap_istream_t) -> Result<Vec<u8>, String> {
    let Some(stream) = (unsafe { stream.as_ref() }) else {
        return Err("null CLAP input stream".into());
    };
    let Some(read) = stream.read else {
        return Err("CLAP input stream has no read callback".into());
    };
    let mut out = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        let count = unsafe { read(stream, chunk.as_mut_ptr().cast(), chunk.len() as u64) };
        if count < 0 {
            return Err("CLAP input stream reported a read error".into());
        }
        if count == 0 {
            // 只有宿主明确给 0 才是 EOF；短读是正常进度，不能当成结束。
            break;
        }
        let count = (count as usize).min(chunk.len());
        if out.len().saturating_add(count) > MAX_STATE_BYTES {
            return Err("CLAP state exceeds the 64 MiB limit".into());
        }
        out.extend_from_slice(&chunk[..count]);
    }
    Ok(out)
}

/// 写满宿主输出流；每次只推进 `write` 实际接受的字节数。
///
/// # Safety
/// `stream` 与其 `ctx` 必须在整个调用期间有效；`write` 回调须遵守 CLAP 的流契约。
pub unsafe fn write_all(stream: *const clap_ostream_t, bytes: &[u8]) -> bool {
    let Some(stream) = (unsafe { stream.as_ref() }) else {
        return false;
    };
    let Some(write) = stream.write else {
        return false;
    };
    let mut offset = 0usize;
    while offset < bytes.len() {
        let remaining = &bytes[offset..];
        let count = unsafe { write(stream, remaining.as_ptr().cast(), remaining.len() as u64) };
        // 0 表示毫无进展，负数是写错误；两者都必须判失败，否则会死循环或丢尾部。
        if count <= 0 {
            return false;
        }
        offset += (count as usize).min(remaining.len());
    }
    true
}

pub static STATE_EXT: clap_plugin_state_t = clap_plugin_state_t {
    save: Some(state_save),
    load: Some(state_load),
};

unsafe extern "C" fn state_save(
    plugin: *const clap_plugin_t,
    stream: *const clap_ostream_t,
) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        let Some(instance) = (unsafe { crate::instance(plugin) }) else {
            return false;
        };
        // 【为什么保存必须现场编码】宿主保存的是"此刻的实例"。回放上一次加载到的字节
        // 只会存下一份陈旧载荷 —— 用户在这次会话里画的每一条曲线都不会进工程。
        // 编码本身包含捕获清单与捕获曲线（与 VST3 的 getState 同一份实现）。
        let Ok(bytes) = instance.owner.encode_state() else {
            log::error!("[clap] state.save failed to encode the component state");
            return false;
        };
        unsafe { write_all(stream, &bytes) }
    })
}

unsafe extern "C" fn state_load(
    plugin: *const clap_plugin_t,
    stream: *const clap_istream_t,
) -> bool {
    hifishifter_plugin_core::guard_ffi(false, || {
        let Some(instance) = crate::instance(plugin) else {
            return false;
        };
        let bytes = match unsafe { read_all(stream) } {
            Ok(bytes) => bytes,
            Err(error) => {
                log::warn!("[clap] state.load rejected an unreadable stream: {error}");
                return false;
            }
        };
        // 【失败不阻断加载】与 VST3 的 setState 同一条纪律：一份读不出来的旧存档只该
        // 丢掉那份编辑，不该让整份工程加载失败。真因记进日志与恢复读数。
        if let Err(error) = instance.owner.restore_state(&bytes) {
            // 【为什么必须记进恢复读数】与 VST3 的 `IComponent::setState` 同一条纪律：
            // 一份读不出来的旧存档只该丢掉那份编辑，不该让整份工程加载失败 —— 但
            // "丢掉"必须是**可见的**。界面据此报 `restore_unresolved`，诊断包里能读到
            // 原因；只写一行日志等于让用户面对"参数没了，日志里一行错都没有"。
            instance.owner.note_restore_failed(&error);
            log::error!("[clap] state.load ignored: {error}; the host document load continues");
        }
        true
    })
}

// SAFETY: 宿主只读的静态扩展表。
unsafe impl Sync for clap_plugin_state_t {}
unsafe impl Send for clap_plugin_state_t {}
#[cfg(test)]
mod tests;
