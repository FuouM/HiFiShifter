//! The import channel policy, replayed by the TypeScript port (stage E6): fake-stereo
//! detection (`stereo_detect`) and the policy over it (`channel_policy`), on the synthetic WAVs
//! of `fixtures/ts-port/channel/` (written by `make_inputs.py`).
//!
//! The script covers option normalization and signatures, verdicts per region (16 / 24 / 32-bit
//! int, float, extensible, a LIST chunk, three channels, mono, empty, a burst that sampling
//! misses, regions past the end or empty, tight tolerances and window counts), the 8-bit file
//! hound refuses (decoded as a container: seek sampling, and the sequential pass under a short
//! budget), the grouped scan and its resolutions under every mode, and the policy on takes.
//!
//! Each step records plain JSON (u64 values as strings). The TS test
//! (`frontend/src/tsBackend/kernel/channelPolicy.parity.test.ts`) replays the script and must
//! produce the same values; it stands in for Symphonia with an 8-bit WAV decoder.
//!
//! Regenerate after an intended change with
//! `HFS_UPDATE_TS_PORT_FIXTURES=1 cargo test -p hifishifter-kernel --test ts_port_channel_policy`.

mod ts_port_support;

use hifishifter_kernel::channel_decision::ChannelDecisionRecord;
use hifishifter_kernel::channel_policy::{
    apply_policy_to_clips, precompute_decisions_grouped, scan_sources_grouped_with_opts,
    ChannelResolution, ScanRequest,
};
use hifishifter_kernel::config::{
    channel_policy_test_guard, set_channel_import_policy, ChannelImportPolicy,
};
use hifishifter_kernel::stereo_detect::{
    quantize_region, verdict_for_regions_detailed, ChannelVerdict, DetectOptions, VerdictDetail,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use ts_port_support::{check_fixture, fixtures_dir, seed};

fn file(name: &str) -> PathBuf {
    fixtures_dir().join("ts-port/channel").join(name)
}

/// A number from the script: finite, or "NaN" / "inf" / "-inf".
fn num(v: &Value) -> f64 {
    match v.as_str() {
        Some("NaN") => f64::NAN,
        Some("inf") => f64::INFINITY,
        Some("-inf") => f64::NEG_INFINITY,
        _ => v.as_f64().unwrap(),
    }
}

fn opts(v: &Value) -> DetectOptions {
    let d = DetectOptions::default();
    let get = |k: &str, dflt: f64| v.get(k).map(num).unwrap_or(dflt);
    DetectOptions {
        window_sec: get("windowSec", d.window_sec),
        window_count: v
            .get("windowCount")
            .map(|n| n.as_u64().unwrap() as usize)
            .unwrap_or(d.window_count),
        tolerance: get("tolerance", d.tolerance as f64) as f32,
        container_budget_sec: get("containerBudgetSec", d.container_budget_sec),
    }
}

fn policy(v: &Value) -> ChannelImportPolicy {
    let mut p = ChannelImportPolicy::default();
    if let Some(m) = v.get("mode") {
        p.mode = m.as_str().unwrap().to_string();
    }
    if let Some(t) = v.get("monoTargetMode") {
        p.mono_target_mode = t.as_i64().unwrap() as i32;
    }
    if let Some(c) = v.get("windowCount") {
        p.window_count = c.as_u64().unwrap() as usize;
    }
    if let Some(t) = v.get("tolerance") {
        p.tolerance = num(t) as f32;
    }
    p
}

fn region(v: &Value) -> Option<(f64, f64)> {
    v.as_array().map(|a| (num(&a[0]), num(&a[1])))
}

fn verdict_name(v: ChannelVerdict) -> &'static str {
    match v {
        ChannelVerdict::Mono => "mono",
        ChannelVerdict::TrueStereo => "true_stereo",
        ChannelVerdict::FakeStereo => "fake_stereo",
        ChannelVerdict::Unknown => "unknown",
    }
}

fn detail(d: &VerdictDetail) -> Value {
    json!([
        verdict_name(d.verdict),
        d.frames_compared,
        d.violating_frames,
        d.max_abs_diff as f64
    ])
}

fn record(r: &Option<ChannelDecisionRecord>) -> Value {
    match r {
        None => Value::Null,
        Some(r) => json!([
            r.origin,
            r.verdict,
            r.chosen_mode,
            r.fingerprint.map(|f| f.to_string()),
            r.policy_sig.to_string(),
            r.region_q,
        ]),
    }
}

fn resolution(r: &ChannelResolution) -> Value {
    json!({"mode": r.mode, "record": record(&r.record)})
}

fn script() -> Vec<Value> {
    let verdicts = |f: &str, regions: Value, o: Value| json!({"op": "verdicts", "file": f, "regions": regions, "opts": o});
    let all = json!([
        null,
        [0.1, 0.2],
        [0.3, 0.5],
        [5.9, 7.0],
        [-1.0, 0.5],
        [0.5, 0.4],
        [0.0, 0.0]
    ]);
    let req = |f: Value, ch: Value, r: Value| json!({"file": f, "channels": ch, "region": r});
    let requests = json!([
        req(json!("fake16.wav"), json!(2), json!(null)),
        req(json!("fake16.wav"), json!(null), json!([0.1, 0.4])),
        req(json!("fake16.wav"), json!(0), json!([0.1, 0.4])),
        req(json!("true16.wav"), json!(null), json!(null)),
        req(json!("mono16.wav"), json!(null), json!(null)),
        req(json!("mono16.wav"), json!(1), json!(null)),
        req(json!(null), json!(2), json!(null)),
        req(json!("missing.wav"), json!(null), json!(null)),
        req(json!("missing.wav"), json!(2), json!(null)),
        req(json!("burst16.wav"), json!(2), json!(null)),
        req(json!("burst16.wav"), json!(2), json!([0.3, 0.5])),
        req(json!("burst16.wav"), json!(2), json!([0.0, 0.0])),
        req(json!("burst16.wav"), json!(2), json!(null)),
        req(json!("fake8.wav"), json!(null), json!(null)),
    ]);
    let grouped = |p: Value| json!({"op": "grouped", "requests": requests.clone(), "policy": p});
    let take = |f: Value, s: f64, e: f64, ch: Value, fp: Value, mode: i32| json!({"file": f, "start": s, "end": e, "channels": ch, "fingerprint": fp, "mode": mode});
    let takes = json!([
        take(
            json!("fake16.wav"),
            0.0,
            1.0,
            json!(2),
            json!("12345678901234567890"),
            0
        ),
        take(json!("true16.wav"), 0.2, 0.6, json!(null), json!(null), 0),
        take(json!("fake16.wav"), 0.5, 0.5, json!(null), json!(null), 1),
        take(json!("mono16.wav"), 0.0, 1.0, json!(1), json!(null), 0),
        take(json!(null), 0.0, 1.0, json!(null), json!(null), 0),
        take(json!("missing.wav"), 0.0, 1.0, json!(null), json!(null), 0),
        take(json!("burst16.wav"), 0.0, 6.0, json!(2), json!(null), 2),
    ]);
    let policy_takes = |p: Value| json!({"op": "takes", "policy": p, "takes": takes.clone()});
    vec![
        json!({"op": "sig", "opts": {}}),
        json!({"op": "sig", "opts": {"windowSec": 0.01, "windowCount": 300, "tolerance": 2.0, "containerBudgetSec": 1e9}}),
        json!({"op": "sig", "opts": {"windowSec": "NaN", "windowCount": 0, "tolerance": "inf", "containerBudgetSec": "-inf"}}),
        json!({"op": "sig", "opts": {"windowSec": 0.3, "tolerance": 0.001, "containerBudgetSec": 30.0}}),
        json!({"op": "quantize", "regions": [null, [0.0005, 1.2345], [-0.0005, -2.5e-3], ["NaN", "inf"]]}),
        verdicts("fake16.wav", all.clone(), json!({})),
        verdicts("true16.wav", all.clone(), json!({})),
        verdicts("near24.wav", json!([null]), json!({})),
        verdicts("near24.wav", json!([null]), json!({"tolerance": 0.001})),
        verdicts("burst16.wav", all.clone(), json!({})),
        verdicts(
            "burst16.wav",
            json!([null, [0.3, 0.5]]),
            json!({"windowCount": 0}),
        ),
        verdicts("burst16.wav", json!([null]), json!({"windowCount": 1})),
        verdicts(
            "burst16.wav",
            json!([null]),
            json!({"windowSec": 0.01, "windowCount": 256}),
        ),
        verdicts(
            "burst16.wav",
            json!([[0.0, 0.0625]]),
            json!({"windowSec": 0.01, "windowCount": 256}),
        ),
        verdicts("fake32.wav", json!([null, [0.25, 0.75]]), json!({})),
        verdicts("truef32.wav", json!([null]), json!({"tolerance": 0.0})),
        verdicts("truef32.wav", json!([null]), json!({"tolerance": 1.0})),
        verdicts("badf16.wav", json!([null]), json!({})),
        verdicts("mono16.wav", json!([null]), json!({})),
        verdicts("three16.wav", json!([null]), json!({})),
        verdicts("ext24.wav", json!([null]), json!({})),
        verdicts("list16.wav", json!([null]), json!({})),
        verdicts("empty16.wav", json!([null]), json!({})),
        verdicts("missing.wav", json!([null]), json!({})),
        verdicts("fake8.wav", json!([null, [0.2, 0.9]]), json!({})),
        verdicts(
            "fake8.wav",
            json!([null]),
            json!({"containerBudgetSec": 0.5}),
        ),
        verdicts("fake8.wav", json!([null]), json!({"windowCount": 0})),
        verdicts("mono8.wav", json!([null]), json!({})),
        json!({"op": "scan", "requests": requests.clone(), "opts": {}}),
        json!({"op": "scan", "requests": requests.clone(), "opts": {"windowCount": 0}}),
        grouped(json!({})),
        grouped(json!({"mode": "alwaysMono", "monoTargetMode": 3})),
        grouped(json!({"mode": "off"})),
        grouped(json!({"mode": "bogus", "monoTargetMode": 9, "windowCount": 0})),
        policy_takes(json!({})),
        policy_takes(json!({"mode": "alwaysMono", "monoTargetMode": 4})),
        policy_takes(json!({"mode": "off"})),
        policy_takes(json!({"tolerance": "NaN", "windowCount": 0})),
    ]
}

fn requests(v: &Value) -> Vec<(Option<PathBuf>, Option<u16>, Option<(f64, f64)>)> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["file"].as_str().map(file),
                r["channels"].as_u64().map(|c| c as u16),
                region(&r["region"]),
            )
        })
        .collect()
}

fn run(op: &Value) -> Value {
    match op["op"].as_str().unwrap() {
        "sig" => {
            let o = opts(&op["opts"]);
            let n = o.normalized();
            json!({
                "sig": o.signature().to_string(),
                "normalized": [n.window_sec, n.window_count, n.tolerance as f64, n.container_budget_sec],
            })
        }
        "quantize" => {
            let regions: Vec<Value> = op["regions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| json!(quantize_region(region(r))))
                .collect();
            json!(regions)
        }
        "verdicts" => {
            let regions: Vec<Option<(f64, f64)>> = op["regions"]
                .as_array()
                .unwrap()
                .iter()
                .map(region)
                .collect();
            let details = verdict_for_regions_detailed(
                &file(op["file"].as_str().unwrap()),
                &regions,
                &opts(&op["opts"]),
            );
            json!(details.iter().map(detail).collect::<Vec<_>>())
        }
        "scan" => {
            let owned = requests(&op["requests"]);
            let reqs: Vec<ScanRequest<'_>> = owned
                .iter()
                .map(|(p, c, r)| ScanRequest {
                    source_path: p.as_deref(),
                    source_channels: *c,
                    region: *r,
                })
                .collect();
            let outcomes = scan_sources_grouped_with_opts(
                &reqs,
                &ChannelImportPolicy::default(),
                &opts(&op["opts"]),
            );
            json!(outcomes.iter().map(|o| o.as_str()).collect::<Vec<_>>())
        }
        "grouped" => {
            let owned = requests(&op["requests"]);
            let reqs: Vec<ScanRequest<'_>> = owned
                .iter()
                .map(|(p, c, r)| ScanRequest {
                    source_path: p.as_deref(),
                    source_channels: *c,
                    region: *r,
                })
                .collect();
            let resolutions = precompute_decisions_grouped(&reqs, &policy(&op["policy"]));
            json!(resolutions.iter().map(resolution).collect::<Vec<_>>())
        }
        "takes" => {
            let _guard = channel_policy_test_guard();
            set_channel_import_policy(&policy(&op["policy"]));
            let template = seed().clips[0].takes[0].clone();
            let mut clip = seed().clips[0].clone();
            clip.takes = op["takes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| {
                    let mut take = template.clone();
                    take.source_path = t["file"]
                        .as_str()
                        .map(|f| file(f).to_string_lossy().to_string());
                    take.source_start_sec = num(&t["start"]);
                    take.source_end_sec = num(&t["end"]);
                    take.source_channels = t["channels"].as_u64().map(|c| c as u16);
                    take.source_file_fingerprint =
                        t["fingerprint"].as_str().map(|f| f.parse().unwrap());
                    take.channel_mode = t["mode"].as_i64().unwrap() as i32;
                    take.channel_decision = None;
                    take
                })
                .collect();
            let changed = apply_policy_to_clips(std::slice::from_mut(&mut clip));
            set_channel_import_policy(&ChannelImportPolicy::default());
            json!({
                "changed": changed,
                "takes": clip
                    .takes
                    .iter()
                    .map(|t| json!([t.channel_mode, record(&t.channel_decision)]))
                    .collect::<Vec<_>>(),
            })
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn channel_policy_matches_the_ts_port_fixture() {
    let script = script();
    let trace: Vec<Value> = script.iter().map(run).collect();
    check_fixture(
        "channel-policy.json",
        &json!({"script": script, "trace": trace}),
    );
}
