/**
 * Pure update builders for clip context-menu actions (bulk state patches). No React.
 */

/** Clip fields the loop toggle reads. */
export interface LoopToggleClip {
    id: string;
    reversed?: boolean;
    playbackRate?: number;
    sourceStartSec?: number;
    lengthSec: number;
}

/** Bulk loop on/off patch; turning loop off re-derives `sourceEndSec` for forward clips. */
export function buildLoopToggleUpdates(
    clips: readonly LoopToggleClip[],
    ids: readonly string[],
    loopEnabled: boolean,
): Array<{ clipId: string; loopEnabled: boolean; sourceEndSec?: number }> {
    return ids.map((id) => {
        const clip = clips.find((entry) => entry.id === id);
        const update: {
            clipId: string;
            loopEnabled: boolean;
            sourceEndSec?: number;
        } = { clipId: id, loopEnabled };
        // 关闭循环的瞬间：非 Loop 正放 Clip 按
        // 派生窗口模型归一 source_end
        //（= 起点+长度×速率）。循环期间锚点被
        // 回绕/窗口被保持，直接关掉会把陈旧
        // 窗口带入非 Loop 状态 —— 静音区冻结、
        // 音频错位都源于此。
        // 与后端 clip_effective_source_end_sec
        // 一致：不按 midiNoteData 排除 —— 音高
        // 参考块等无源媒体 Clip 的音高曲线
        //（trim_and_resample_midi）同样使用派生
        // 窗口，存储值也必须一并归一。
        if (!loopEnabled && clip && !clip.reversed) {
            const rate = Number(clip.playbackRate) > 0 ? Number(clip.playbackRate) : 1;
            update.sourceEndSec =
                (Number(clip.sourceStartSec) || 0) + Math.max(0, clip.lengthSec) * rate;
        }
        return update;
    });
}
