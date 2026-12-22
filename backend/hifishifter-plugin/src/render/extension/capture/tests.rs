use super::*;
use crate::render::click::{ClickClass, ClickReport};
use std::time::{Duration, Instant};

fn report(class: ClickClass, blamed: bool, severity: f32, body: &str) -> ClickReport {
    ClickReport {
        class,
        blamed,
        severity,
        body: body.to_owned(),
    }
}

/// Readings of one class in a window merge into one line and keep the strongest entry.
#[test]
fn a_window_of_readings_collapses_into_one_line_that_keeps_the_worst() {
    let mut readout = ClickReadout::default();
    let start = Instant::now();
    for index in 0..40 {
        readout.push(
            report(
                ClickClass::Envelope,
                false,
                1.0 + index as f32,
                &format!("ratio={:.3} block={index} at=1.000s", 0.5 + index as f32),
            ),
            start,
        );
    }
    assert!(
        readout
            .flush_due(start + Duration::from_millis(10))
            .is_empty(),
        "窗口没到就不许输出"
    );
    let lines = readout.flush_due(start + CLICK_READOUT_WINDOW + Duration::from_millis(1));
    assert_eq!(lines.len(), 1, "同类必须合并成一行：{lines:?}");
    let (level, line) = &lines[0];
    assert_eq!(*level, log::Level::Debug, "只是读数：不许进 WARN");
    assert!(line.contains("x40"), "必须报出一共几条：{line}");
    assert!(
        line.contains("block=39"),
        "必须留下最强那一条的完整读数（含位置）：{line}"
    );
}

/// The attributable half goes to WARN and settles earlier: the evidence must answer "at which
/// second".
#[test]
fn an_attributable_reading_is_warned_and_closed_sooner() {
    assert!(
        CLICK_BLAME_WINDOW < CLICK_READOUT_WINDOW,
        "证据的窗口必须比读数短：证据的价值随位置精度衰减"
    );
    // Continuous evidence: the bucket settles at the 1 s window (not the 5 s reading window).
    let mut readout = ClickReadout::default();
    let start = Instant::now();
    let last = CLICK_BLAME_WINDOW - Duration::from_millis(10);
    readout.push(
        report(
            ClickClass::Step,
            true,
            0.8,
            "block=7 at=2.500s uncovered=96",
        ),
        start,
    );
    readout.push(
        report(
            ClickClass::Step,
            true,
            0.8,
            "block=8 at=2.520s uncovered=96",
        ),
        start + last,
    );
    assert!(
        readout
            .flush_due(start + CLICK_BLAME_WINDOW - Duration::from_millis(50))
            .is_empty(),
        "窗口没到、也还没安静下来，不许输出"
    );
    let lines = readout.flush_due(start + CLICK_BLAME_WINDOW + Duration::from_millis(1));
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].0, log::Level::Warn);
    assert!(lines[0].1.contains("uncovered=96"), "{}", lines[0].1);
}

/// A bucket is flushed once events stop (else the last entry of a render vanishes with the
/// session).
#[test]
fn a_quiet_bucket_is_flushed_before_its_window_ends() {
    let mut readout = ClickReadout::default();
    let start = Instant::now();
    readout.push(
        report(ClickClass::Hole, false, 50.0, "block=3 at=9.000s"),
        start,
    );
    let lines = readout.flush_due(start + CLICK_READOUT_QUIET + Duration::from_millis(1));
    assert_eq!(lines.len(), 1, "安静下来就必须落盘：{lines:?}");
    assert!(lines[0].1.starts_with("[click] hole "), "{}", lines[0].1);
}

/// With a single entry the output must be identical to per-entry printing.
#[test]
fn a_single_reading_keeps_the_historical_line_shape() {
    let mut readout = ClickReadout::default();
    let start = Instant::now();
    readout.push(
        report(
            ClickClass::Switch,
            false,
            0.0,
            "block=2 at=0.000s seam=fade-in",
        ),
        start,
    );
    let lines = readout.flush_due(start + CLICK_READOUT_QUIET + Duration::from_millis(1));
    assert_eq!(lines[0].1, "[click] switch block=2 at=0.000s seam=fade-in");
}

/// Different attribution verdicts get separate buckets: one reading must not lift or suppress
/// another.
#[test]
fn blame_never_leaks_across_the_same_class() {
    let mut readout = ClickReadout::default();
    let start = Instant::now();
    readout.push(report(ClickClass::Envelope, false, 4.0, "a"), start);
    readout.push(report(ClickClass::Envelope, true, 1.0, "b"), start);
    let lines = readout.flush_due(start + CLICK_READOUT_WINDOW + Duration::from_millis(1));
    assert_eq!(lines.len(), 2, "两类各一行：{lines:?}");
    let levels: Vec<log::Level> = lines.iter().map(|(level, _)| *level).collect();
    assert!(levels.contains(&log::Level::Warn));
    assert!(levels.contains(&log::Level::Debug));
}
