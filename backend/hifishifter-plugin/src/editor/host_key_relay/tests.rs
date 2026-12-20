use super::*;

fn code(name: &str) -> KeyCode {
    KeyCode::parse(name).expect(name)
}

fn bare(name: &str) -> Stroke {
    Stroke {
        code: code(name),
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    }
}

fn playing(playing: bool) -> Option<Reading> {
    Some(Reading { playing })
}

/// Advances probe and observation windows with explicit 20 ms ticks, so tests are deterministic.
fn tick_for(
    arbiter: &mut Arbiter,
    from: Instant,
    millis: u64,
    reading: Option<Reading>,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    let mut step = 20;
    while step <= millis {
        effects.extend(arbiter.tick(from + Duration::from_millis(step), reading));
        step += 20;
    }
    effects
}

fn escaped(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Escape { .. }))
        .count()
}

fn traces(effects: &[Effect]) -> Vec<&'static str> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Trace(trace) => Some(*trace),
            _ => None,
        })
        .collect()
}

/// Invariant: the host moved by itself => latch per key code, never post (otherwise one Space
/// would be handled twice: play then pause).
#[test]
fn a_host_that_handles_the_key_itself_is_never_posted_to() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    let outcome = arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&outcome.effects), 0, "探针期间不得投递");

    // The host starts playing itself: the probe sees the flip.
    let effects = tick_for(&mut arbiter, start, 100, playing(true));
    assert_eq!(escaped(&effects), 0, "宿主已处理 ⇒ 不得投递");
    assert_eq!(traces(&effects), vec!["host-native"]);

    // The same key never takes this path again.
    let later = start + Duration::from_secs(1);
    let outcome = arbiter.on_key(later, "playback.toggle", bare("Space"), playing(true));
    assert_eq!(
        outcome.verdict,
        KeyVerdict::Rejected(RejectReason::HostNative)
    );
    assert!(outcome.effects.is_empty());
}

/// Invariant: the latch is per key code (the host knowing Space says nothing about F2).
#[test]
fn the_host_native_latch_is_per_key() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    tick_for(&mut arbiter, start, 100, playing(true));
    assert_eq!(arbiter.host_native_count(), 1);

    // Another key is still relayed.
    let later = start + Duration::from_secs(1);
    let outcome = arbiter.on_key(later, "playback.stop", bare("Enter"), playing(true));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    let effects = tick_for(&mut arbiter, later, 100, playing(true));
    assert_eq!(escaped(&effects), 1, "没被闩过的键必须照常让路");
}

/// Invariant: the host did not move => post once, then switch to "post at once from now on".
#[test]
fn a_host_that_ignores_the_key_gets_exactly_one_post() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));

    // No post within the 90 ms probe.
    let early = tick_for(&mut arbiter, start, 80, playing(false));
    assert_eq!(escaped(&early), 0, "探针未到期就投递 = 双触发的来源");

    let effects = tick_for(&mut arbiter, start, 100, playing(false));
    assert_eq!(escaped(&effects), 1, "探针到期后必须且只能投一次");

    // Second press: already in Relay mode, post at once.
    let second = start + Duration::from_millis(200);
    let outcome = arbiter.on_key(second, "playback.toggle", bare("Space"), playing(false));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&outcome.effects), 1, "Relay 模式下必须立即投递");
}

/// Invariant: success and timeout leave one log line only and never speak to the user.
#[test]
fn a_silent_success_and_a_silent_timeout() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    tick_for(&mut arbiter, start, 100, playing(false));

    // The host moved: the observation window judges success.
    let success = tick_for(
        &mut arbiter,
        start + Duration::from_millis(100),
        60,
        playing(true),
    );
    assert_eq!(traces(&success), vec!["accepted"]);

    // Again, but the host stays still: one line after the window expires.
    let second = start + Duration::from_secs(1);
    arbiter.on_key(second, "playback.toggle", bare("Space"), playing(true));
    let timeout = tick_for(&mut arbiter, second, 460, playing(true));
    // First timeout: bookkeeping plus escalation (next time this key is injected), log only.
    assert_eq!(traces(&timeout), vec!["no-response", "escalate"]);
    assert_eq!(escaped(&timeout), 0, "观察窗只记账，不再投递");
    assert!(arbiter.prefers_injected(code("Space")));

    // Fail once more: bookkeeping as usual, no repeated escalation.
    let third = start + Duration::from_secs(3);
    arbiter.on_key(third, "playback.toggle", bare("Space"), playing(true));
    let again = tick_for(&mut arbiter, third, 460, playing(true));
    assert_eq!(traces(&again), vec!["no-response"]);
}

/// Invariant: no second key during the probe; accepted during observation (two quick presses are
/// two intents).
#[test]
fn a_second_key_during_the_probe_is_dropped_but_not_during_observation() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));

    let during_probe = arbiter.on_key(
        start + Duration::from_millis(40),
        "playback.toggle",
        bare("Space"),
        playing(false),
    );
    assert_eq!(
        during_probe.verdict,
        KeyVerdict::Rejected(RejectReason::InFlight)
    );
    assert!(during_probe.effects.is_empty());

    // Probe expired: post once and enter observation.
    let posted = tick_for(&mut arbiter, start, 100, playing(false));
    assert_eq!(escaped(&posted), 1);

    // Second press during observation: accepted and posted at once (play / stop).
    let during_observe = arbiter.on_key(
        start + Duration::from_millis(200),
        "playback.toggle",
        bare("Space"),
        playing(false),
    );
    assert_eq!(during_observe.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&during_observe.effects), 1);
}

/// Invariant: bursts are rate limited, without prompting.
#[test]
fn bursts_are_rate_limited_without_nagging() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    tick_for(&mut arbiter, start, 100, playing(false));
    tick_for(&mut arbiter, start, 500, playing(false)); // let the observation finish

    // Less than 60 ms since the last post: rate limited.
    let outcome = arbiter.on_key(
        start + Duration::from_millis(120),
        "playback.toggle",
        bare("Space"),
        playing(false),
    );
    assert_eq!(
        outcome.verdict,
        KeyVerdict::Rejected(RejectReason::RateLimited)
    );
    assert!(outcome.effects.is_empty(), "限流不该顺带提示用户");
}

/// Invariant: without a reading skip the probe, relay once, and never conclude from it.
#[test]
fn a_missing_reading_skips_the_probe_and_stays_silent() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    let outcome = arbiter.on_key(start, "playback.toggle", bare("Space"), None);
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&outcome.effects), 1, "没有读数时直接让一次");

    let effects = tick_for(&mut arbiter, start, 460, None);
    assert_eq!(traces(&effects), Vec::<&str>::new(), "不可验证就无可奉告");
}

/// Invariant: a late reading upgrades the observation to verifiable; baseline = first reading.
#[test]
fn a_late_reading_upgrades_the_observation_window() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), None);
    // A reading appears at 100 ms (baseline = false); then the host moves => success.
    let effects = tick_for(&mut arbiter, start, 100, playing(false));
    assert_eq!(traces(&effects), Vec::<&str>::new());
    let effects = tick_for(
        &mut arbiter,
        start + Duration::from_millis(100),
        200,
        playing(true),
    );
    assert_eq!(traces(&effects), vec!["accepted"]);
}

/// Invariant: PassThrough platforms do not pay for a probe.
#[test]
fn pass_through_platforms_relay_immediately() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::PassThrough);
    let outcome = arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    assert_eq!(escaped(&outcome.effects), 1, "PassThrough 必须立即让路");
}

/// Invariant: Unavailable platforms take the key but do nothing, leaving one log line.
#[test]
fn unavailable_platforms_accept_without_posting_or_speaking() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Unavailable);
    let outcome = arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&outcome.effects), 0, "本平台没有原语，不得假装投递");
    assert_eq!(traces(&outcome.effects), vec!["unavailable"]);

    let unbound = arbiter.on_unbound(start, bare("F2"));
    assert_eq!(unbound.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&unbound.effects), 0);
}

/// Invariant: modified keys are relayed but only via injection; the primitive decides by
/// fidelity (see `windows::escape`), the state machine only decides "should we yield".
#[test]
fn a_modified_stroke_is_relayed_and_left_to_the_primitive() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    let mut stroke = bare("Space");
    stroke.ctrl = true;
    // Entry A: probe first (a chord can also be handled by the host), post after the probe.
    let outcome = arbiter.on_key(start, "playback.toggle", stroke.clone(), playing(false));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    let relayed = tick_for(&mut arbiter, start, 120, playing(false));
    assert_eq!(escaped(&relayed), 1, "探针到期后必须真的投一次");

    // Entry B: an unbound chord is posted directly (later time: the hard gap is 60 ms).
    let later = start + Duration::from_secs(1);
    let unbound = arbiter.on_unbound(later, stroke);
    assert_eq!(unbound.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&unbound.effects), 1);
}

/// Invariant: escalation applies only to the key that failed (a focus loan has a cost).
#[test]
fn escalation_is_scoped_to_the_key_that_failed() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(true));
    // 90 ms probe: the host did not move => relay once (enter observation).
    assert_eq!(
        traces(&tick_for(&mut arbiter, start, 120, playing(true))),
        vec!["relayed"]
    );
    // 400 ms observation expired: the host still did not move => bookkeeping plus escalation.
    let timeout = tick_for(
        &mut arbiter,
        start + Duration::from_millis(120),
        460,
        playing(true),
    );
    assert_eq!(traces(&timeout), vec!["no-response", "escalate"]);
    assert!(arbiter.prefers_injected(code("Space")));
    assert!(
        !arbiter.prefers_injected(code("F2")),
        "别的键不该为这一次失败买单"
    );
}

/// Invariant: an escalation does not vanish right after being recorded. Expiry uses the real
/// clock (120 s) and is expressed by the `ESCALATION_TTL` constant itself.
#[test]
fn an_escalation_survives_the_next_lookup() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(true));
    tick_for(&mut arbiter, start, 120, playing(true));
    tick_for(
        &mut arbiter,
        start + Duration::from_millis(120),
        460,
        playing(true),
    );
    assert!(arbiter.prefers_injected(code("Space")));
    assert!(arbiter.prefers_injected(code("Space")));
}

/// Invariant: unbound keys are posted directly, with no 90 ms probe and no observation window.
#[test]
fn unbound_keys_are_posted_immediately_and_never_probed() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    let outcome = arbiter.on_unbound(start, bare("F2"));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&outcome.effects), 1, "未绑定的键没有双触发风险");
    assert_eq!(traces(&outcome.effects), vec!["relayed-unbound"]);

    // Nothing pending in observation: tick produces no success/timeout conclusion.
    let after = tick_for(&mut arbiter, start, 460, playing(false));
    assert_eq!(traces(&after), Vec::<&str>::new());

    // Two quick presses are two intents; the second is not eaten by probe single flight.
    let second = arbiter.on_unbound(start + Duration::from_millis(120), bare("F2"));
    assert_eq!(second.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&second.effects), 1);
}

/// Invariant: while a probe is in flight an unbound key is neither posted nor counted in the
/// rate window (a post in the probe window would make `tick` record the probe's key as
/// host-native).
#[test]
fn an_unbound_key_yields_while_a_probe_is_in_flight() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    // Entry A starts a probe first (Space, baseline playing=false).
    let probe = arbiter.on_key(start, "transport.playPause", bare("Space"), playing(false));
    assert_eq!(probe.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&probe.effects), 0, "探针期间不投递");

    // Unbound key inside the probe window: rejected as InFlight and not recorded, or the rate
    // limit below would fail.
    let during = arbiter.on_unbound(start + Duration::from_millis(30), bare("F2"));
    assert_eq!(during.verdict, KeyVerdict::Rejected(RejectReason::InFlight));
    assert_eq!(escaped(&during.effects), 0);

    // Probe expired, host did not move: switch to Relay and post Space (observation starts).
    let effects = tick_for(&mut arbiter, start, 120, playing(false));
    assert_eq!(escaped(&effects), 1, "探针到期应转投");

    // An observation window does not block entry B; after the 60 ms gap F2 posts at once, which
    // proves the rejected one was not recorded in the rate window.
    let after = arbiter.on_unbound(start + Duration::from_millis(200), bare("F2"));
    assert_eq!(after.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&after.effects), 1);
}
