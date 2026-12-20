use super::*;

fn probe(
    take: Option<(usize, usize, usize, usize, Option<(f64, f64)>)>,
    track: Option<(usize, usize)>,
) -> PlacementProbe {
    PlacementProbe {
        take: take.map(|(track_id, item, take_id, matching, span)| TakeProbe {
            track: track_id,
            item,
            take: take_id,
            span,
            facts: fx_state::ChainFacts {
                count: matching as i32,
                matching,
            },
        }),
        track: track.map(|(track_id, matching)| TrackProbe {
            track: track_id,
            facts: fx_state::ChainFacts {
                count: matching as i32,
                matching,
            },
        }),
    }
}

/// 只有 take 链里有本插件 ⇒ take FX。这是本轮修复的主路径。
#[test]
fn a_take_chain_match_is_take_fx() {
    let resolved = resolve(&probe(Some((10, 20, 30, 1, Some((0.0, 4.0)))), None), &[]);
    assert_eq!(
        resolved,
        HostPlacement::TakeFx {
            track: 10,
            item: 20,
            take: 30
        }
    );
}

/// 只有轨道链里有本插件 ⇒ 轨道 FX（改动前的形态，必须原样保留）。
#[test]
fn a_track_chain_match_alone_is_track_fx() {
    let resolved = resolve(&probe(None, Some((10, 1))), &[(0.0, 4.0)]);
    assert_eq!(resolved, HostPlacement::TrackFx { track: 10 });
}

/// 两条都有：region 全在 take 的 item 内 ⇒ take FX。
#[test]
fn an_ambiguous_probe_resolves_by_region_containment() {
    let both = probe(Some((10, 20, 30, 1, Some((2.0, 6.0)))), Some((10, 1)));
    assert_eq!(
        resolve(&both, &[(2.0, 4.0), (4.0, 6.0)]),
        HostPlacement::TakeFx {
            track: 10,
            item: 20,
            take: 30
        }
    );
}

/// 两条都有，但 region 有一条落在 item 之外 ⇒ **退回轨道 FX**。
///
/// 【为什么这条是安全边界】把轨道实例误判成 take FX 会让整条轨的清单只剩一条
/// take（用户立刻看不见别的片段）；反过来的代价只是回到今天的保守行为。
#[test]
fn an_ambiguous_probe_never_takes_the_take_side_without_evidence() {
    let both = probe(Some((10, 20, 30, 1, Some((2.0, 6.0)))), Some((10, 1)));
    // 一条 region 落在 item 之外。
    assert_eq!(
        resolve(&both, &[(2.0, 4.0), (6.5, 8.0)]),
        HostPlacement::TrackFx { track: 10 }
    );
    // 没有 region ⇒ 没有证据。
    assert_eq!(resolve(&both, &[]), HostPlacement::TrackFx { track: 10 });
    // 读不到 item 区间 ⇒ 没有证据。
    let unknown_span = probe(Some((10, 20, 30, 1, None)), Some((10, 1)));
    assert_eq!(
        resolve(&unknown_span, &[(2.0, 4.0)]),
        HostPlacement::TrackFx { track: 10 }
    );
}

/// 两条链都没有本插件 ⇒ `Unbound`（行为与改动前完全一致）。
#[test]
fn no_match_anywhere_is_unbound() {
    assert_eq!(
        resolve(&PlacementProbe::default(), &[(0.0, 1.0)]),
        HostPlacement::Unbound
    );
    // 链在、但里面没有本插件（别的插件同样占着链）也必须算"没有"。
    let foreign = PlacementProbe {
        take: Some(TakeProbe {
            track: 10,
            item: 20,
            take: 30,
            span: Some((0.0, 4.0)),
            facts: fx_state::ChainFacts {
                count: 3,
                matching: 0,
            },
        }),
        track: Some(TrackProbe {
            track: 10,
            facts: fx_state::ChainFacts {
                count: 2,
                matching: 0,
            },
        }),
    };
    assert_eq!(resolve(&foreign, &[(0.0, 1.0)]), HostPlacement::Unbound);
}

/// 诊断摘要必须能把"哪条链有几个、其中几个是我"说清楚。
#[test]
fn the_probe_summary_names_both_chains() {
    let both = probe(Some((10, 20, 30, 2, Some((0.0, 4.0)))), Some((10, 1)));
    assert_eq!(both.chains_summary(), "track=1/1 take=2/2");
    assert!(both.ambiguous());
    let summary = PlacementProbe::default().chains_summary();
    assert_eq!(summary, "track=n/a take=n/a");
}
