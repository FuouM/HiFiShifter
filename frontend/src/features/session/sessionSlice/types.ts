// Session 状态类型。拆自 sessionSlice，供 reducer / helper / thunk 共享。
import type { DeferredSnapshot, GestureKind } from "../gestureSession";
import type { HistoryRecordSummary, HostAudioPayload } from "../../../types/api";
import type {
    ClipInfo,
    ClipFormantAnalysisState,
    ClipTemplate,
    DrawToolMode,
    DragDirection,
    DrawDragDirection,
    EditParam,
    GridSize,
    SelectToolMode,
    TrackMeterInfo,
    ToolMode,
    TrackInfo,
} from "../sessionTypes";
import type { ProjectSaveFormat } from "../../../services/api/project";
import type { CustomScalePreset } from "../../../utils/customScales";

export type { FadeCurveType } from "../sessionTypes";
export type {
    ClipInfo,
    ClipTemplate,
    DrawToolMode,
    DragDirection,
    DrawDragDirection,
    EditParam,
    GridSize,
    ToolMode,
    SelectToolMode,
    TrackInfo,
};

export type ClipColor = ClipInfo["color"];
export type StretchAlgorithmOption = "linear" | "signalsmith" | "soundtouch";
/**
 * 参数编辑器选区快照（**帧**单位：`[startFrame, frameCount]`）。
 *
 * 与选区的内部单位、后端 `get/set_param_frames` 的契约同形（见 `paramSelection.ts`）。
 * 帧栅格是工程级常量，因此这份快照与 BPM 无关。
 */
export type ParamSelectionSnapshot = Array<{ startFrame: number; frameCount: number }>;

/**
 * 一条「宿主已建好 item、ARA 还没认领」的导入。
 *
 * 【它回答什么】`item` 是回执与 `import_ready` 之间的唯一关联键（GUID 由宿主给出，
 * 与位置、名字都无关）；`normalizeAfterImport` 是用户勾了但**必须延后**执行的那一步。
 */
export interface PendingImportRecord {
    /** 宿主 item GUID。 */
    item: string;
    /** 回执里已经能解析出的 clip id（解析不出来时由 `import_ready` 补上）。 */
    clipId?: string;
    /** 导入时勾选的「导入后规格化」：要等到有源音频才做。 */
    normalizeAfterImport?: boolean;
    /** 导入的源路径（诊断与规格化都要用）。 */
    sourcePath?: string;
}

export interface SessionState {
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

    // Monotonic bump token for invalidating parameter curve caches.
    // - Not included in undo/redo snapshots.
    // - Should be bumped on any timeline/undo/redo operation that may affect param rendering.
    paramsEpoch: number;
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
     * value: { curveStartSec, midiCurve, framePeriodMs }
     */
    clipPitchCurves: Record<
        string,
        {
            /** MIDI 曲线第 0 帧对应的 timeline 绝对时间（秒） */
            curveStartSec: number;
            midiCurve: number[];
            framePeriodMs: number;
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
        /** 上次“另存为”选择的格式（默认 hshp）。 */
        lastSaveFormat: ProjectSaveFormat;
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
     * 交互锁计数器：当用户正在进行连续操作（拖动、滑动等）时 > 0。
     * 在锁定期间，连续操作类 thunk 的 fulfilled handler 将跳过 applyTimelineState()，
     * 避免后端返回的过期快照覆盖前端乐观更新导致的闪烁。
     */
    _interactionLockCount: number;
    /** 插件自动刷新只接纳同一交互代次的响应，不能覆盖在途宿主写入。 */
    _pluginTimelineEpoch: number;
    _pluginTimelineFetchEpochs: Record<string, number>;
    _pluginClipEditRequests: Record<string, boolean>;

    /**
     * 最近一次 undo/redo 请求的 requestId。快速连续撤销/重做会产生多个
     * in-flight thunk；fulfilled/rejected 到达时与该字段比对，丢弃过期
     * 响应，防止旧快照以 force 覆盖新状态（与 seekPlayhead 的乱序防护同理）。
     */
    _latestHistoryOpRequestId: string | null;

    /**
     * 撤销栈深度镜像（后端权威：`history_state` 事件 / 撤销·重做响应同步）。
     * 0 = 无可撤销 —— 菜单项置灰、快捷键静默失败都以此为准。
     */
    historyUndoDepth: number;

    /** 重做栈深度镜像。0 = 无可重做。 */
    historyRedoDepth: number;

    /**
     * 「操作记录」条目（后端权威：`history_state` 事件同步）。
     *
     * 下标即历史位置：`records[historyUndoDepth]` 是当前状态；其后的条目是
     * 可重做的部分；`records[0]` 是初始状态行。
     */
    historyRecords: HistoryRecordSummary[];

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
     * 最近一次**已落地**的时间线载荷版本号（后端 `TimelineStatePayload.revision`）。
     *
     * 【为什么需要它】后端给每份时间线载荷盖一个单调版本号（见
     * `AppState::timeline_payload`）。前端据此判断「这份快照比我手上那份新吗」，
     * 而不是判断「这份快照是不是我最近一次请求的回包」。旧做法（单槽
     * `_latestEditRequestId`）把**请求身份**当成**状态新旧**，代价是不同动作
     * 互相作废：分割的回包会被随后一个改音量的回包挤掉，用户看到「切了但没切」。
     *
     * `-1` = 还没落地过任何带版本号的载荷（旧后端 / 插件宿主快照），此时
     * 仲裁回落到单槽 requestId 的兼容分支。
     */
    timelineRevision: number;

    /**
     * 手势会话深度（可嵌套）。> 0 时到达的时间线快照**不落地**，只保留最新一份
     * 到 `_deferredSnapshot`，等深度归零时落地一次。见 `features/session/gestureSession.ts`。
     */
    _gestureDepth: number;

    /** 当前手势的种类（诊断用；深度为 0 时为 null）。 */
    _gestureKind: GestureKind | null;

    /** 手势开始时的 `timelineRevision`（诊断用）。 */
    _gestureBaseRevision: number;

    /** 手势期间被推迟的最新一份快照（深度归零时落地一次后清空）。 */
    _deferredSnapshot: DeferredSnapshot | null;

    /**
     * 最近一次**编辑类**请求的 requestId（setClipState / bulk / move 族）。
     * 编辑 thunk 的 fulfilled 会 force-apply 后端全量快照；多选批量等场景
     * 若旧请求的响应迟到（或后端返回中间状态），会覆盖更新的乐观状态、
     * 造成"闪回原状 / 部分 Clip 还原"。pending 记录、fulfilled 比对，
     * 过期响应直接丢弃 —— 最新一次编辑的响应（含此前所有已提交变更）
     * 总是最后一个生效，撤/重做等权威操作不受影响。
     */
    _latestEditRequestId: string | null;
}
