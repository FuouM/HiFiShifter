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
    /**
     * 后端"播放/预渲染"状态镜像（`playback_rendering_state` 事件）——只镜像
     * 播放轮询 reducer 需要的 active/target 两个原始值字段（变化低频，且
     * 订阅全量 session 的组件以 shallowEqual 比较，原始值不会因高频 progress
     * 事件破坏相等性）；进度百分比由 App 本地状态展示。
     *
     * target="original"（阻塞式前台预渲染）active 期间，引擎尚未真正进入
     * playing，`get_playback_state` 返回的是上一场播放/seek 的陈旧传输态 ——
     * 播放轮询 reducer 据此拒采（见 syncPlaybackState.fulfilled），否则渲染
     * 完成后迟到的"未播放"采样会把光标拽回播放起点并掐灭轮询。
     */
    playbackRenderingActive: boolean;
    playbackRenderingTarget: string | null;
    /**
     * 阻塞式前台预渲染（target="original"）的独立活跃镜像。
     *
     * 与 playbackRenderingActive（任意渲染，驱动状态栏）分离的原因：前台与
     * 后台渲染线程会并发发射 playback_rendering_state 事件，单一镜像会被
     * 互相覆盖 —— 后台渲染的 active=false 完成事件会提前关闭前台预渲染的
     * 拒采窗口，让渲染期间派发的陈旧轮询响应溜进 reducer（光标跳变）。
     * 由 App.tsx 的事件监听按 target 分 ref 跟踪后一并派发。
     */
    playbackBlockingRenderActive: boolean;

    // Monotonic bump token for invalidating parameter curve caches.
    // - Not included in undo/redo snapshots.
    // - Should be bumped on any timeline/undo/redo operation that may affect param rendering.
    paramsEpoch: number;
    /** 单调递增，任何 clip 的 playbackRate 变更时 +1，强制 UI 刷新 */
    playbackRateVersion: number;

    playheadSec: number;
    /**
     * playheadSec 最近一次由**本地写入**（拖拽 / seek / 粘贴）设置时的
     * 墙钟读数（`Date.now()`，毫秒）；`-Infinity` 表示从未。
     *
     * 【为什么需要它】拖拽播放头时前端连续写 playheadSec，而 4~5 Hz 的
     * `get_playback_state` 轮询同时在读**宿主**的编辑光标 —— 那个光标要等
     * `set_transport` 回写之后才会跟上。于是拖拽期间每一个轮询都会把光标
     * 拽回旧位置，下一帧拖拽又把它拉回鼠标处：用户看到的就是"跳回去再跳回来"。
     * 本地写入之后的一小段窗口内，停止态的轮询不再覆盖光标。
     *
     * 【为什么是墙钟并随动作携带】比较对象是轮询采样的"到达时刻"（墙钟，随
     * 动作携带，见 TransportSample.receivedAtMs），两者必须同一时间基；reducer
     * 读时钟会让卫星窗口为同一条广播动作算出不同的避让窗口（重放确定性）。
     */
    playheadLocalAtMs: number;
    /**
     * playheadSec 最近一次由**播放轮询**写入时的 performance.now()（毫秒，
     * 与 RAF/视觉插值同一时钟源；0 表示从未由轮询写入）。
     *
     * 轮询载荷的 base+position 是"后端执行命令那一刻"的引擎位置；reducer
     * 会把它按"派发→处理"的往返时延外推到处理时刻（真实可听位置）再写入，
     * 并同时记录该时刻。useVisualPlayhead 据此把视觉插值锚定在采样时刻：
     * 采样值与锚定时刻严格配对，IPC 往返时延及其抖动不再造成视觉光标的
     * 系统性滞后与回跳（后台预渲染负载下时延可达数十～数百毫秒）。
     * seek/stop/粘贴等非轮询写入不更新该时间戳 —— 陈旧的时间戳让
     * useVisualPlayhead 走硬复位分支，不会被外推放大。
     */
    playheadSampledAtMs: number;
    /**
     * 待执行的“聚焦播放光标”请求（粘贴后跳转光标时设置）。
     *
     * 粘贴可能显著扩充工程全长（水平可滚动范围随之扩大）。若在 fulfilled
     * reducer 提交之前就尝试滚动，dynamicProjectSec / DOM 内容宽度都还是
     * 旧值，滚动会被旧上限钳制，导致光标无法进入画面。因此这里只记录
     * 目标位置，由 TimelinePanel 的 useLayoutEffect 在新状态与 DOM 均提交
     * 后再执行滚动并回写 null。
     */
    pendingPlayheadRevealSec: number | null;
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
    selectedTrackId: string | null;
    selectedClipId: string | null;
    /** 多选 clip 的 id 列表（框选 / 主修饰键 + 点击） */
    multiSelectedClipIds: string[];
    /**
     * 多选集合是否来自**用户显式选择**。
     *
     * 【为什么需要它】集合有两种来源，用户意图完全不同：
     * - `true`（框选 / 主修饰键点击 / Shift 范围选择 / 全选）="我要操作这几个"，
     *   拖动其中任一成员时**整组一起移动**是正确行为；
     * - `false`（多文件导入 / 打开工程 / 粘贴 / 分割 / 复制拖拽）=只是"把新产生的
     *   东西设为当前选中"，**不表示**想整组拖动。
     *
     * 时间轴内核据此决定拖拽起手是否收敛选区：不区分来源时，导入后同轨相邻的
     * 多个 clip 都在集合里，用户随手抓一个拖，右邻就跟着走——这正是
     * 「拖一个 clip，右边的 clip 也跟着动」的根因（多选描边仅 2px，看不出来）。
     */
    multiSelectionIntentional: boolean;
    /** 参数编辑器当前是否存在参数线选区（PianoRollPanel selectionUi 同步；
     *  复制/剪切路由依据之一，见 focusRouting.resolveCopyCutRoute） */
    paramSelectionActive: boolean;
    /** 最近被触碰的选区上下文：轨道选中变化（换轨 = 参数编辑器重定向）与
     *  参数线选区变化记 "param"，Clip 选中变化记 "clips"。两者并存时由它
     *  仲裁复制/剪切的归属。 */
    selectionContext: "param" | "clips" | null;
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
    playbackClipId: string | null;
    playbackAnchorSec: number;

    runtime: {
        device: string;
        modelLoaded: boolean;
        audioLoaded: boolean;
        hasSynthesized: boolean;
        isPlaying: boolean;
        /** "传输层原地等待渲染"：isPlaying=true 但引擎位置冻结（后台渲染
         * 进行中遇到未渲染窗口——起播位置落在其中，或播放途中推进到其
         * 开头——保持播放态静音等待，就绪后自动开始/继续播放）。轮询据此
         * 跳过外推、冻结播放光标；视觉层的 isTransportAdvancing 代理经由
         * 播放启动时的 positionSec 归零自然为 false，无需额外接线。 */
        playbackWaitingForRender: boolean;
        playbackTarget: string | null;
        playbackPositionSec: number;
        /**
         * 宿主说在播、且位置真的在前进（由两次连续采样算出）。
         *
         * 【为什么与 `isPlaying` 并存】`isPlaying` 是"宿主说在播"的镜像，起播第一条
         * 采样到达之前它是假的；而视觉推进不能等它 —— 那正是"跳到位之后卡一会儿"。
         */
        positionAdvancing: boolean;
        playbackDurationSec: number;
        /**
         * 最近一次播放采样是不是**宿主在回答**（后端 `host_authoritative`）。
         *
         * 【为什么它必须进状态】轮询节奏此前只看 `isPlaying` —— 而那是前端镜像，
         * 起播那一瞬还是 false。于是采样停在 400 ms，光标只能一格一格地挪
         * （"跳到位之后卡一会儿"）。`host_authoritative` 一旦为真，采样节奏就必须
         * 跟上宿主，与"谁认为在播"无关。
         */
        hostAuthoritative: boolean;
        /**
         * 最近一条采样的年龄（毫秒，后端 `position_age_ms`）；`null` = 后端没给。
         *
         * 【为什么它必须进状态】后端的 `isPlaying` 曾经是一个**永不过期的闩锁**：
         * VEGAS 停播时直接停止调用 `process()`、不发 `kPlaying=0` 的块，于是它永远
         * 为真，前端按 1x 外推 —— 用户看到的是"停止后光标还要往前多走一小段"。
         * 后端现在给了播放位寿命（`block_playing_ttl_ms`），前端仍要用年龄兜一层：
         * **两个独立的地方都错**才会出错。
         */
        positionAgeMs: number | null;
        /** 最近一条采样的来源：host / block / seek / capture / offline / stale。 */
        transportSource: string;
        /**
         * 最近一条被采纳采样的单调序号（后端 `sample_seq`）。
         *
         * 【为什么需要它】推送与轮询是同一份语义的两个来源；只按纪元去重拦不住
         * "同一场播放里两条通道的先后"，晚到的旧读数会把光标拽回去。
         */
        lastTransportSeq: number;
        gpuBackend: string;
    };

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
     * 待参数编辑器消费的选区恢复请求（撤销/重做命中拉伸步骤时登记）。
     * requestId 单调递增，消费方按 id 幂等应用一次即可（无需回写清除）。
     */
    pendingParamSelectionRestore: {
        requestId: number;
        selection: ParamSelectionSnapshot | null;
    } | null;

    /** 选区恢复请求序号（单调递增）。 */
    _paramSelectionRestoreSeq: number;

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

    /**
     * 传输层纪元（单调递增）。播放头所有权在 播放/暂停/停止/seek 之间
     * 交接的瞬间递增；30Hz 播放轮询在派发时携带当时的纪元，fulfilled 时
     * 与当前纪元比对，不一致的响应（跨传输操作的迟到/乱序快照）直接丢弃。
     *
     * 背景：后端预渲染（ONNX 推理）会令 IPC 往返延迟至数十～数百毫秒，
     * 停止→播放的间隙采样（引擎已归零 base/position）或停止前的播放采样
     * 迟到后按旧语义应用，会把 isPlaying 复活/掐灭并把光标改写成 0 或旧
     * 播放位置 —— 即反复播放/暂停/停止时播放光标跳变的主要根源。与
     * `_latestHistoryOpRequestId` / seekPlayhead 的乱序防护同理。
     */
    _transportEpoch: number;

    /**
     * 最近一次 stop/pause 命令**开始瞬间**的真实播放状态（由
     * `stopAudioPlayback.pending` 在乐观置 false 之前捕获）。
     * `stopAudioPlayback` thunk 据此判定 wasPlaying（Stop 是否恢复锚点），
     * 避免任何基于 playhead/anchor 差值的误判恢复（跳变）。
     */
    _stopInterruptedPlayback: boolean;
}
