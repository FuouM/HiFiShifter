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

/// Only the take chain holds this plugin => take FX (the main fixed path).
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

/// Only the track chain holds this plugin => track FX (the pre-change shape, must be preserved).
#[test]
fn a_track_chain_match_alone_is_track_fx() {
    let resolved = resolve(&probe(None, Some((10, 1))), &[(0.0, 4.0)]);
    assert_eq!(resolved, HostPlacement::TrackFx { track: 10 });
}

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

/// Both have it but a region falls outside the item => fall back to track FX. Safety boundary:
/// misjudging a track instance as take FX leaves the track manifest with a single take, while the
/// opposite only restores today's conservative behavior.
#[test]
fn an_ambiguous_probe_never_takes_the_take_side_without_evidence() {
    let both = probe(Some((10, 20, 30, 1, Some((2.0, 6.0)))), Some((10, 1)));
    // One region falls outside the item.
    assert_eq!(
        resolve(&both, &[(2.0, 4.0), (6.5, 8.0)]),
        HostPlacement::TrackFx { track: 10 }
    );
    // No region => no evidence.
    assert_eq!(resolve(&both, &[]), HostPlacement::TrackFx { track: 10 });
    // Item range unreadable => no evidence.
    let unknown_span = probe(Some((10, 20, 30, 1, None)), Some((10, 1)));
    assert_eq!(
        resolve(&unknown_span, &[(2.0, 4.0)]),
        HostPlacement::TrackFx { track: 10 }
    );
}

/// Neither chain holds this plugin => `Unbound` (behavior identical to before the change).
#[test]
fn no_match_anywhere_is_unbound() {
    assert_eq!(
        resolve(&PlacementProbe::default(), &[(0.0, 1.0)]),
        HostPlacement::Unbound
    );
    // A chain present without this plugin (others occupy it) also counts as "none".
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

/// The diagnostic summary must state which chain has how many FXs and how many are this plugin.
#[test]
fn the_probe_summary_names_both_chains() {
    let both = probe(Some((10, 20, 30, 2, Some((0.0, 4.0)))), Some((10, 1)));
    assert_eq!(both.chains_summary(), "track=1/1 take=2/2");
    assert!(both.ambiguous());
    let summary = PlacementProbe::default().chains_summary();
    assert_eq!(summary, "track=n/a take=n/a");
}
