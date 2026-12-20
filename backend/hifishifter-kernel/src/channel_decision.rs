//! Take 级「声道判定档案」：折叠决策的来源、结论与有效性。
//!
//! 背景：v4→v5 的假立体声折叠曾以**工程文件版本号**作为「该 Take 有没有权威
//! 声道来源」的代理判据（`project_file_version < 5`）。这个代理有两处硬伤：
//!
//! 1. 它是一次性的 —— 打开瞬间没判成的 Take 停在 `channel_mode = 0`，工程一
//!    保存成 v5，从此再没有第二次机会，而 0 会被当作「用户显式决定」永久尊重；
//! 2. 它无法区分「判过了，结论是真立体声」与「压根没读到这个文件」。
//!
//! 本模块用一份显式持久化的档案取代该代理：它同时回答「谁定的 / 定的什么 /
//! 结论还有效吗」。有了它，折叠就从「一次性迁移」变成**幂等、可恢复、可重跑**
//! 的扫描 —— 读不到的 Take 保持 [`VERDICT_PENDING`]，下次打开自动重试；用户
//! 显式设置的 Take 带 [`ORIGIN_USER`]，自动扫描永不触碰。
//!
//! 判定语义（怎么比 L/R）仍然唯一收敛在 [`crate::stereo_detect`]；本模块只
//! 承载「这个结论还作不作数」的记账。

use serde::{Deserialize, Serialize};

// ─── 判定来源 ────────────────────────────────────────────────────────────────

/// 自动扫描（导入策略 / 旧工程升级 / 手动重扫）得出的结论。
pub const ORIGIN_AUTO: u8 = 0;
/// 用户显式设置的声道模式；自动扫描**永不改写**。
///
/// REAPER 导入的 `CHANMODE` 也归此类：它是素材自带的权威字段，不是我们的推断。
pub const ORIGIN_USER: u8 = 1;

// ─── 自动结论 ────────────────────────────────────────────────────────────────

/// 源是单声道（`channels < 2`），无需折叠。
pub const VERDICT_MONO: u8 = 0;
/// 真立体声，保持原样。
pub const VERDICT_TRUE_STEREO: u8 = 1;
/// 假立体声（L/R 在容差内一致），已折叠或应折叠为单声道。
pub const VERDICT_FAKE_STEREO: u8 = 2;
/// 本次读不到（源缺失 / 不可解码 / 探测不出声道数）—— **下次打开重试**。
///
/// 与「结论是单声道」严格区分：把「读不了」记成「单声道」会让漏判永久静默
/// （扫描报告里显示成「无事可做」而不是「我没读到」）。
pub const VERDICT_PENDING: u8 = 3;
/// 由用户决定，没有自动结论（`origin` 必为 [`ORIGIN_USER`]）。
pub const VERDICT_USER: u8 = 4;
/// 策略为"全部转换为单声道"：不判定内容，直接折叠。
///
/// 与 [`VERDICT_FAKE_STEREO`] 分开记录：前者是"我们看了内容，L/R 一致"，
/// 后者是"用户要求无条件折叠"。混为一谈会让扫描报告谎报检测结果。
pub const VERDICT_FORCED_MONO: u8 = 5;

/// 一次声道判定的完整上下文。
///
/// `fingerprint` / `policy_sig` / `region_q` 三者共同构成「结论是否仍然适用」
/// 的判据：源文件被换掉、用户改了抽样策略、或 Take 的消费区间被 trim 改变，
/// 旧结论都必须失效重判。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelDecisionRecord {
    /// [`ORIGIN_AUTO`] / [`ORIGIN_USER`]。
    #[serde(default)]
    pub origin: u8,
    /// 自动结论之一（见本模块 `VERDICT_*` 常量）。
    #[serde(default)]
    pub verdict: u8,
    /// 用户显式选择时写入的声道模式。
    ///
    /// 这是"用户封印"**可信**的唯一凭据：只有记录了"用户选了什么"的档案才代表
    /// 真实意图（见 [`Self::is_sealed_by_user`]）。
    ///
    /// 早期版本曾在加载边界把"没有档案"批量伪造成用户封印（不带本字段），
    /// 那些档案不代表任何人的选择 —— 必须当作"未判定"重新扫描。否则任何**保存
    /// 过的**工程（工程版本 ≥ 5，也就是本程序写出的每一个工程）都会永久免疫于
    /// 折叠，"扫描假立体声并转换"因此什么都不做。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chosen_mode: Option<i32>,
    /// 判定时源文件的内容指纹。
    ///
    /// `None` 表示当时读不出指纹 —— 无法证明文件没被替换，故结论一律视为
    /// 不权威（见 [`Self::is_authoritative_for`]）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<u64>,
    /// 判定时生效的策略签名（[`crate::stereo_detect::DetectOptions::signature`]）。
    #[serde(default)]
    pub policy_sig: u64,
    /// 判定的源域区间（毫秒量化，与判定缓存同口径）；`None` = 整个文件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region_q: Option<(i64, i64)>,
}

impl ChannelDecisionRecord {
    /// 一条自动扫描结论。
    pub fn auto(
        verdict: u8,
        fingerprint: Option<u64>,
        policy_sig: u64,
        region_q: Option<(i64, i64)>,
    ) -> Self {
        Self {
            origin: ORIGIN_AUTO,
            verdict,
            chosen_mode: None,
            fingerprint,
            policy_sig,
            region_q,
        }
    }

    /// 一条「本次读不到，下次重试」的占位结论。
    pub fn pending(
        fingerprint: Option<u64>,
        policy_sig: u64,
        region_q: Option<(i64, i64)>,
    ) -> Self {
        Self::auto(VERDICT_PENDING, fingerprint, policy_sig, region_q)
    }

    /// 用户显式决定的封印档案。
    ///
    /// `chosen_mode` 是**必填**的：用户封印的全部意义就是"记住用户选了什么"。
    /// 只写一个"这是用户决定的"标记而不记内容，事后无法验证也无法解释，
    /// 更糟的是它曾在加载边界被批量伪造（见本类型字段文档）。
    pub fn user(chosen_mode: i32) -> Self {
        Self {
            origin: ORIGIN_USER,
            verdict: VERDICT_USER,
            chosen_mode: Some(crate::channel_mode::TakeChannelMode::from_raw(chosen_mode).raw()),
            fingerprint: None,
            policy_sig: 0,
            region_q: None,
        }
    }

    /// 是否由用户显式决定（自动扫描不得改写）。
    pub fn is_user(self) -> bool {
        self.origin == ORIGIN_USER
    }

    /// 是否是**可信的**用户封印。
    ///
    /// 只有记录了"用户选了什么"（`chosen_mode`）的档案才算数。加载边界曾把
    /// "没有档案"批量伪造成用户封印以回避版本判断，那些档案没有内容、不代表
    /// 任何人的选择，必须当作"未判定"重新扫描（见 [`Self::is_user`] 与
    /// [`crate::channel_decision`] 的模块文档）。
    pub fn is_trusted_user_seal(self) -> bool {
        self.is_user() && self.chosen_mode.is_some()
    }

    /// 是否「本次读不到，下次重试」。
    pub fn is_pending(self) -> bool {
        self.origin == ORIGIN_AUTO && self.verdict == VERDICT_PENDING
    }

    /// 是否是**不可信的**用户封印：标着"用户决定"却没记录选了什么。
    ///
    /// 这类档案只可能来自加载边界的批量伪造（见 [`Self::is_trusted_user_seal`]）。
    /// 它们必须被当作"未判定"清除，否则那些 Take 会永久免疫于折叠 ——
    /// 而本程序写出的每个工程都是 v5，等于整个功能对所有保存过的工程失效。
    pub fn is_untrusted_user_seal(self) -> bool {
        self.is_user() && self.chosen_mode.is_none()
    }

    /// 该结论对给定的上下文是否**仍然有效**（可直接采用，零解码）。
    ///
    /// 用户档案永远不「权威」：它不该被自动流程消费，只该被尊重。
    pub fn is_authoritative_for(
        self,
        fingerprint: Option<u64>,
        policy_sig: u64,
        region_q: Option<(i64, i64)>,
    ) -> bool {
        if self.is_user() || self.is_pending() {
            return false;
        }
        // 指纹缺位 ⇒ 无法证明源文件未被替换 ⇒ 结论不可复用。
        if self.fingerprint.is_none() {
            return false;
        }
        self.fingerprint == fingerprint
            && self.policy_sig == policy_sig
            && self.region_q == region_q
    }
}

/// 该 Take 是否应被**自动扫描**纳入候选。
///
/// 覆盖三种情况：从未判过、判过但上下文已变（指纹/策略/区间）、以及上次
/// 「读不到」需要重试。**只有可信的用户封印**才排除（不可信的伪造封印会被
/// 当作未判定重新扫描）。
pub fn needs_auto_scan(
    record: Option<ChannelDecisionRecord>,
    fingerprint: Option<u64>,
    policy_sig: u64,
    region_q: Option<(i64, i64)>,
) -> bool {
    match record {
        None => true,
        Some(record) => {
            !record.is_trusted_user_seal()
                && !record.is_authoritative_for(fingerprint, policy_sig, region_q)
        }
    }
}

#[cfg(test)]
mod tests;
