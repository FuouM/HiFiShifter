//! Rate-limited logging primitives.
//!
//! Design notes: docs/backend/hifishifter-kernel/log_limiter.md

use crate::sync::MutexExt;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Rate-limit window: at most one output per call site within it.
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(10);

/// Upper bound on keys the dynamic-key limiter tracks at once. Keys come from runtime data, so
/// the table must be bounded; 32 covers several error classes at once, beyond that the
/// stalest key is evicted (see the docs page).
const DYNAMIC_KEY_CAPACITY: usize = 32;

struct RateLimitState {
    last_emit: Option<Instant>,
    suppressed: u64,
}

enum EmitDecision {
    Emit { previously_suppressed: u64 },
    Suppress,
}

type RateLimitMap = HashMap<(&'static str, u32), RateLimitState>;

static RATE_LIMITER: OnceLock<Mutex<RateLimitMap>> = OnceLock::new();

/// Rate-limit table for dynamic string keys (separate from site keys: different lifetime and
/// capacity policy).
static DYNAMIC_RATE_LIMITER: OnceLock<Mutex<HashMap<String, RateLimitState>>> = OnceLock::new();

fn rate_limiter() -> &'static Mutex<RateLimitMap> {
    RATE_LIMITER.get_or_init(|| Mutex::new(HashMap::new()))
}

fn dynamic_rate_limiter() -> &'static Mutex<HashMap<String, RateLimitState>> {
    DYNAMIC_RATE_LIMITER.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Pure rate-limit decision (unit-testable): the first message outside the window passes and
/// settles the previous window's suppressed count; later ones inside the window are suppressed.
fn limited_decision(state: &mut RateLimitState, now: Instant, window: Duration) -> EmitDecision {
    match state.last_emit {
        Some(last) if now.duration_since(last) < window => {
            state.suppressed += 1;
            EmitDecision::Suppress
        }
        _ => {
            let previously_suppressed = std::mem::take(&mut state.suppressed);
            state.last_emit = Some(now);
            EmitDecision::Emit {
                previously_suppressed,
            }
        }
    }
}

fn short_source(file: &str) -> &str {
    file.rsplit(['/', '\\']).next().unwrap_or(file)
}

fn level_filter_of(level: log::Level) -> log::LevelFilter {
    match level {
        log::Level::Error => log::LevelFilter::Error,
        log::Level::Warn => log::LevelFilter::Warn,
        log::Level::Info => log::LevelFilter::Info,
        log::Level::Debug => log::LevelFilter::Debug,
        log::Level::Trace => log::LevelFilter::Trace,
    }
}

/// Rate-limited output entry. When the level is filtered out nothing is counted (nothing was
/// really suppressed).
pub fn emit_limited(
    level: log::Level,
    file: &'static str,
    line: u32,
    args: std::fmt::Arguments<'_>,
) {
    let filter = level_filter_of(level);
    if filter > log::STATIC_MAX_LEVEL || filter > log::max_level() {
        return;
    }

    let decision = {
        let mut map = rate_limiter().lock_or_recover();
        let state = map.entry((file, line)).or_insert_with(|| RateLimitState {
            last_emit: None,
            suppressed: 0,
        });
        limited_decision(state, Instant::now(), RATE_LIMIT_WINDOW)
    };

    if let EmitDecision::Emit {
        previously_suppressed,
    } = decision
    {
        if previously_suppressed > 0 {
            log::log!(
                level,
                "[throttled] {}:{line} — {previously_suppressed} message(s) suppressed",
                short_source(file),
            );
        }
        log::log!(level, "{args}");
    }
}

/// Output entry rate limited by a dynamic string key (e.g. `"invoke_failed:method"`), so each
/// error class is limited separately. The key set is bounded, see
/// [`DYNAMIC_KEY_CAPACITY`]; why it exists instead of `(file, line)` is on the docs page.
pub fn emit_limited_key(level: log::Level, key: &str, args: std::fmt::Arguments<'_>) -> bool {
    let filter = level_filter_of(level);
    if filter > log::STATIC_MAX_LEVEL || filter > log::max_level() {
        return false;
    }

    let now = Instant::now();
    let decision = {
        let mut map = dynamic_rate_limiter().lock_or_recover();
        if !map.contains_key(key) && map.len() >= DYNAMIC_KEY_CAPACITY {
            evict_stalest(&mut map);
        }
        let state = map.entry(key.to_owned()).or_insert_with(|| RateLimitState {
            last_emit: None,
            suppressed: 0,
        });
        limited_decision(state, now, RATE_LIMIT_WINDOW)
    };

    match decision {
        EmitDecision::Emit {
            previously_suppressed,
        } => {
            if previously_suppressed > 0 {
                log::log!(
                    level,
                    "[throttled] {key} — {previously_suppressed} message(s) suppressed",
                );
            }
            log::log!(level, "{args}");
            true
        }
        // Report "not written this time": a caller that dedups on "conclusion changed" must not
        // treat a swallowed message as already written, or a useful transition is lost forever.
        EmitDecision::Suppress => false,
    }
}

/// Lazy rate limiting: decide whether to output first, then build the message.
///
/// Returns `true` when it was really written (same meaning as [`emit_limited_key`]). Rate
/// limiting is only the last safety net, not a performance plan (see the docs page).
pub fn emit_limited_lazy<F>(level: log::Level, key: &str, render: F) -> bool
where
    F: FnOnce() -> String,
{
    let filter = level_filter_of(level);
    if filter > log::STATIC_MAX_LEVEL || filter > log::max_level() {
        return false;
    }
    let now = Instant::now();
    let decision = {
        let mut map = dynamic_rate_limiter().lock_or_recover();
        if !map.contains_key(key) && map.len() >= DYNAMIC_KEY_CAPACITY {
            evict_stalest(&mut map);
        }
        let state = map.entry(key.to_owned()).or_insert_with(|| RateLimitState {
            last_emit: None,
            suppressed: 0,
        });
        limited_decision(state, now, RATE_LIMIT_WINDOW)
    };
    match decision {
        EmitDecision::Emit {
            previously_suppressed,
        } => {
            if previously_suppressed > 0 {
                log::log!(
                    level,
                    "[throttled] {key} — {previously_suppressed} message(s) suppressed",
                );
            }
            // The message is built only when it will really be written (the reason this exists).
            log::log!(level, "{}", render());
            true
        }
        EmitDecision::Suppress => false,
    }
}

static ON_CHANGE: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();

fn on_change_state() -> &'static Mutex<HashMap<String, u64>> {
    ON_CHANGE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Records a state's hash (pure logic, unit-testable). Returns `true` when the state differs
/// from the previous one and should be output.
fn record_change(map: &mut HashMap<String, u64>, key: &str, fingerprint: u64) -> bool {
    match map.get(key) {
        Some(previous) if *previous == fingerprint => false,
        _ => {
            if !map.contains_key(key) && map.len() >= DYNAMIC_KEY_CAPACITY {
                // Same capacity discipline as dynamic-key limiting: runtime keys must be bounded.
                if let Some(stalest) = map.keys().next().cloned() {
                    map.remove(&stalest);
                }
            }
            map.insert(key.to_owned(), fingerprint);
            true
        }
    }
}

/// Edge trigger: prints nothing while the state is unchanged and one line when it changes.
/// Returns `true` when it was really written. This reduces density rather than limiting once
/// more (see the docs page).
pub fn emit_on_change<K, F>(level: log::Level, key: &str, state: K, render: F) -> bool
where
    K: std::hash::Hash,
    F: FnOnce() -> String,
{
    let filter = level_filter_of(level);
    if filter > log::STATIC_MAX_LEVEL || filter > log::max_level() {
        return false;
    }
    let fingerprint = {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut hasher);
        state.hash(&mut hasher);
        hasher.finish()
    };
    let changed = {
        let mut map = on_change_state().lock_or_recover();
        record_change(&mut map, key, fingerprint)
    };
    if !changed {
        return false;
    }
    log::log!(level, "{}", render());
    true
}

fn format_pass_summary(key: &str, pairs: &[(&str, u64)]) -> String {
    let mut line = String::with_capacity(32 + pairs.len() * 16);
    line.push('[');
    line.push_str(key);
    line.push_str("] pass");
    for (name, value) in pairs {
        line.push(' ');
        line.push_str(name);
        line.push('=');
        line.push_str(&value.to_string());
    }
    line
}

/// Summary output of one pass: the same set of counts is not printed twice (deduped on count
/// change, not time; see the docs page). Callers use [`pass_summary!`], not this directly.
pub fn emit_pass_summary(level: log::Level, key: &str, pairs: &[(&str, u64)]) -> bool {
    let filter = level_filter_of(level);
    if filter > log::STATIC_MAX_LEVEL || filter > log::max_level() {
        return false;
    }
    let fingerprint = {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut hasher);
        for (name, value) in pairs {
            name.hash(&mut hasher);
            value.hash(&mut hasher);
        }
        hasher.finish()
    };
    let changed = {
        let mut map = on_change_state().lock_or_recover();
        record_change(&mut map, key, fingerprint)
    };
    if !changed {
        return false;
    }
    let line = format_pass_summary(key, pairs);
    log::log!(level, "{line}");
    true
}

/// Prints a pass summary: `pass_summary!("pitch:emit", built = n, skipped = n);`
///
/// Output looks like `[pitch:emit] pass built=104 skipped=0 missed=2` and the same set of
/// counts prints only once (see [`emit_pass_summary`]). Per-entity detail belongs to the High
/// level / explicit switches; do not use this macro to get around that.
#[macro_export]
macro_rules! pass_summary {
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        $crate::log_limiter::emit_pass_summary(
            log::Level::Debug,
            $key,
            &[$( (stringify!($name), ($value) as u64) ),+],
        )
    }};
}

/// Evicts the dynamic key that has gone longest without output. Called only when the table is full.
fn evict_stalest(map: &mut HashMap<String, RateLimitState>) {
    let Some(key) = map
        .iter()
        .min_by_key(|(_, state)| state.last_emit)
        .map(|(key, _)| key.clone())
    else {
        return;
    };
    map.remove(&key);
}

#[cfg(test)]
mod tests;
