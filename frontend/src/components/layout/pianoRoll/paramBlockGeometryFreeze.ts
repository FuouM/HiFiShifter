/**
 * Source of block geometry during gestures: use the gesture-start clip snapshot, otherwise live values.
 * Freezes only the block layer; waveform, syllable analysis and timeline use live clips.
 * Design notes: docs/frontend/components/layout/pianoRoll/paramBlockGeometryFreeze.md
 */

/**
 * 块层这一帧该用哪一份 clip 几何。
 *
 * @param live 实时 clips（Redux 乐观更新中）。
 * @param frozen 手势起点的快照；`null` 表示没有进行中的几何手势。
 * @returns 冻结期间恒等于 `frozen`（**引用稳定**，因此块视图不会重算），否则 `live`。
 */
export function resolveParamBlockGeometryClips<T>(
    live: readonly T[],
    frozen: readonly T[] | null,
): readonly T[] {
    return frozen ?? live;
}
