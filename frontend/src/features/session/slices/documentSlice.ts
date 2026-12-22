// The project document: tracks, clips, tempo, project metadata and per-clip analysis caches.
import type { HostAudioPayload } from "../../../types/api";
import { registerDocumentCases } from "./documentCases";
import type {
    ClipInfo,
    ClipFormantAnalysisState,
    GridSize,
    MidiNoteEvent,
    TrackMeterInfo,
    TrackInfo,
} from "../sessionTypes";
import type { CustomScalePreset } from "../../../utils/customScales";
import { createSlice, type PayloadAction } from "@reduxjs/toolkit";
import { isPluginMode } from "../../../services/hostCapabilities";
import { clampGain } from "../../../utils/gainDb";
import type { ScaleLike } from "../../../utils/musicalScales";
import { type TempoMap, clampDenominator, normalizeTempoMap } from "../../../utils/tempoMap";
import { markProjectDirty } from "../sessionDirtyState";
import type { ClipColor, StretchAlgorithmOption, PendingImportRecord } from "../sessionSlice/types";
import { MAX_TRACK_VOLUME } from "../sessionSlice/settings";
import { clamp, normalizeClipColor } from "../sessionSlice/helpersCore";
import { applyHostFadeAxesPreviewToClip } from "../fadeAxesPreview";

export interface DocumentState {
    bpm: number;
    beats: number;
    projectSec: number;
    grid: GridSize;
    /**
     * Tempo Map 数据（null = 无 Tempo Map，使用工程全局 BPM/拍号/音阶）。
     * 变化点按秒锚定；0 位置点始终存在。
     */
    tempoMap: import("../../../utils/tempoMap").TempoMap | null;
    /** 被禁用的编组 ID 列表（禁用后该编组内同步编辑不生效） */
    disabledGroupIds: string[];

    /** 静音检测预览：clipId → 检测到的静音区间（时间线秒），由设置对话框管理生命周期 */
    silencePreviewSegments: Record<string, Array<[number, number]>> | null;
    /** 最近一次静音预览请求 id（乱序守卫） */
    _silencePreviewRequestId: string | null;
    tracks: TrackInfo[];
    trackMeters: Record<string, TrackMeterInfo>;
    clips: ClipInfo[];
    /**
     * 还在等宿主交付音频的导入（item 已建成，ARA 还没认领）。
     *
     * 【为什么放在会话状态里】它跨越多条命令的生命周期：回执只活几十毫秒，而宿主
     * 发布 ARA 图要几百毫秒（现场实测 212~299 ms）。这份账本让「导入后规格化」这类
     * 需要源音频的后续动作等到真正就绪的那一刻再做，而不是在回执里静默跳过。
     */
    pendingImports: PendingImportRecord[];
    clipPitchRanges: Record<string, { min: number; max: number }>;

    /**
     * 后端推送的 per-clip 音高检测结果（MIDI 曲线）。
     *
     * 同时服务两条只读链路：
     * - 时间轴 MIDI 参考块在 midiNoteData 缺失时的回退；
     * - 参数编辑器的 Clip 源音高参考线（重合 / 音高参考块覆盖时仍保留每个
     *   Clip 自己的曲线，与根轨道合成的 pv.orig 不同）。
     *
     * key: clip_id
     * value: { curveStartSec, sourceWindowSec, midiCurve, framePeriodMs }
     */
    clipPitchCurves: Record<
        string,
        {
            /** MIDI 曲线第 0 帧对应的 timeline 绝对时间（秒） */
            curveStartSec: number;
            /**
             * 这条曲线描述的是**哪一段源**（源域秒，含两端）。
             *
             * 【为什么它是有效性的唯一判据】参考线是"某一段源内容"的采样，而它画在
             * 哪由 clip 的**工程位置**决定。移动 clip 不换源窗口 —— 曲线仍然有效，
             * 只是要画在别处；裁剪 / 拉伸换源窗口 —— 曲线必须重取。此前判据只有
             * `curveStartSec`（= 工程位置），于是"移动"被误判成"失效"，参考线消失
             * 且永不回来（补取只补"完全没有曲线"的 clip）。
             *
             * 旧后端没有这个字段：那时只能退回按位置判断（见 `clipPitchOverlay`）。
             */
            sourceWindowSec?: [number, number];
            midiCurve: number[];
            framePeriodMs: number;
            /**
             * 生成这条曲线时的几何指纹（与后端 `clip_pitch_emit_key` 同一算法）。
             *
             * 【为什么需要它】推送通道与补取通道是两条独立链路，晚到的旧回包会覆盖
             * 新曲线。窗口比对只能判断"这份描述的是不是当前几何"，判断不了"这份比
             * 手上的旧" —— 两条通道各发一份**同一个**窗口、但内容更旧的曲线时，
             * 窗口比对会同时接受两者。
             */
            geometryKey?: number;
            /** 推送序号（会话内单调）。旧后端没有该字段。 */
            emitSeq?: number;
        }
    >;
    clipFormantStatus: Record<string, "ready" | "rebuilding" | "failed">;
    /** Clip 源共振峰分析结果（共振峰工具窗口可视化用） */
    clipFormantAnalysis: Record<string, ClipFormantAnalysisState>;
    audioPath: string;
    outputPath: string;

    selectedTrackSummary: {
        trackId: string | null;
        clipCount: number;
        waveformPreview: number[];
        pitchRange: { min: number; max: number };
    };

    project: {
        name: string;
        path: string | null;
        dirty: boolean;
        recent: string[];
        notesMarkdown: string;
        baseScale: import("../../../utils/musicalScales").ScaleKey;
        useCustomScale: boolean;
        customScale: CustomScalePreset | null;
        beatsPerBar: number;
        /** 工程基准拍号分母（1/2/4/8/16/32）。 */
        timeSignatureDenominator: number;
        gridSize: GridSize;
        stretchAlgorithmOverride: StretchAlgorithmOption | null;
        hifiganMelStretchOverride: boolean | null;
        /**
         * 保存本工程时是否一并写出 UNDO 操作记录数据（工程级开关，随工程
         * 文件持久化）。打开工程时总是尝试读取 UNDO 数据，与本开关无关。
         */
        saveUndoHistory: boolean;
    };

    /**
     * 宿主音频读数（插件模式；`null` = 未知或不适用）。
     *
     * 【为什么必须进 Redux 而不是就地轮询】它是**时间线内容**的解释：同一批片段
     * 有没有音频，取决于宿主有没有把 region 交给插件。放在会话状态里，`HostAudioNotice`
     * 与片段渲染都读同一份读数，不会出现"提示条说有音频、片段却没有"的错位。
     *
     * 独立 App 从不产生该字段，因此缺省 `null` 即"不显示任何宿主音频提示"。
     */
    hostAudio: HostAudioPayload | null;

    /**
     * MIDI 编辑器**当前绑定**到哪个片段 / take。
     *
     * 【为什么属于会话而不是停靠布局】窗口只描述"在哪、多大、和谁一组"；内容属于
     * 工程。旧实现把 `clipId`/`takeId` 写进 `dock.forms[id].props`，于是绑定跨工程、
     * 跨崩溃存活 —— 用户换一个工程后，那五个窗口仍然绑着上个工程的片段，双击新片段
     * 只会再追加第六个。这里与工程同寿：新建 / 打开 / 关闭工程一律清空。
     */
    midiEditorBinding: { clipId: string; takeId: string | null } | null;
}

const initialDocumentState: DocumentState = {
    bpm: 120,
    beats: 4,
    projectSec: 30, // 默认 30 秒工程边界
    grid: "1/4",
    tempoMap: null,
    disabledGroupIds: [],
    silencePreviewSegments: null,
    _silencePreviewRequestId: null,
    tracks: [
        {
            id: "track_main",
            name: "Main",
            muted: false,
            solo: false,
            volume: 1,
            // 与后端 TRACK_COLOR_PALETTE[0]（TimelineState::default 的初始
            // Main 轨道色）保持一致：灰色。前端最初始状态（未加载/未新建
            // 工程）必须与"新建工程"看到同一个颜色，否则轨道头缺色回退
            // 会显示成旧版高亮蓝。
            color: "#74787e",

            composeEnabled: false,
            pitchAnalysisAlgo: "nsf_hifigan_onnx",
        },
    ],
    trackMeters: {},
    clips: [],
    // 还没有任何导入在等宿主交付音频（见 DocumentState.pendingImports）。
    pendingImports: [],
    clipPitchRanges: {},
    clipPitchCurves: {},
    clipFormantStatus: {},
    clipFormantAnalysis: {},

    audioPath: "",
    outputPath: "outputs/webview_synth.wav",

    selectedTrackSummary: {
        trackId: null,
        clipCount: 0,
        waveformPreview: [],
        pitchRange: { min: -24, max: 24 },
    },
    project: {
        name: "Untitled",
        path: null,
        dirty: false,
        recent: [],
        notesMarkdown: "",
        baseScale: "C",
        useCustomScale: false,
        customScale: null,
        beatsPerBar: 4,
        timeSignatureDenominator: 4,
        gridSize: "1/4",
        stretchAlgorithmOverride: null,
        hifiganMelStretchOverride: null,
        saveUndoHistory: true,
    },
    hostAudio: null,
    midiEditorBinding: null,
};

const documentSlice = createSlice({
    name: "document",
    initialState: () =>
        isPluginMode() ? { ...initialDocumentState, tracks: [] } : initialDocumentState,
    reducers: {
        /** 乐观更新轨道名称（立即反映到 UI，不等后端响应） */
        setTrackName(state, action: PayloadAction<{ trackId: string; name: string }>) {
            const track = state.tracks.find((entry) => entry.id === action.payload.trackId);
            if (track) {
                track.name = action.payload.name;
                // 同上：轨道名是工程数据。
                markProjectDirty(state.project);
            }
        },
        setTrackMeters(state, action: PayloadAction<Record<string, TrackMeterInfo>>) {
            state.trackMeters = action.payload;
        },
        clearTrackMeters(state) {
            state.trackMeters = {};
        },

        markProjectEdited(state) {
            markProjectDirty(state.project);
        },
        setBpm(state, action: PayloadAction<number>) {
            // 与 Tempo Map 变化点一致的 BPM 范围（10-960）。
            state.bpm = clamp(action.payload, 10, 960);
        },
        setBeats(state, action: PayloadAction<number>) {
            state.beats = clamp(action.payload, 1, 32);
        },
        setGrid(state, action: PayloadAction<GridSize>) {
            state.grid = action.payload;
        },
        setTempoMap(state, action: PayloadAction<TempoMap | null>) {
            const projectScale: ScaleLike | null =
                state.project.useCustomScale && state.project.customScale
                    ? state.project.customScale.notes
                    : state.project.baseScale;
            state.tempoMap = normalizeTempoMap(action.payload, state.bpm, state.beats || 4, {
                projectScale: projectScale ?? undefined,
                projectScaleName: state.project.useCustomScale
                    ? (state.project.customScale?.name ?? undefined)
                    : undefined,
                projectDenominator: state.project.timeSignatureDenominator,
            });
            // 保持工程基准值（bpm / 拍号）与 0 位置点一致，删除 Tempo Map 后回退一致。
            if (state.tempoMap) {
                const first = state.tempoMap.points[0];
                state.bpm = clamp(first.bpm, 10, 960);
                const firstSig = first.timeSignature ?? { numerator: 4, denominator: 4 };
                state.beats = Math.min(32, Math.max(1, Math.round(firstSig.numerator)));
                state.project.timeSignatureDenominator = clampDenominator(firstSig.denominator);
            }
        },
        /** 设置/清除静音检测预览覆盖层（对话框打开期间存在，任何时间线提交即失效）。 */
        setSilencePreview(
            state,
            action: PayloadAction<Record<string, Array<[number, number]>> | null>,
        ) {
            state.silencePreviewSegments = action.payload;
            // 清除预览（关闭 / 应用）时一并作废在途分析请求：否则对话框
            // 关闭后迟到的 fulfilled 仍通过 requestId 守卫，把过期的静音
            // 区域重新画回时间线（甚至画到切除后的新剪辑上）。
            if (action.payload === null) {
                state._silencePreviewRequestId = null;
            }
        },
        toggleGroupDisabledLocal(state, action: PayloadAction<string>) {
            const idx = state.disabledGroupIds.indexOf(action.payload);
            if (idx >= 0) {
                state.disabledGroupIds.splice(idx, 1);
            } else {
                state.disabledGroupIds.push(action.payload);
            }
        },
        /**
         * MIDI 编辑器的**唯一**绑定写入口。
         *
         * 【为什么只有一个】绑定是"这个窗口现在是谁"的唯一真值；任何第二处写入
         * （面板 props、独立窗口标题、会话缓存）都会与它分叉，而分叉的表现就是
         * "窗口里显示 A、工具条说 B"。
         */
        setMidiEditorBinding(
            state,
            action: PayloadAction<{ clipId: string; takeId: string | null } | null>,
        ) {
            const next = action.payload;
            if (!next || !next.clipId) {
                state.midiEditorBinding = null;
                return;
            }
            state.midiEditorBinding = {
                clipId: next.clipId,
                takeId: next.takeId ?? null,
            };
        },
        /**
         * 把可见 MIDI Take 的按需音符缓存写回会话（lite 载荷不带 note data）。
         *
         * `takeId` 缺省 = 旧的扁平写法（active Take 的投影）；给了 `takeId` 就写**那一条
         * Take** —— 混合 Clip 里非活跃 MIDI Take 的 lane 预览只能靠这份缓存存在。
         */
        hydrateMidiTakeNotes(
            state,
            action: PayloadAction<{
                clipId: string;
                takeId?: string | null;
                contentHash: string;
                notes: MidiNoteEvent[];
            }>,
        ) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            const { contentHash, notes, takeId } = action.payload;
            if (takeId) {
                const take = clip.takes?.find((entry) => entry.id === takeId);
                if (take) {
                    if (take.midiTakeContentHash !== contentHash) return;
                    if (take.midiTakeNoteData != null && take.midiTakeNoteData.length > 0) return;
                    take.midiTakeNoteData = notes;
                }
                if (clip.activeTakeId === takeId) {
                    if (clip.midiTakeContentHash !== contentHash) return;
                    if (clip.midiTakeNoteData != null && clip.midiTakeNoteData.length > 0) return;
                    clip.midiTakeNoteData = notes;
                }
                return;
            }
            if (clip.midiTakeContentHash !== contentHash) return;
            if (clip.midiTakeNoteData != null && clip.midiTakeNoteData.length > 0) return;
            // 只补音符；count 是服务端权威值，不在这里改写。
            clip.midiTakeNoteData = notes;
        },
        /**
         * **编辑器权威快照 → 时间轴缓存**（覆盖写，不只在空的时候补）。
         *
         * 编辑一条非活跃 MIDI Take 之后，时间轴上的那条 lane 必须立刻跟着变；而
         * `hydrateMidiTakeNotes` 是"只补空"的语义，正好写不进去。两者分工：
         *
         * | 动作 | 语义 |
         * |---|---|
         * | `hydrateMidiTakeNotes` | lite 载荷缺数组时**补一次** |
         * | `syncTakeMidiNotes` | 编辑器拿到了**权威内容**，覆盖缓存 |
         */
        syncTakeMidiNotes(
            state,
            action: PayloadAction<{
                clipId: string;
                takeId?: string | null;
                contentHash: string;
                notes: MidiNoteEvent[];
            }>,
        ) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            const { contentHash, notes, takeId } = action.payload;
            const take = takeId ? clip.takes?.find((entry) => entry.id === takeId) : undefined;
            const unchanged = (
                hash: string | undefined,
                data: readonly unknown[] | undefined,
            ): boolean => hash === contentHash && data != null && data.length === notes.length;
            if (take) {
                if (unchanged(take.midiTakeContentHash, take.midiTakeNoteData)) return;
                take.midiTakeNoteData = notes;
                take.midiTakeNoteCount = notes.length;
                take.midiTakeContentHash = contentHash;
            }
            if (takeId == null || clip.activeTakeId === takeId) {
                if (unchanged(clip.midiTakeContentHash, clip.midiTakeNoteData)) return;
                clip.midiTakeNoteData = notes;
                clip.midiTakeNoteCount = notes.length;
                clip.midiTakeContentHash = contentHash;
            }
        },
        setAudioPath(state, action: PayloadAction<string>) {
            state.audioPath = action.payload;
        },
        setProjectNotesMarkdown(state, action: PayloadAction<string>) {
            const next = action.payload;
            if (state.project.notesMarkdown === next) {
                return;
            }
            state.project.notesMarkdown = next;
            state.project.dirty = true;
        },
        moveClipStart(state, action: PayloadAction<{ clipId: string; startSec: number }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (clip) {
                clip.startSec = Math.max(0, action.payload.startSec);
                // 拖动超出边界时自动扩展工程时长
                const clipEnd = clip.startSec + clip.lengthSec;
                if (clipEnd > state.projectSec) {
                    state.projectSec = Math.ceil(clipEnd);
                }
            }
        },
        /**
         * 批量起点平移（波纹实时预览用）。
         *
         * 与 `moveClipStart` 语义逐条一致（钳零 + 越界自动扩展工程时长），但
         * 波纹 "all" 模式每帧要对 K 个跟随 clip 派发；逐条 `moveClipStart` 各自
         * 跑一次 immer producer 并做 O(N) 的 `clips.find`，合计 O(K·N)/帧，大工程
         * 拖拽明显卡顿。这里先建一次 id 索引，复杂度压回 O(N+K)（与
         * `applyOptimisticBulkClipState` 同法）。
         */
        moveClipsStartBulk(
            state,
            action: PayloadAction<Array<{ clipId: string; startSec: number }>>,
        ) {
            const clipsById = new Map(state.clips.map((clip) => [clip.id, clip]));
            for (const { clipId, startSec } of action.payload) {
                const clip = clipsById.get(clipId);
                if (!clip) continue;
                clip.startSec = Math.max(0, startSec);
                // 拖动超出边界时自动扩展工程时长
                const clipEnd = clip.startSec + clip.lengthSec;
                if (clipEnd > state.projectSec) {
                    state.projectSec = Math.ceil(clipEnd);
                }
            }
        },
        moveClipTrack(state, action: PayloadAction<{ clipId: string; trackId: string }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (clip) {
                clip.trackId = action.payload.trackId;
            }
        },
        setClipLength(state, action: PayloadAction<{ clipId: string; lengthSec: number }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (clip) {
                clip.lengthSec = Math.max(0.0, action.payload.lengthSec);
                // 与后端及 applyOptimisticClipState 一致：偏移必须落在
                // [0, length] 内，否则留下越界的"幻影吸附目标"。
                if (clip.snapOffsetSec > clip.lengthSec) {
                    clip.snapOffsetSec = clip.lengthSec;
                }
            }
        },
        /** SnapOffset（吸附偏移）乐观更新：拖拽三角手柄实时预览。 */
        setClipSnapOffset(state, action: PayloadAction<{ clipId: string; snapOffsetSec: number }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            // 与后端一致：偏移必须落在 [0, length] 内。
            const offset = Math.max(0, Number(action.payload.snapOffsetSec) || 0);
            clip.snapOffsetSec = Math.min(offset, clip.lengthSec);
        },
        setClipFades(
            state,
            action: PayloadAction<{
                clipId: string;
                fadeInSec?: number;
                fadeOutSec?: number;
                fadeInShape?: number;
                fadeOutShape?: number;
                fadeInDir?: number;
                fadeOutDir?: number;
                fadeInS?: number;
                fadeOutS?: number;
            }>,
        ) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            if (action.payload.fadeInSec !== undefined) {
                clip.fadeInSec = Math.max(0, action.payload.fadeInSec);
            }
            if (action.payload.fadeOutSec !== undefined) {
                clip.fadeOutSec = Math.max(0, action.payload.fadeOutSec);
            }
            // 形状原样透传（REAPER 允许小数变体）；曲率夹紧到 [-1, 1]。
            if (action.payload.fadeInShape !== undefined) {
                clip.fadeInShape = action.payload.fadeInShape;
            }
            if (action.payload.fadeOutShape !== undefined) {
                clip.fadeOutShape = action.payload.fadeOutShape;
            }
            if (action.payload.fadeInDir !== undefined) {
                clip.fadeInDir = Math.min(1, Math.max(-1, action.payload.fadeInDir));
            }
            if (action.payload.fadeOutDir !== undefined) {
                clip.fadeOutDir = Math.min(1, Math.max(-1, action.payload.fadeOutDir));
            }
            // S 轴：REAPER ≥7.81 的第二根连续轴，同样夹紧到 [-1, 1]。
            if (action.payload.fadeInS !== undefined) {
                clip.fadeInS = Math.min(1, Math.max(-1, Number(action.payload.fadeInS) || 0));
            }
            if (action.payload.fadeOutS !== undefined) {
                clip.fadeOutS = Math.min(1, Math.max(-1, Number(action.payload.fadeOutS) || 0));
            }
            // hostFades 是显示投影，不是持久化字段：本地镜像只服务当前编辑，
            // 下一次权威 TimelineState 快照会整份替换它。形状补丁还会把本地
            // dir/S 纠正成后端实际写入的预设轴，保证下一次拖拽从画面上的轴起步。
            applyHostFadeAxesPreviewToClip(clip, action.payload);
        },
        /** 自动交叉淡化长度（与手动 fade 分离，见 autoCrossfade.ts 的模型说明）。 */
        setClipAutoFades(
            state,
            action: PayloadAction<{
                clipId: string;
                autoFadeInSec?: number;
                autoFadeOutSec?: number;
            }>,
        ) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            if (action.payload.autoFadeInSec !== undefined) {
                clip.autoFadeInSec = Math.max(0, action.payload.autoFadeInSec);
            }
            if (action.payload.autoFadeOutSec !== undefined) {
                clip.autoFadeOutSec = Math.max(0, action.payload.autoFadeOutSec);
            }
        },
        /**
         * 乐观预览"旋钮的增益"。
         *
         * 【为什么写 clip_gain 而不是 gain】旋钮编辑的是 **item** 层（REAPER 的 D_VOL），
         * take 层归 take 属性面板。写错层会让 header 读数与实际听感分叉。
         */
        setClipGain(state, action: PayloadAction<{ clipId: string; gain: number }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            clip.clip_gain = clampGain(Number(action.payload.gain));
        },
        setClipMuted(state, action: PayloadAction<{ clipId: string; muted: boolean }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            clip.muted = Boolean(action.payload.muted);
        },
        setClipsGroupId(
            state,
            action: PayloadAction<{ clipIds: string[]; groupId: string | null }>,
        ) {
            const ids = new Set(action.payload.clipIds);
            for (const clip of state.clips) {
                if (ids.has(clip.id)) {
                    clip.groupId = action.payload.groupId ?? undefined;
                }
            }
        },
        /** 乐观更新 clip 颜色（立即反映到 UI，后端确认前先行生效）。*/
        optimisticUpdateClipColor(
            state,
            action: PayloadAction<{ clipId: string; color: ClipColor }>,
        ) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            clip.color = normalizeClipColor(action.payload.color);
        },
        /** 回滚 clip 颜色（后端失败时恢复到旧值） */
        rollbackClipColor(state, action: PayloadAction<{ clipId: string; color: ClipColor }>) {
            const clip = state.clips.find((entry) => entry.id === action.payload.clipId);
            if (!clip) return;
            clip.color = normalizeClipColor(action.payload.color);
        },
        setTrackVolume(state, action: PayloadAction<{ trackId: string; volume: number }>) {
            const track = state.tracks.find((entry) => entry.id === action.payload.trackId);
            if (track) {
                track.volume = clamp(action.payload.volume, 0, MAX_TRACK_VOLUME);
                // 轨道音量写进工程文件：改了不标脏，切工程时会被静默丢弃。
                markProjectDirty(state.project);
            }
        },
        setClipFormantStatus(
            state,
            action: PayloadAction<{
                clipId: string;
                status: "ready" | "rebuilding" | "failed";
            }>,
        ) {
            state.clipFormantStatus[action.payload.clipId] = action.payload.status;
        },
        /** 写入某个 clip 的源共振峰分析结果（loading/ready/failed 三态）。 */
        setClipFormantAnalysis(
            state,
            action: PayloadAction<{ clipId: string; analysis: ClipFormantAnalysisState }>,
        ) {
            state.clipFormantAnalysis[action.payload.clipId] = action.payload.analysis;
        },
    },
    extraReducers: (builder) => registerDocumentCases(builder),
});

export const {
    setTrackName,
    setTrackMeters,
    clearTrackMeters,
    markProjectEdited,
    setBpm,
    setBeats,
    setGrid,
    setTempoMap,
    setSilencePreview,
    toggleGroupDisabledLocal,
    setMidiEditorBinding,
    hydrateMidiTakeNotes,
    syncTakeMidiNotes,
    setAudioPath,
    setProjectNotesMarkdown,
    moveClipStart,
    moveClipsStartBulk,
    moveClipTrack,
    setClipLength,
    setClipSnapOffset,
    setClipFades,
    setClipAutoFades,
    setClipGain,
    setClipMuted,
    setClipsGroupId,
    optimisticUpdateClipColor,
    rollbackClipColor,
    setTrackVolume,
    setClipFormantStatus,
    setClipFormantAnalysis,
} = documentSlice.actions;

export default documentSlice.reducer;
