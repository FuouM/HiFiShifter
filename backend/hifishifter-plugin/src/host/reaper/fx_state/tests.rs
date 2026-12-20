use super::*;

/// 一条纯内存的 FX 链：把宿主的读数换成几个可断言的值。
///
/// 【为什么值得造它】[`read_chain`] 的判据（名字匹配 → 逐 FX enabled/offline →
/// 整链开关）此前只能靠真机验证；有了它，两条链共用的那份判定在没有宿主的前提下
/// 也能被逐值钉住。
struct FakeChain {
    entries: Vec<(&'static str, bool, bool)>,
    gate: ChainGate,
}

impl FakeChain {
    fn new(entries: &[(&'static str, bool, bool)]) -> Self {
        Self {
            entries: entries.to_vec(),
            gate: ChainGate::Open,
        }
    }

    /// 没有整链总开关的链（take FX 的唯一形态）。
    fn without_master_switch(entries: &[(&'static str, bool, bool)]) -> Self {
        Self {
            entries: entries.to_vec(),
            gate: ChainGate::Unknown,
        }
    }
}

impl FxChain for FakeChain {
    fn count(&self) -> Result<i32, String> {
        Ok(self.entries.len() as i32)
    }
    fn name(&self, index: i32, buffer: &mut [c_char]) -> Result<bool, String> {
        for (slot, byte) in buffer
            .iter_mut()
            .zip(self.entries[index as usize].0.as_bytes())
        {
            *slot = *byte as c_char;
        }
        Ok(true)
    }
    fn enabled(&self, index: i32) -> Result<bool, String> {
        Ok(self.entries[index as usize].1)
    }
    fn offline(&self, index: i32) -> Result<bool, String> {
        Ok(self.entries[index as usize].2)
    }
    fn chain_enabled(&self) -> Result<ChainGate, String> {
        Ok(self.gate)
    }
}

/// 一条轨上找不到本插件的 FX ⇒ 不知道。绝不猜成"活跃"（那会让下面的门失效）也
/// 绝不猜成"旁通"（那会让用户听不到声音）。
#[test]
fn no_matching_fx_is_unknown_not_a_guess() {
    assert_eq!(decide(0, 0, 0, ChainGate::Open), FxBypass::Unknown);
    assert_eq!(decide(0, 1, 0, ChainGate::Closed), FxBypass::Unknown);
    assert_eq!(
        read_chain(&FakeChain::new(&[]), "hifishifter"),
        Ok(ChainReading::unknown(ChainFacts {
            count: 0,
            matching: 0
        }))
    );
}

/// 只要有一个同类实例是启用的，就按活跃处理 —— 同轨两个实例时宿主只会把区域交给
/// 其中一个，"至少有一个在用"是唯一安全的答案。
#[test]
fn one_enabled_instance_keeps_the_renderer_active() {
    assert_eq!(decide(2, 1, 0, ChainGate::Open), FxBypass::Active);
    assert_eq!(decide(1, 1, 0, ChainGate::Open), FxBypass::Active);
}

/// 三种"宿主不会读我们的输出"都必须报旁通。
#[test]
fn every_way_the_host_stops_reading_us_reports_bypass() {
    // 单个 FX 被旁通。
    assert_eq!(decide(1, 0, 0, ChainGate::Open), FxBypass::Bypassed);
    // FX 离线（不加载）。
    assert_eq!(decide(1, 1, 1, ChainGate::Open), FxBypass::Bypassed);
    // 整条 FX 链被关掉。
    assert_eq!(decide(1, 1, 0, ChainGate::Closed), FxBypass::Bypassed);
}

/// **整链总开关"没有读数"不是"关掉"。**
///
/// 【为什么这条是 take FX 那次静音的回归】take 链没有 `I_FXEN` 的对应物，而旧实现
/// 按轨道的形状去读了一个不存在的参数（`B_TAKEFX`）。宿主对**未知**参数一律返回
/// 0.0，于是"整链总开关"读成 0 ⇒ 判旁通 ⇒ `prepare()` 直接返回 ⇒ **一点声音都
/// 没有**，而日志里只有一行 `unknown -> bypassed`。判据必须能表达"这一位不存在"。
#[test]
fn a_chain_without_a_master_switch_never_closes_the_gate() {
    let take = FakeChain::without_master_switch(&[("VST3: HiFiShifter", true, false)]);
    let reading = read_chain(&take, "hifishifter").unwrap();
    assert_eq!(reading.verdict, FxBypass::Active);
    assert_eq!(reading.gate, ChainGate::Unknown);
    // 逐 FX 的读数照旧说话：用户真的旁通了那个 FX，就必须报旁通。
    let bypassed = FakeChain::without_master_switch(&[("VST3: HiFiShifter", false, false)]);
    assert_eq!(
        read_chain(&bypassed, "hifishifter").unwrap().verdict,
        FxBypass::Bypassed
    );
    // 离线同理。
    let offline = FakeChain::without_master_switch(&[("VST3: HiFiShifter", true, true)]);
    assert_eq!(
        read_chain(&offline, "hifishifter").unwrap().verdict,
        FxBypass::Bypassed
    );
}

/// 一条只有**别的**插件的链，与一条同名但离线/旁通的链，判据必须分开：
/// 前者是"我不知道"，后者是"宿主不会读我"。
///
/// 【为什么这条是 take FX 那次故障的回归】take 链上本插件之前，最容易被写成
/// "读轨道链"或"读不到就当活跃"。两者都会让旁通门在 take FX 上失效，而现象
/// 与本次报障完全一致（旁通了还在渲染）。
#[test]
fn a_chain_without_our_class_name_never_borrows_a_verdict() {
    let other = FakeChain::new(&[("VST3: Someone Else", true, false)]);
    assert_eq!(
        read_chain(&other, "hifishifter").unwrap().verdict,
        FxBypass::Unknown
    );
    let empty = FakeChain::new(&[]);
    assert_eq!(
        read_chain(&empty, "hifishifter").unwrap().verdict,
        FxBypass::Unknown
    );
    let bypassed = FakeChain::new(&[("VST3: HiFiShifter", false, false)]);
    assert_eq!(
        read_chain(&bypassed, "hifishifter").unwrap().verdict,
        FxBypass::Bypassed
    );
    let active = FakeChain::new(&[("VST3: HiFiShifter", true, false)]);
    assert_eq!(
        read_chain(&active, "hifishifter").unwrap().verdict,
        FxBypass::Active
    );
}

/// 两条链的**同一条**判定：只要本插件在链上，整链总开关就说话。
///
/// 【为什么值得单测】`chain_enabled` 是唯一一个"每个 FX 都正常、但整条链被关掉"
/// 的读数。它错了，用户会在 FX 链窗口里关掉整条链、插件照旧跑满 CPU。
#[test]
fn the_chain_toggle_closes_the_gate_even_when_every_fx_is_enabled() {
    let mut chain = FakeChain::new(&[("VST3: HiFiShifter", true, false)]);
    chain.gate = ChainGate::Closed;
    assert_eq!(
        read_chain(&chain, "hifishifter").unwrap().verdict,
        FxBypass::Bypassed
    );
}

/// `probe` 只回答"我在不在里面"，不读 enabled/offline。
#[test]
fn the_placement_probe_counts_matches_only() {
    let chain = FakeChain::new(&[
        ("VST3: HiFiShifter", false, true),
        ("VST3: Other", true, false),
        ("VST3: HiFiShifter (mono)", true, false),
    ]);
    assert_eq!(
        probe(&chain, "hifishifter"),
        Ok(ChainFacts {
            count: 3,
            matching: 2
        })
    );
    assert_eq!(
        probe(&FakeChain::new(&[]), "hifishifter"),
        Ok(ChainFacts {
            count: 0,
            matching: 0
        })
    );
}

/// 诊断行必须把"凭什么"写全：结论、匹配数/总数、启用数、离线数、整链开关。
///
/// 【为什么值得钉住字符串】它是排查"没声音"时唯一的一手证据；把 `gate=unknown`
/// 写成 `gate=open` 会让下一个人以为宿主明确说了"链是通的"。
#[test]
fn the_reading_names_the_fact_that_decided_it() {
    let take = FakeChain::without_master_switch(&[("VST3: HiFiShifter", true, false)]);
    assert_eq!(
        read_chain(&take, "hifishifter").unwrap().summary(),
        "found=1/1 enabled=1 offline=0 gate=unknown"
    );
    let mixed = FakeChain::new(&[
        ("VST3: HiFiShifter", true, false),
        ("VST3: Other", true, false),
    ]);
    assert_eq!(
        read_chain(&mixed, "hifishifter").unwrap().summary(),
        "found=1/2 enabled=1 offline=0 gate=open"
    );
    assert_eq!(ChainGate::Open.as_str(), "open");
    assert_eq!(ChainGate::Closed.as_str(), "closed");
    assert_eq!(ChainGate::Unknown.as_str(), "unknown");
    assert!(!ChainGate::Unknown.is_closed());
    assert!(ChainGate::Closed.is_closed());
}

/// `FxBypass` 的编码是**跨线程契约**：写侧（`sample_host_bypass`）与读侧
/// （`prepare` / 后台作业的门）必须对同一个字节给出同一个结论。默认值 0
/// 必须是 `Unknown` —— 那是"照改动前渲染"的唯一保证。
#[test]
fn the_bypass_encoding_never_turns_unknown_into_a_verdict() {
    assert_eq!(FxBypass::decode(0), FxBypass::Unknown);
    assert_eq!(FxBypass::decode(1), FxBypass::Active);
    assert_eq!(FxBypass::decode(2), FxBypass::Bypassed);
    // 任何未来可能出现的值都必须落回"未知"，不得被当成"活跃"或"旁通"。
    for raw in [3_u8, 7, 200, 255] {
        assert_eq!(FxBypass::decode(raw), FxBypass::Unknown, "raw={raw}");
    }
    // 往返：三态各自编码再解码必须回到自己。
    for state in [FxBypass::Unknown, FxBypass::Active, FxBypass::Bypassed] {
        assert_eq!(FxBypass::decode(state.encode()), state);
    }
    // 只有"确定旁通"能挡住渲染。
    assert!(FxBypass::decode(2).is_bypassed());
    assert!(!FxBypass::decode(0).is_bypassed());
    assert!(!FxBypass::decode(1).is_bypassed());
}

/// **合成判据：只有全部实例都确定被旁通，才算这份工程不会出声。**
///
/// 【为什么这条必须单测】它是"跳过整次合成"的唯一门。判宽了（把 Unknown 当旁通）
/// 会让读不出读数的宿主静音；判窄了（要求任意一个就算）会让"轨 1 旁通、轨 2 正常"
/// 的工程永远不渲染。两个方向都是用户直接可感知的故障。
#[test]
fn only_an_unanimous_bypass_skips_the_render() {
    use FxBypass::{Active, Bypassed, Unknown};
    assert_eq!(combine(&[]), Unknown, "没有实例 ⇒ 无从判断");
    assert_eq!(combine(&[Bypassed]), Bypassed);
    assert_eq!(combine(&[Bypassed, Bypassed]), Bypassed);
    // 只要有一个还在用，就必须渲染。
    assert_eq!(combine(&[Bypassed, Active]), Active);
    assert_eq!(combine(&[Active]), Active);
    // 读不出来必须按改动前的行为：不得被别人的结论带着一起跳过。
    assert_eq!(combine(&[Bypassed, Unknown]), Unknown);
    assert_eq!(combine(&[Unknown]), Unknown);
    assert_eq!(combine(&[Unknown, Active]), Active);
    // 只有 `Bypassed` 能挡住渲染。
    assert!(combine(&[Bypassed, Bypassed]).is_bypassed());
    assert!(!combine(&[Bypassed, Unknown]).is_bypassed());
    assert!(!combine(&[Bypassed, Active]).is_bypassed());
}

/// 三态的编码是诊断契约的一部分：改字面量等于改日志与诊断包的读法。
#[test]
fn the_state_names_are_stable() {
    assert_eq!(FxBypass::Active.as_str(), "active");
    assert_eq!(FxBypass::Bypassed.as_str(), "bypassed");
    assert_eq!(FxBypass::Unknown.as_str(), "unknown");
    assert!(FxBypass::Bypassed.is_bypassed());
    assert!(!FxBypass::Unknown.is_bypassed());
    assert!(!FxBypass::Active.is_bypassed());
}
