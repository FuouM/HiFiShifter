use super::*;
use crate::formant_morph::lpc::poles_to_coeffs;

const SR: f32 = 12_000.0;

/// 用已知极点构造 LPC 系数（分析约定 a[0]=1：z 多项式升幂去尾反序）。
///
/// 注意：A(z) = Π(1 − p_k·z⁻¹) = z⁻ⁿ·P(z)，因此 a_k = c_{n−k}，
/// **不能**再做任何归一化（会改变根的位置）。
fn coeffs_from(pairs: &[Pole]) -> Vec<f32> {
    let mono = poles_to_coeffs(pairs, &[], SR);
    mono[..mono.len() - 1].iter().rev().copied().collect()
}

fn pole(freq: f32, bw: f32) -> Pole {
    Pole {
        freq_hz: freq,
        bandwidth_hz: bw,
        radius: (-(std::f32::consts::PI * bw) / SR).exp(),
    }
}

fn fp(pairs: Vec<Pole>) -> FramePoles {
    FramePoles {
        pairs,
        real_roots: vec![],
    }
}

#[test]
fn select_picks_expected_formants() {
    // 低频宽极点（模拟 F0 区，带宽超标被剔除）+ 三元音极点
    let pairs = vec![
        pole(300.0, 700.0),  // 带宽超标 → 剔除
        pole(800.0, 80.0),   // → F1
        pole(1_200.0, 80.0), // → F2
        pole(2_600.0, 200.0),
    ];
    let coeffs = coeffs_from(&pairs);
    let cand = select_f1_f2(&fp(pairs), &coeffs, SR, 0.1).expect("应选出候选");
    assert!(
        (cand.f1.freq_hz - 800.0).abs() < 1.0,
        "got {}",
        cand.f1.freq_hz
    );
    assert!(
        (cand.f2.freq_hz - 1_200.0).abs() < 1.0,
        "got {}",
        cand.f2.freq_hz
    );
}

#[test]
fn select_rejects_harmonic_like_poles() {
    // F1 区间内唯一候选带宽 900 Hz（超出 500 上限）→ F1 无合格候选 → None
    let pairs = vec![pole(400.0, 900.0), pole(1_500.0, 80.0)];
    let coeffs = coeffs_from(&pairs);
    assert!(
        select_f1_f2(&fp(pairs), &coeffs, SR, 0.1).is_none(),
        "F1 带宽超标必须拒绝"
    );
}

#[test]
fn select_requires_f2_above_f1_plus_gap() {
    // F1=700、F2 候选=850：间距 150 < 200 → F2 被拒 → None
    let pairs = vec![pole(700.0, 80.0), pole(850.0, 80.0)];
    let coeffs = coeffs_from(&pairs);
    assert!(
        select_f1_f2(&fp(pairs), &coeffs, SR, 0.1).is_none(),
        "F2−F1 不足最小间距必须拒绝"
    );
    // 同样极点但 F2 合规（1500）：应选出 700/1500
    let pairs2 = vec![pole(700.0, 80.0), pole(1_500.0, 80.0)];
    let coeffs2 = coeffs_from(&pairs2);
    let cand = select_f1_f2(&fp(pairs2), &coeffs2, SR, 0.1).expect("合规组合应选出");
    assert!((cand.f1.freq_hz - 700.0).abs() < 1.0);
    assert!((cand.f2.freq_hz - 1_500.0).abs() < 1.0);
}

#[test]
fn extract_bridges_unvoiced_frames() {
    let mk = |f1: f32, f2: f32| {
        Some(FormantCandidate {
            f1: pole(f1, 80.0),
            f2: pole(f2, 80.0),
            residual_ratio: 0.1,
        })
    };
    let cands = vec![mk(800.0, 1_200.0), None, None, mk(780.0, 1_180.0)];
    let tracks = extract_tracks(&cands);
    assert_eq!(tracks.len(), 4);
    assert!((tracks[0].f1_hz - 800.0).abs() < 1e-3);
    assert!((tracks[0].voiced - 1.0).abs() < 1e-6);
    // 桥接：沿用最近有效值，voiced=0
    assert!((tracks[1].f1_hz - 800.0).abs() < 1e-3);
    assert!((tracks[1].voiced - 0.0).abs() < 1e-6);
    assert!((tracks[3].voiced - 1.0).abs() < 1e-6);
    // 开头未检出：用首个有效值回填
    let cands2 = vec![None, mk(800.0, 1_200.0)];
    let tracks2 = extract_tracks(&cands2);
    assert!((tracks2[0].f1_hz - 800.0).abs() < 1e-3);
    assert!((tracks2[0].voiced - 0.0).abs() < 1e-6);
}

#[test]
fn smooth_kills_octave_jump() {
    let mut tracks: Vec<TrackPoint> = [800.0, 800.0, 1_600.0, 800.0, 800.0]
        .iter()
        .map(|&f1| TrackPoint {
            f1_hz: f1,
            f2_hz: 1_200.0,
            voiced: 1.0,
        })
        .collect();
    smooth_tracks(&mut tracks);
    for t in &tracks {
        assert!(
            (t.f1_hz - 800.0).abs() / 800.0 < MAX_RATE_PER_FRAME,
            "中值+限速后不允许残留倍频程跳变，got {}",
            t.f1_hz
        );
    }
}

#[test]
fn smooth_limits_continuous_drift() {
    // 每帧 +20%（超限）的连续漂移：限速后每帧增量 ≤ 15%
    let mut tracks: Vec<TrackPoint> = (0..8)
        .map(|i| TrackPoint {
            f1_hz: 500.0 * 1.2_f32.powi(i),
            f2_hz: 1_200.0,
            voiced: 1.0,
        })
        .collect();
    smooth_tracks(&mut tracks);
    for w in tracks.windows(2) {
        let ratio = w[1].f1_hz / w[0].f1_hz;
        assert!(
            (ratio - 1.0).abs() <= MAX_RATE_PER_FRAME + 1.0e-4,
            "帧间变化超限: {ratio}"
        );
    }
}

#[test]
fn interpolate_is_linear_between_frames() {
    let tracks = vec![
        TrackPoint {
            f1_hz: 400.0,
            f2_hz: 1_000.0,
            voiced: 1.0,
        },
        TrackPoint {
            f1_hz: 600.0,
            f2_hz: 2_000.0,
            voiced: 1.0,
        },
    ];
    let mid = interpolate_at(&tracks, 0.5).unwrap();
    assert!((mid.f1_hz - 500.0).abs() < 1e-4);
    assert!((mid.f2_hz - 1_500.0).abs() < 1e-4);
    assert!(interpolate_at(&tracks, -1.0).unwrap().f1_hz - 400.0 < 1e-4);
    assert!(interpolate_at(&tracks, 5.0).unwrap().f1_hz - 600.0 < 1e-4);
}
