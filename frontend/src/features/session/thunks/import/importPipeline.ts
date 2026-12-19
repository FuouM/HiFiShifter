/**
 * Shared import plumbing: undo-group closing, plugin host batches, track creation,
 * auto crossfade sync, post-import normalization (plus the `normalizePlacedClips` thunk)
 * and the post-import pipeline.
 */

import { createAsyncThunk } from "@reduxjs/toolkit";
import { webApi } from "../../../../services/webviewApi";
import { currentImportGeneration, isImportCancelled } from "../importCancellation";
import { addTrackRemote, setClipStateRemote } from "../timelineThunks";
import {
    autoFadeSnapshot,
    computeAutoCrossfadeFromPayload,
    persistAutoFadeUpdates,
} from "../../../../components/layout/timeline/hooks/autoCrossfade";
import { computeClipNormalizationGain } from "../../clipNormalization";
import { trackNameForMedia } from "../../mediaTrackName";
import { waveformMipmapStore } from "../../../../utils/waveformMipmapStore";
import { isPluginMode } from "../../../../services/hostCapabilities";
import { getPluginHost } from "../../../../services/pluginHost";
import { reportFrontendError } from "../../../../services/frontendErrorLog";
import type { TimelineResult } from "../../../../types/api";
import { selectClips, selectTracks } from "../../selectors/document";
import type { SessionRoot } from "../../selectors/sessionRoot";
import { selectAutoCrossfadeEnabled } from "../../selectors/editorPrefs";

/**
 * finally 里收尾 undo 组：主结果（成功返回或 rejectWithValue）已经定了，
 * 收尾失败不能再向上传播顶掉它 —— 但 `void` 直接丢弃会让 rejection 变成
 * unhandledrejection（只剩一条控制台噪音，undo 组可能真的没关上）。
 * 统一上报到前端错误日志，既保留"不吞主结果"的语义，又让失败可见。
 */
export function endUndoGroupQuietly(): void {
    void webApi.endUndoGroup().catch((err) => {
        reportFrontendError("end_undo_group_failed", err);
    });
}

/** 插件多文件依原GUI模式导入；每次确认宿主ARA返回的确切new clip，不按位置猜目标。 */
export async function importHostBatch(args: {
    inputs: Array<string | File>;
    mode: "across-time" | "across-tracks";
    trackId?: string | null;
    startSec: number;
    getState: () => SessionRoot;
    publish: (timeline: TimelineResult) => void;
    cancelled: () => boolean;
}) {
    if (args.inputs.length > 512) throw new Error("Host import batch exceeds 512 clips");
    const roots = selectTracks(args.getState()).filter((track) => !track.parentId);
    const first = args.trackId
        ? Math.max(
              0,
              roots.findIndex((track) => track.id === args.trackId),
          )
        : 0;
    let track: string | null | undefined = args.trackId;
    let cursor = args.startSec;
    let last: TimelineResult | undefined;
    const newClipIds: string[] = [];
    await webApi.beginUndoGroup("import_media");
    try {
        for (let i = 0; i < args.inputs.length; i++) {
            if (args.cancelled()) break;
            if (args.mode === "across-tracks")
                track = args.trackId === null ? null : (roots[first + i]?.id ?? null);
            if (i === 0 && roots.length === 0 && track === null) track = undefined;
            const input = args.inputs[i];
            const before = new Set(selectClips(args.getState()).map((clip) => clip.id));
            const timeline =
                typeof input === "string"
                    ? await webApi.importAudioItem(input, track, cursor)
                    : await getPluginHost()!.invoke<TimelineResult>(
                          "import_native_audio_file",
                          { trackId: track, startSec: cursor },
                          [input],
                      );
            if (!timeline.ok) throw new Error("host audio import failed");
            const exact = (timeline as TimelineResult & { imported_clip_id?: string })
                .imported_clip_id;
            const clip = timeline.clips?.find((clip) =>
                exact ? clip.id === exact : !before.has(clip.id),
            );
            if (!clip) throw new Error("host import returned no matching clip");
            newClipIds.push(clip.id);
            last = timeline;
            args.publish(timeline);
            if (args.mode === "across-time") {
                track = clip.track_id;
                cursor = clip.start_sec + clip.length_sec;
            }
        }
    } finally {
        // 【不能 await】主循环的失败才是要上报的主结果；end_undo_group 若在此刻
        // 拒绝（终端会话 / IPC 断开），await 会把它顶到调用方，把真正的失败原因
        // 换成收尾噪声 —— 与本文件 `endUndoGroupQuietly` 的语义对齐（其余 thunk
        // 全部走它，只有这一处漏了）。
        endUndoGroupQuietly();
    }
    return args.cancelled()
        ? { ok: true, canceled: true, newClipIds }
        : { ok: true, imported: last, newClipIds, preservePlayhead: true };
}

type RawTimelineClip = {
    id?: string;
    track_id?: string;
    start_sec?: number;
    length_sec?: number;
    fade_in_sec?: number;
    fade_out_sec?: number;
};

/** `addTrackRemote` 的返回形状（只取"解析新轨道 id"需要的字段）。 */
interface AddedTrackResult {
    tracks: Array<{ id: string }>;
    selected_track_id?: string | null;
}

/** `createTrackForImport` 需要的派发能力（与既有 thunk 内部 dispatch 的用法一致）。 */
export type TrackDispatch = (action: ReturnType<typeof addTrackRemote>) => {
    unwrap: () => Promise<AddedTrackResult>;
};

/**
 * 从"调用前后的 track id 差集"里解析出真正新建的那条轨道的 id。
 *
 * 三级回落与各处既有写法一致：差集 → 后端选中的新轨道 → 列表末位。
 */
function resolveCreatedTrackId(
    added: AddedTrackResult,
    beforeIds: ReadonlySet<string>,
): string | null {
    return (
        added.tracks.find((track) => !beforeIds.has(track.id))?.id ??
        added.selected_track_id ??
        added.tracks[added.tracks.length - 1]?.id ??
        null
    );
}

/**
 * 为一次**媒体文件导入**新建一条根轨道。
 *
 * 【为什么命名在这里】需求：导入媒体文件需要新建轨道时，轨道名 = 落到这条轨道上的
 * **第一个**媒体文件的主名（去扩展名）。把命名收进这个辅助函数，六处建轨点就
 * 不可能各写各的（此前一律 `name: undefined`，落成后端的 "Track"）。
 *
 * 【为什么只服务导入】工程里其它建轨行为（Ctrl+T、时间轴「新建轨道」、轨道复制、
 * clip 拖拽到空白处新建、粘贴、MIDI 导入）不经过这里，仍沿用后端的 "Track"。
 *
 * @param nameFromFile 落到这条轨道上的第一个媒体文件的路径或裸文件名；缺省时
 *   沿用后端默认名（目前只有不需要命名的路径会这样调）。
 * @returns 新轨道的 id；派发失败或拿不到 id 时为 `null`（由调用方决定拒绝还是跳过）。
 */
export async function createTrackForImport(args: {
    dispatch: TrackDispatch;
    getState: () => unknown;
    nameFromFile?: string | null;
}): Promise<string | null> {
    const { dispatch, getState, nameFromFile } = args;
    const beforeIds = new Set(selectTracks(getState() as SessionRoot).map((track) => track.id));
    try {
        const added = await dispatch(
            addTrackRemote({
                name: nameFromFile ? trackNameForMedia(nameFromFile) : undefined,
                parentTrackId: null,
            }),
        ).unwrap();
        return resolveCreatedTrackId(added, beforeIds);
    } catch {
        return null;
    }
}

export async function syncAutoCrossfadeFromLatestTimeline(args: {
    dispatch: (action: unknown) => Promise<unknown> & { unwrap: () => Promise<unknown> };
    getState: () => unknown;
    newClipIds: string[];
    /**
     * 已经取到、且**确实包含**本次导入那几条 clip 的一份快照。
     *
     * 【为什么要有这一格】待定转正那条路在调这里之前刚取过一次时间线（那一刻才有
     * `source_path`）。不传就等于同一次转正里连取两次同一份快照 —— 多一次往返，
     * 也可能让两次取到的东西不一样（转正本身就在改图）。立即成功那条路**不传**:
     * 回执里的 `clips` 是"导入请求的回声"，不是"现在的时间线"，不能当它用。
     */
    latest?: unknown;
}) {
    const { dispatch, getState, newClipIds } = args;
    if (newClipIds.length === 0) {
        return null;
    }

    const state = getState() as SessionRoot;
    if (!selectAutoCrossfadeEnabled(state)) {
        return null;
    }

    // 【善后不许反咬导入本体】走到这里时媒体已经落到后端，本函数只是锦上添花的
    // 自动交叉淡化。时间线重取的任何失败（IPC 出错、旧后端 / 错误形态的回执缺
    // `clips` 字段）都不能让 thunk 在导入成功之后拒绝 —— 用户会看到「导入失败」，
    // 而片段明明已经在时间轴上。整段用 try/catch 收口：失败返回 null，调用方的
    // `latestTimeline ?? imported` 回退会接管（淡化已由 setClipStateRemote 各自
    // 应用，UI 最多短暂显示淡化前状态，等下一次后端回声自然对齐）。
    try {
        const latestTimeline = args.latest ?? (await webApi.getTimelineState());
        const allClips = (latestTimeline as { clips?: RawTimelineClip[] }).clips ?? [];
        // 插件导入回执已确认新item；不能用更早的读快照把它从GUI再次删掉。
        if (isPluginMode() && newClipIds.some((id) => !allClips.some((clip) => clip.id === id)))
            return null;
        const fadeUpdates = computeAutoCrossfadeFromPayload(allClips, newClipIds);
        if (fadeUpdates.length > 0) {
            // 导入后的自动交叉淡化同样**整批一次写回**（见 persistAutoFadeUpdates）。
            await persistAutoFadeUpdates(fadeUpdates, dispatch as never, {
                checkpoint: false,
                previous: autoFadeSnapshot(
                    { clips: selectClips(state) },
                    fadeUpdates.map((u) => u.clipId),
                ),
            });
            // 淡化更新完成后再重新拉取：上面这份 latestTimeline 是淡化前的
            // 快照，若直接返回，fulfilled reducer 会把刚应用的自动淡化从
            // UI 上回滚掉（后端仍保留，前后端就此分叉）。重取失败同样不反咬
            // 导入：回退到旧快照；`clips` 缺失按空列表处理（与首次取快照的
            // `?? []` 同一口径，不在这里抛 TypeError）。
            const refreshed = await webApi.getTimelineState().catch(() => null);
            const refreshedClips = (refreshed as { clips?: RawTimelineClip[] } | null)?.clips ?? [];
            return isPluginMode() &&
                newClipIds.some((id) => !refreshedClips.some((clip) => clip.id === id))
                ? latestTimeline
                : (refreshed ?? latestTimeline);
        }
        return latestTimeline;
    } catch {
        return null;
    }
}

/** `normalizeImportedClips` 需要的派发形状（与既有 thunk 内部 dispatch 的用法一致）。 */
type NormalizeDispatch = (action: unknown) => Promise<unknown> & {
    unwrap: () => Promise<unknown>;
};

/**
 * 给刚导入的 clip 做一次「导入后规格化」。
 *
 * 【为什么抽成函数】同一步要在两个时刻跑：回执里已经能拿到源音频时（普通导入），
 * 以及待定导入转正之后（`import_ready`，那一刻 clip 才有 `source_path`）。抄两份必然
 * 漂移，而这里的判据（拿不到源就跳过）正是「勾了规格化却什么也没发生」的成因。
 */
async function normalizeImportedClips(args: {
    dispatch: NormalizeDispatch;
    timeline: unknown;
    clipIds: string[];
    cancelled: () => boolean;
}) {
    const { dispatch, clipIds, cancelled } = args;
    let latest: unknown = args.timeline;
    const clips = (
        args.timeline as {
            clips?: Array<{
                id?: string;
                source_path?: string;
                duration_sec?: number;
                length_sec?: number;
                source_start_sec?: number;
                source_end_sec?: number;
                playback_rate?: number;
                gain?: number;
            }>;
        }
    )?.clips;
    for (const clipId of clipIds) {
        if (cancelled()) break;
        const clip = clips?.find((entry) => entry.id === clipId);
        if (!clip) continue;
        const gain = computeClipNormalizationGain(
            {
                sourcePath: clip.source_path,
                durationSec: Number(clip.duration_sec ?? 0) || undefined,
                lengthSec: Math.max(0, Number(clip.length_sec ?? 0) || 0),
                sourceStartSec: Number(clip.source_start_sec ?? 0) || 0,
                sourceEndSec: Number(clip.source_end_sec ?? 0) || 0,
                playbackRate: Number(clip.playback_rate ?? 1) || 1,
                takeGain: Number(clip.gain ?? 1),
            },
            {
                getInterleavedSlice: (sourcePath, _channel, sourceStartSec, sourceSpanSec) =>
                    waveformMipmapStore.getInterleavedSlice(
                        sourcePath,
                        0,
                        sourceStartSec,
                        sourceSpanSec,
                    ),
                releaseInterleaved: (data) =>
                    waveformMipmapStore.releaseInterleaved(data as Float32Array),
            },
        );
        if (gain == null) continue;
        // 【写 item 层，与菜单里的"规格化"同一层】`normalizeClips` 走
        // `itemGainChange`：clip header 的旋钮读的就是 item 层（`clip_gain`），
        // 写 take 层会让"勾了导入后规格化"的 clip 音量变小而旋钮停在 0 dB。
        latest = await dispatch(
            setClipStateRemote({
                clipId,
                itemGain: gain,
                checkpoint: false,
            }),
        ).unwrap();
    }
    return latest;
}

export const normalizePlacedClips = createAsyncThunk(
    "session/normalizePlacedClips",
    async (timeline: TimelineResult, { dispatch }) => {
        const generation = currentImportGeneration();
        const clipIds = timeline.created_clip_ids ?? [];
        const paths = timeline.clips.flatMap((clip) =>
            clipIds.includes(clip.id) && clip.source_path ? [clip.source_path] : [],
        );
        if (!paths.length) return;
        await Promise.all([...new Set(paths)].map((path) => waveformMipmapStore.preload(path)));
        await normalizeImportedClips({
            dispatch: dispatch as unknown as NormalizeDispatch,
            timeline,
            clipIds,
            cancelled: () => isImportCancelled(generation),
        });
    },
);

/** `runPostImportPipeline` 需要的派发形状：两种后处理共用同一份。 */
export type PostImportDispatch = NormalizeDispatch;

/**
 * 导入之后要做的**全部**事情，只有这一处。
 *
 * 【为什么必须是一个具名函数】导入有两条路：**立即成功**（回执里已经有 clip）与
 * **待定→转正**（`import_pending` → `import_ready`）。此前"导入后处理"是散在两条路上的：
 * 立即路挂着自动交叉淡化 + 规格化，转正路只补了规格化。于是第三个后处理（自动交叉淡化）
 * 静默地只属于一条路 —— 而 REAPER 的导入 **100% 走转正那条**（现场 `after_ms=101/107`）。
 * 两条路各自"差一点"，差的又正好互补，却没有任何一处把它们合起来。
 *
 * 顺序本身有意义：
 * 1. **自动交叉淡化**（`syncAutoCrossfadeFromLatestTimeline`）—— 它读的是**几何**
 *    （两条 clip 是否重叠），而几何在导入回执那一刻就已经有了（`clipIds` 就是它）；
 *    它会在写回后重取一次时间线，所以必须排在规格化**之前**，否则规格化读到的是
 *    淡化前的 `length_sec`。
 * 2. **导入后规格化**（`normalizeImportedClips`）—— 它需要 `source_path`，因此只能在
 *    "这条 clip 已经带源"之后跑：立即路天然满足，转正路要等 `import_ready`。
 *
 * 将来再加一步后处理，只要加在这里，两条路同时得到。
 *
 * @param args.clipIds 本次导入**新出现**的 clip（回执或 `import_ready` 给出的 id）。
 * @param args.timeline 基线快照：立即路是回执时间线，转正路是刚取的那份。
 * @param args.latest 已经确认比 `timeline` 新、且包含本次 clip 的快照（转正路）；
 *   给了就不再重取一次时间线。
 */
export async function runPostImportPipeline(args: {
    dispatch: PostImportDispatch;
    getState: () => unknown;
    clipIds: string[];
    timeline: unknown;
    latest?: unknown;
    normalize: boolean;
    cancelled: () => boolean;
}): Promise<unknown> {
    const { dispatch, getState, clipIds, normalize, cancelled } = args;
    let current: unknown = args.latest ?? args.timeline;
    const crossfaded = await syncAutoCrossfadeFromLatestTimeline({
        dispatch: dispatch as unknown as (
            action: unknown,
        ) => Promise<unknown> & { unwrap: () => Promise<unknown> },
        getState,
        newClipIds: clipIds,
        latest: args.latest,
    });
    if (cancelled()) return current;
    if (crossfaded) current = crossfaded;
    if (normalize && clipIds.length > 0) {
        current = await normalizeImportedClips({
            dispatch,
            timeline: current,
            clipIds,
            cancelled,
        });
    }
    return current;
}

/**
 * 宿主终于认领了那条待定导入：清账、重取时间线、补做延后的规格化。
 *
 * 【为什么必须重取】这一刻 clip 才第一次带 `source_path`（波形与规格化都要它）。
 * 事件本身只带 id，不携带时间线 —— 让后端推一份整图会把「一次事件」变成「一次全量
 * 往返」，而这次重取本来就已经在 `plugin_host_changed` 的路径上发生过。
 */
