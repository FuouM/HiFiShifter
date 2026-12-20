//! Cleanup of the pitch-analysis caches.
//!
//! Only `clear_pitch_analysis_caches`, called on project switch, lives here. Real analysis
//! results sit in the process-level global cache of `pitch_analysis::cache`.

/// Clear all process-level caches derived from pitch analysis.
///
/// Called by `new_project` / `open_project` (a project switch must clear them, or the old
/// project's curves stay resident). Each module clears its own state; this orchestrates, so
/// a new cache **must** be registered here.
pub(super) fn clear_pitch_analysis_caches() {
    let before = hifishifter_kernel::pitch_analysis::cache::pitch_cache_memory_stats();

    let generation = hifishifter_kernel::pitch_analysis::clip_jobs::clear_pitch_analysis_state();
    // Render-stage chunk inference cache: keyed only by (clip_id, mel_start), unbounded,
    // invalidated by pitch/synthesis parameter changes. After a switch old clip_ids never send
    // invalidation requests, so it must be cleared wholesale.
    hifishifter_kernel::renderer::hifigan::clear_chunk_cache();
    // The render-state table is indexed by clip_id and only grows.
    hifishifter_kernel::clip_rendering_state::clear_all_clip_rendering_state();
    // The formant rebuild-generation table is indexed by clip_id and only grows.
    hifishifter_kernel::formant_cache::clear_formant_rebuild_generations();

    let after = hifishifter_kernel::pitch_analysis::cache::pitch_cache_memory_stats();
    // Only report residency that really existed: no pointless log when the cache was empty.
    if before.entries > 0 || before.inflight > 0 {
        log::warn!(
            "[pitch] cleared analysis state (generation {}): {} entries / {} bytes (largest {}), inflight {} -> {} entries / {} bytes",
            generation,
            before.entries,
            before.total_bytes,
            before.largest_entry_bytes,
            before.inflight,
            after.entries,
            after.total_bytes,
        );
    }
}
