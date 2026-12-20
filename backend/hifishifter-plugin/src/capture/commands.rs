//! Capture 命令：UI 驱动录制与 take 管理的唯一入口。
//!
//! 【为什么这些命令不走 `editor/commands.rs` 的会话分发】那条路面向 `EditorSession`，
//! 而 `EditorSession` 只持有 `Weak<DocumentSession>` —— 它到不了 `ExtensionOwner`，
//! 也就到不了捕获存储。Capture 的全部状态都在 owner 上，所以入口挂在**视图层**
//! （那里已经有 `link.owner()`，`set_transport` 走的是同一条路）。
//!
//! 【为什么返回 `Option`】视图层先问一次"这是不是 Capture 命令"；不是就照旧交给会话。
//! 于是这个模块的接入对既有命令**零影响**。

use crate::render::extension::ExtensionOwner;
use hifishifter_capture::CaptureOptions;
use serde_json::{json, Value};
use std::sync::Arc;

/// 本命令是否属于 Capture。视图层据此决定要不要拦下来。
pub(crate) fn is_capture_command(command: &str) -> bool {
    command.starts_with("capture_")
}

/// 处理一条 Capture 命令。调用方必须先确认 [`is_capture_command`]。
pub(crate) fn handle(
    owner: &Arc<ExtensionOwner>,
    command: &str,
    args: &Value,
) -> Result<Value, String> {
    let capture = owner.capture();
    match command {
        "capture_status" => Ok(status_json(owner)),
        // 整圈块级 trace（诊断包/前端按需拉取）。不做限流：这是用户显式动作。
        "capture_block_trace" => Ok(owner.block_diagnostics_json(256)),
        "capture_start" => {
            // 【为什么必须先挡这一条】宿主已经把音频经 ARA 交给我们时，再从输入总线录一遍
            // 是**另一条**素材来源，两者会互相覆盖。此前它静默地允许了 —— 用户会在 ARA
            // 宿主里录出一份与界面显示无关的东西。
            if owner.is_ara_bound() {
                return Err("capture_not_applicable_ara".into());
            }
            owner.end_processing_pass();
            capture.start()?;
            owner.reset_transport_session("capture_start");
            Ok(status_json(owner))
        }
        "capture_stop" => {
            // 【为什么用户动作要留一行】"捕获 1 s 后自动终止"必须先分清：是用户按了
            // 停止、宿主停播后被自动收口、还是到上限。三者界面完全同形；用户动作这一
            // 条只在这里发生，用 WARN 让 release 默认级别也能读到。
            log::warn!("[capture] capture_stop command (user action)");
            let take = capture.stop()?;
            owner.end_processing_pass();
            owner.reset_transport_session("capture_stop");
            // 录完立刻重投影并排一次合成：用户按下停止之后期待听到处理结果，而不是等
            // 下一次某个不相关的动作把它带起来。
            owner.request_capture_reload();
            Ok(json!({ "take": take, "status": status_json(owner) }))
        }
        "capture_cancel" => {
            capture.cancel();
            owner.end_processing_pass();
            owner.reset_transport_session("capture_cancel");
            Ok(status_json(owner))
        }
        "capture_clear" => {
            capture.clear();
            owner.end_processing_pass();
            owner.reset_transport_session("capture_clear");
            // 时间线要跟着变空（否则界面还留着已经删掉的片段）。
            owner.request_capture_reload();
            Ok(status_json(owner))
        }
        "capture_delete_take" => {
            let id = args["takeId"]
                .as_u64()
                .ok_or("capture_delete_take needs a numeric takeId")?;
            capture.delete_take(id)?;
            // 时间线、原始磁带与合成结果都要跟着走：删掉的可能正是活动 take。
            owner.request_capture_reload();
            Ok(status_json(owner))
        }
        "capture_set_options" => {
            let current = capture.options();
            capture.set_options(CaptureOptions {
                max_duration_sec: args["maxDurationSec"]
                    .as_f64()
                    .unwrap_or(current.max_duration_sec),
                segment_sec: args["segmentSec"].as_f64().unwrap_or(current.segment_sec),
                monitor: args["monitor"].as_bool().unwrap_or(current.monitor),
                outside_passthrough: args["outsidePassthrough"]
                    .as_bool()
                    .unwrap_or(current.outside_passthrough),
            });
            Ok(status_json(owner))
        }
        other => Err(format!("unknown capture command: {other}")),
    }
}

/// 状态的线上形状。
///
/// 【为什么 camelCase】与既有 bootstrap / 命令载荷一致；前端只认这一种命名。
///
/// `ara_bound` 让界面能说清"这个宿主不需要 Capture"，而不是让按钮点了没反应 ——
/// 入口现在是**无条件**可见的（见 `captureEntry`：形态判定要等 5 秒宽限期，不能拿它
/// 当可见性判据），所以面板必须自己回答"我在这里有没有用"。
fn status_json(owner: &Arc<ExtensionOwner>) -> Value {
    // 【为什么形状在运行时里】CLAP 外壳要给出**同一份** JSON（前端只认这一种形状）。
    // 三个只有本外壳知道的读数由这里补：ARA 绑定、输出仲裁结论、块级诊断。
    hifishifter_capture::status::status_json(
        owner.capture(),
        hifishifter_capture::status::StatusExtras {
            ara_bound: owner.is_ara_bound(),
            output: owner.capture_output().as_str(),
            block_diagnostics: owner.block_diagnostics_json(0),
            // 捕获区间记在喂入域；展示层必须与 UI 播放头同域（见 `capture_json`）。
            ui_playhead_offset: owner.ui_playhead_offset(),
        },
    )
}

#[cfg(test)]
mod tests;
