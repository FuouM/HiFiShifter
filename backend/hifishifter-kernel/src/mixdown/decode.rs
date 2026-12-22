//! Source loading for the mix loop: per-mix decode cache (file entry) and host PCM windows.
//!
//! Design notes: docs/backend/hifishifter-kernel/mixdown/decode.md

use super::host_pcm::host_pcm_hash;
use super::plan::{ActivePlan, ClipPlan};
use super::source::{validate_host_pcm, SourceWindow};
use super::MixContext;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

/// Byte budget of `decoded_sources`, same order as the chunk cache (`renderer/hifigan.rs`).
/// Beyond it new shared sources fall back to use-and-discard; existing entries are not evicted.
const DECODE_CACHE_BUDGET_BYTES: usize = 128 * 1024 * 1024;

/// Normalizes the decode-cache key. Folded only on Windows, where the file systems are
/// case-insensitive and both separators are equivalent; Unix is case-sensitive, so folding
/// there would merge two different files.
#[cfg(windows)]
pub(super) fn decode_cache_key(path: &str) -> String {
    path.replace('/', "\\").to_ascii_lowercase()
}

#[cfg(not(windows))]
pub(super) fn decode_cache_key(path: &str) -> String {
    path.to_string()
}

/// Decode each path once: in the standalone file entry one source file is often used by
/// several clips. Only paths referenced >= 2 times are cached, because cached PCM lives until
/// the end of the mix (peak = sum of shared files, see `audio_utils`: 1 h stereo ~ 1.27 GB),
/// capped at 128 MiB ([`DECODE_CACHE_BUDGET_BYTES`]); single-use files stay use-and-discard.
/// The cache is scoped to this mix, and failures (with error text) are cached too.
pub(super) struct DecodeCache<'p> {
    path_refcounts: HashMap<&'p str, usize>,
    decoded_sources: HashMap<String, Result<(u32, u16, Arc<Vec<f32>>), String>>,
    /// Bytes currently held by the cache (successful entries only); budget exhaustion is
    /// reported once.
    decode_cached_bytes: usize,
    decode_budget_logged: bool,
}

impl<'p> DecodeCache<'p> {
    /// The reference count counts only clips that really decode: the same [`ClipPlan::Active`]
    /// the main loop consumes, so both sides cannot disagree. Host entries never decode.
    pub(super) fn new(plans: &'p [ClipPlan<'_>], file_entry: bool) -> Self {
        let mut path_refcounts: HashMap<&'p str, usize> = HashMap::new();
        if file_entry {
            for plan in plans {
                if let ClipPlan::Active(active) = plan {
                    *path_refcounts
                        .entry(active.decode_key.as_str())
                        .or_insert(0) += 1;
                }
            }
        }
        Self {
            path_refcounts,
            decoded_sources: HashMap::new(),
            decode_cached_bytes: 0,
            decode_budget_logged: false,
        }
    }

    /// File entry decode of one clip's source; `None` = decode failed, skip the clip.
    fn load_file(&mut self, plan: &ActivePlan<'_>, debug: bool) -> Option<SourceWindow> {
        let clip = plan.clip;
        let source_path = plan.source_path;
        // Once per clip, so rate-limit: one bad source could log dozens of lines even
        // behind the `debug` gate; limited, a systematic defect stays visible (with
        // counts).
        let log_decode_failure = |error: &str| {
            if debug {
                crate::log_limiter::emit_limited_key(
                    log::Level::Error,
                    "mixdown.decode-failed",
                    format_args!(
                        "mixdown: decode failed; clip_id={} track_id={} path={} err={}",
                        clip.id, clip.track_id, source_path, error
                    ),
                );
            }
        };
        let cache_key = plan.decode_key.as_str();
        let shared = self
            .path_refcounts
            .get(cache_key)
            .is_some_and(|count| *count >= 2);
        if shared {
            // Cached: use it; otherwise decode, then keep it within
            // [`DECODE_CACHE_BUDGET_BYTES`] (beyond it: use-and-discard, no eviction).
            // Failures are one line of text and always cached.
            let entry = match self.decoded_sources.get(cache_key) {
                Some(entry) => entry.clone(),
                None => {
                    let decoded =
                        crate::audio_utils::decode_audio_f32_interleaved(Path::new(source_path))
                            .map(|(rate, channels, pcm)| (rate, channels, Arc::new(pcm)));
                    let fits_budget = match &decoded {
                        Ok((_, _, pcm)) => {
                            self.decode_cached_bytes + pcm.len() * 4 <= DECODE_CACHE_BUDGET_BYTES
                        }
                        Err(_) => true,
                    };
                    if fits_budget {
                        if let Ok((_, _, pcm)) = &decoded {
                            self.decode_cached_bytes += pcm.len() * 4;
                        }
                        self.decoded_sources
                            .insert(cache_key.to_string(), decoded.clone());
                    } else if !self.decode_budget_logged {
                        self.decode_budget_logged = true;
                        // Rate-limit inside the per-clip loop: `decode_budget_logged` only
                        // guarantees once per round and a round reruns on every edit; the
                        // limit reduces it to once per 10 s without losing the reading.
                        crate::log_limiter::emit_limited_key(
                            log::Level::Debug,
                            "mixdown.decode-budget",
                            format_args!(
                                "mixdown: decode cache budget ({} MiB) reached; \
                                 further shared sources decode per use",
                                DECODE_CACHE_BUDGET_BYTES / (1024 * 1024)
                            ),
                        );
                    }
                    decoded
                }
            };
            match entry {
                Ok((rate, channels, pcm)) => {
                    Some(SourceWindow::whole(rate, channels, Arc::clone(&pcm)))
                }
                Err(error) => {
                    log_decode_failure(error.as_str());
                    None
                }
            }
        } else {
            match crate::audio_utils::decode_audio_f32_interleaved(Path::new(source_path)) {
                Ok((rate, channels, pcm)) => {
                    Some(SourceWindow::whole(rate, channels, Arc::new(pcm)))
                }
                Err(error) => {
                    log_decode_failure(&error);
                    None
                }
            }
        }
    }
}

/// Resolves the source of one active clip. A host identity is never a file path; only the
/// standalone file entry may skip a clip after a decode failure (`Ok(None)`).
pub(super) fn load_clip_source<'t>(
    ctx: &MixContext<'_>,
    plan: &ActivePlan<'t>,
    decode_cache: &mut DecodeCache<'_>,
    host_hashes: &mut HashMap<&'t str, blake3::Hash>,
) -> Result<Option<SourceWindow>, String> {
    let source_path: &'t String = plan.source_path;
    match ctx.sources {
        Some(sources) => {
            let source = sources
                .get(source_path)
                .ok_or_else(|| format!("missing host PCM: {source_path}"))?;
            validate_host_pcm(source)?;
            let window = SourceWindow::from_host(source);
            // Identity is mixed once: one source may be used by N clips and the identity is
            // independent of the window (id + generation + geometry, see `SourceIdentity`).
            host_hashes.entry(source_path.as_str()).or_insert_with(|| {
                host_pcm_hash(
                    source_path,
                    &source.identity,
                    window.sample_rate,
                    window.channels,
                    window.total_frames,
                )
            });
            Ok(Some(window))
        }
        None => Ok(decode_cache.load_file(plan, ctx.debug)),
    }
}
