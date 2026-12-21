/**
 * Port of `interchange/reaper/pan.rs`: REAPER pan (-1 = right) and HiFiShifter pan (-1 = left)
 * have opposite signs; convert only at the import/export boundary.
 */

function flip(value: number): number {
    if (!Number.isFinite(value)) return 0.0;
    const v = -value;
    return v < -1 ? -1 : v > 1 ? 1 : v;
}

export const reaperPanToHifi = flip;
export const hifiPanToReaper = flip;
