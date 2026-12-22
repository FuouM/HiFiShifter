/** Port of `channel_mode.rs::TakeChannelMode::normalize_raw`: 0..=4, anything else -> 0. */
export function normalizeChannelModeRaw(v: number): number {
    return v === 1 || v === 2 || v === 3 || v === 4 ? v : 0;
}
