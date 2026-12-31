/**
 * Curve-data section of the piano-roll model: selection state, parameter view
 * fetch, loudness snapshot and warp, waveform repaint, clip lists and frame assembly.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useAppSelector } from "../../../../../app/hooks";
import { setTrackStateRemote } from "../../../../../features/session/thunks/trackThunks";
import { isParamBlockLayerVisible } from "../../../../../features/session/sessionSlice/settings";
import { resolvePitchBridgeScopes } from "../../../../../features/hostPitchBridge/scope";
import { clipWaveformGain } from "../../../timeline/clipGain";
import { selectionBoundingSpan } from "../../paramSelection";
import { usePianoRollData } from "../../usePianoRollData";
import {
    analysisWindowStatus,
    projectionForClip,
    audibleSourceWindow,
} from "../../paramBlockProjection";
import { reportParamBlockDiagnostic } from "../../paramBlockDiagnostics";
import { toParamBlockSourceClip } from "../../paramBlockProjection";
import { makeLoudnessAmplitudeMap } from "../../PianoRollWaveformSurface";
import { useLoudnessCurves, type LoudnessSnapshot } from "../../useLoudnessCurves";
import { createLiveOverrideReader, type LiveOverrideReader } from "../../liveLoudnessOverride";
import { pianoRollViewportBus } from "../../pianoRollViewportBus";
import { createLoudnessGeometryWarp, type LoudnessGeometryWarp } from "../../loudnessGeometryWarp";
import { createRenderLoop, type RenderLoop } from "../../../renderKernel/renderLoop.js";
import {
    selectClipGeometryPreview,
    setPianoRollSelection,
} from "../../../../../features/session/interactionSlice";
import type { ClipGeometrySnapshot } from "../../../../../features/session/clipGeometryTypes";
import { usePianoRollEditSession } from "../usePianoRollEditSession";
import { usePianoRollFrameAssembly } from "../usePianoRollFrameAssembly";
import { useClipPitchHydration } from "../useClipPitchHydration";
import { useMidiImport } from "../useMidiImport";
import type { PianoRollCoreStateResult } from "./usePianoRollCoreState";
import type { PianoRollViewportStateResult } from "./usePianoRollViewportState";

export function usePianoRollCurveState(
    core: PianoRollCoreStateResult,
    viewport: PianoRollViewportStateResult,
) {
    const {
        canvasRef,
        dispatch,
        drawRef,
        editParam,
        effectiveProjectScale,
        effectiveSelectedTrackId,
        fontFamily,
        hostRef,
        hoveredReferenceRootTrackId,
        invalidate,
        paramEditorRef,
        s,
        snapToggleHeld,
        store,
        t,
        themeMode,
        visualPlayheadSecRef,
    } = core;
    const {
        axisCanvasRef,
        childPitchHardDisableReason,
        currentParamDefaultValue,
        dynamicProjectSec,
        groupTrackIds,
        kernelDataRef,
        paramBlockInteractionCurveRef,
        paramViewsRef,
        pitchEnabled,
        pitchHardDisableReason,
        pitchViewRef,
        pxPerBeat,
        pxPerSec,
        pxPerSecRef,
        rootTrack,
        rootTrackId,
        scrollLeft,
        scrollLeftRef,
        valueToY,
        viewSize,
        viewSizeRef,
        visibleReferenceRootTrackIds,
        visibleSecondaryParamIds,
    } = viewport;

    /**
     * 【已删除：`applyViewportFromVerticalScrollbar`（像素 → 值域）】
     *
     * 它的唯一调用者是原生 `scroll` 事件里的竖向对账分支，而那段的成立前提是
     * 「原生 scroller 是竖向事实源」。内核是唯一渲染路径后竖向由内核拥有，值域视口
     * 由宿主的 `onScrollTopFrame` **正向**回写（见上方内核宿主创建处的说明），
     * 反向采纳路径失去存在理由，故随分支一并删除。值域 → 像素方向仍由
     * `syncVerticalScrollbarForViewport` 提供。
     */

    // 编辑会话状态（选区 / 变形叠加 / 光标 / 笔画与平移手势 / 剪贴板槽位 /
    // "笔画进行中"标志）整块在 `usePianoRollEditSession` 里（见该文件头）。
    const {
        selectionRef,
        selectionUi,
        setSelectionUi,
        paramMorphOverlays,
        setParamMorphOverlays,
        canvasCursor,
        setCanvasCursor,
        strokeRef,
        panRef,
        clipboardRef,
        liveEditEndHandlerRef,
        liveEditActiveRef,
    } = usePianoRollEditSession({ dispatch, invalidate, s });

    const {
        paramView,
        authoritySnapshot: paramAuthoritySnapshot,
        getAuthorityWatermark,
        setParamView,
        secondaryParamViews,
        referencePitchViews,
        bumpRefreshToken,
        refreshToken,
        refreshNow,
        refreshSecondaryNow,
        notifyLiveEditEnded,
        isLoading,
    } = usePianoRollData({
        editParam,
        secondaryParamIds: visibleSecondaryParamIds,
        referenceRootTrackIds: visibleReferenceRootTrackIds,
        pitchEnabled,
        // EditPipelineState 已正式声明 paramsEpoch；此前经 `as unknown as` 鸭子类型
        // 读取，字段一旦改名就静默退化成 0、曲线不再跟随时间线重取。
        paramsEpoch: s.paramsEpoch,
        rootTrackId,
        selectedTrackId: effectiveSelectedTrackId,
        scrollLeft,
        // 视口窗口只需要「秒 ↔ 像素」这一个系数。此前传的是 `pxPerBeat` +
        // `secPerBeat`（两者相乘才等于它），于是**改 BPM 会让取数 effect 重跑**、
        // 整条曲线白取一次；换成 pxPerSec 后 BPM 与取数彻底解耦。
        pxPerSec,
        viewWidth: viewSize.w,
        viewSizeRef,
        scrollLeftRef,
        pxPerSecRef,
        invalidate,
    });

    /**
     * 波形「可听结果」映射所需的响度自动化快照（整条工程的 volume 曲线 +
     * 动态目标/原声基线）。
     *
     * 【为什么独立于 paramView】波形的形变与"当前编辑哪个参数"无关 —— 用户在
     * **任何**参数面板都要实时看到音频波形（画一笔音量/动态曲线波形立刻跟着
     * 动）。paramView 只覆盖当前参数且随视口窗口化，撑不起这个语义；快照按
     * 整工程自适应 stride 拉取，滚动/缩放零重取（见 useLoudnessCurves）。
     */
    const loudnessFpMs = paramView?.framePeriodMs ?? 5;
    const loudnessProjectFrames = Math.max(1, Math.ceil((dynamicProjectSec * 1000) / loudnessFpMs));
    const {
        snapshot: loudnessSnapshot,
        analysisPending: loudnessAnalysisPending,
        snapshotFetchSeq: loudnessSnapshotFetchSeq,
        getLatestFetchSeq: getLatestLoudnessFetchSeq,
        flushPending: flushLoudnessPending,
    } = useLoudnessCurves({
        rootTrackId,
        projectFrames: loudnessProjectFrames,
        framePeriodMs: loudnessFpMs,
        liveEditActiveRef,
        paramsEpoch: s.paramsEpoch,
        refreshToken,
    });

    /**
     * live 覆盖读取器（解析按覆盖对象身份缓存，见 `createLiveOverrideReader`）。
     *
     * 【为什么必须缓存】`readLiveOverrideFor` 在波形几何重建的热路径上被反复
     * 调用 —— 几何层按列内增益切片调用幅度映射，一次重建可达数万次（实测
     * 2112 列 × 16 切片 × 2 = 6.8 万次）。若每次询问都 `split` key 再新建视图
     * 对象，仅字符串切分就要吃掉 ~26ms/帧 —— 用户报告的「编辑音量/动态时
     * 卡顿」。读取器把稳态压缩成一次身份比较，零分配。
     */
    const liveOverrideReaderRef = useRef<LiveOverrideReader | null>(null);
    if (liveOverrideReaderRef.current === null) {
        liveOverrideReaderRef.current = createLiveOverrideReader();
    }

    /**
     * 把 live 覆盖读成 LoudnessLiveCurve（按作用域判定参数归属，按**当前窗口**投影）。
     *
     * 【为什么需要窗口】live 覆盖是绝对帧缓冲，投影到哪个窗口由调用方决定；这里用
     * 当前参数窗口，与曲线层看到的完全是同一份数据（同一个投影缓存条目）。
     * 视图对象由 `createLiveOverrideReader` 按 (覆盖, 窗口, 缓冲版本) 缓存。
     */
    const readLiveOverrideFor = useCallback((param: "volume" | "dyn") => {
        return (
            liveOverrideReaderRef.current?.read(
                param,
                liveEditOverrideRef.current,
                paramViewRef.current,
            ) ?? null
        );
        // eslint-disable-next-line react-hooks/exhaustive-deps -- 两个 ref 都是稳定引用（reader 在下方惰性创建、live 覆盖由 useLiveParamEditing 持有并就地更新）；加入依赖不会让回调更正确，反而会在每次渲染换掉引用、使幅度映射的几何缓存键失效
    }, []);

    /**
     * 波形响度映射的修订号（ref，**不触发 React 渲染**）。
     *
     * 绘制中的 live 覆盖写在 ref 上，幅度映射内部用延迟取值读它，因此函数引用
     * 不变也能产出不同结果 —— 几何缓存若只按引用比较会误判"没变"，
     * 绘制中的曲线就画不上去。这里用 ref 累加计数、映射通过 `revision()`
     * 惰性读取：若改成 state，拖动时每次 pointermove 都会重渲染整块面板。
     */
    const loudnessWaveformRevisionRef = useRef(0);

    /**
     * 时间轴几何手势的「按下时几何」快照。
     *
     * 状态住在 Redux interaction 切片：内置窗口与独立窗口读同一个 source of
     * truth，卫星窗口不再依赖自己的模块级总线实例。选择器只订阅 origin，
     * 不订阅整片 interaction，避免加载状态等变化带动整块面板重渲染。
     */
    const clipGeometryPreview = useAppSelector(selectClipGeometryPreview);
    /**
     * 本地保留的手势起点快照。
     *
     * interaction 里的 preview 在 end 时立刻变 null，但映射必须保留到权威快照
     * 追上（warpSettled）才能撤下 —— 否则松手瞬间会闪回旧基线。因此这里只把
     * begin 的值搬进本地 state，end 后保留；warpSettled 那一次渲染再清空。
     */
    const [clipGeometryPreviewOrigin, setClipGeometryPreviewOrigin] = useState<
        readonly ClipGeometrySnapshot[] | null
    >(null);

    /**
     * 收尾期的「基线溯源基准」：手势结束**之前**最后落地的那份快照的溯源键。
     *
     * 【为什么不能用取数序号】提交会先 `checkpointHistory()` 递增 `paramsEpoch`
     * （早于后端写入），而取数序号在**发出**时（`useLoudnessCurves` 的
     * `fetchReqIdRef`）就推进 —— 水位与"这份数据反映哪份几何"必然错拍，
     * 于是映射时而提前撤下（闪一下）、时而过晚撤下（新基线被再搬一次）。
     *
     * 溯源键是**事实**：拖拽期间后端几何被冻结 ⇒ 键恒定；提交写回后端后键必变。
     * 于是"键变了"当且仅当"这份基线反映新几何"。判定在**渲染期**完成（见
     * `warpSettled`），撤下与快照落地因此落在同一个 React 提交里，
     * 结构上不存在"新快照 × 旧映射"或"旧快照 × 无映射"的中间帧。
     */
    const warpBasisKeyRef = useRef<string | null>(null);
    /** 键不可用时的退化基准（快照对象身份），见 `warpSettled`。 */
    const warpBasisSnapshotRef = useRef<LoudnessSnapshot | null>(null);
    /** 手势是否已结束、正在等权威快照追上。 */
    const warpSettlingRef = useRef(false);

    /**
     * 手势结束边沿：`origin` 从非 null 变 null 时进入「等权威快照追上」态。
     *
     * 【为什么不在结束回调里直接撤映射】提交之后、权威快照回来之前，映射仍是
     * 把基线搬到新位置的唯一正确来源；立即撤下会闪回旧基线。撤下交给
     * `warpSettled`（渲染期判定，与快照落地同批）。
     *
     * 【初次挂载 null → null 不置 settling】否则新开的卫星窗口会误以为刚结束
     * 一场手势，把第一份合法快照当成「已追上」。
     */
    const hadClipGeometryPreviewRef = useRef(false);
    /** 手势结束边沿需要一个额外的渲染来让 warpSettled 读到 settling=true。 */
    const [, bumpWarpSettlingRender] = useState(0);
    useEffect(() => {
        const active = clipGeometryPreview !== null;
        if (active) {
            warpSettlingRef.current = false;
            setClipGeometryPreviewOrigin(clipGeometryPreview.origin);
        } else if (hadClipGeometryPreviewRef.current) {
            warpSettlingRef.current = true;
            // ref 本身不触发渲染；强制一次，让同一帧的 loudnessGeometryWarp 看到
            // 「手势已结束、等待权威快照」的状态。
            bumpWarpSettlingRender((value) => value + 1);
        }
        hadClipGeometryPreviewRef.current = active;
    }, [clipGeometryPreview]);

    /**
     * 当前生效的几何映射（渲染期同步的 ref 镜像，见文件内既有的同款模式）。
     *
     * 幅度映射以 provider 惰性读取它，因此映射对象的**引用**保持不变（几何缓存与
     * 组件 memo 不会因它而重建），而变化由查表键里的映射身份比较捕捉
     * （见 `makeLoudnessAmplitudeMap` 的 `warp` 说明）。
     */
    const loudnessWarpRef = useRef<LoudnessGeometryWarp | null>(null);
    const readLoudnessWarp = useCallback(() => loudnessWarpRef.current, []);

    /**
     * 波形重绘的**帧内合并**调度（与曲线层同用 `renderKernel/renderLoop` 语义）。
     *
     * 【为什么需要】一次全量重建要重算两千余列 × 16 切片的包络并上传数百 KB
     * 顶点（实测典型窗口 ~2.7ms）。而绘制中的 live 覆盖在**同一帧内可能被更新
     * 多次**：手绘工具会把一个 `pointermove` 的 coalesced 采样全部展开处理
     * （`usePianoRollInteractions` 的 `flushPendingMoves`），高刷鼠标 / 笔一帧
     * 可积 2~8 个采样。此前每个采样都**同步**强制提交一次全量重建 —— 单帧
     * 8~30ms 的几何工作，正是用户报告的"编辑音量/动态时卡顿"。
     *
     * 改为标脏 + rAF 合并后一帧至多重建一次，且与曲线层（面板自己的
     * `invalidate()` → 宿主 renderLoop）落在**同一帧**，两层不再错帧。
     *
     * 【为什么不用同帧 `flush()`】滚动路径要求同帧提交，是因为要与原生滚动的
     * DOM 内容层对齐（见 PianoRollWaveformSurface / viewportBus 的契约）。绘制
     * 参数曲线的路径没有随滚动移动的 DOM 层，与曲线层同帧即可。
     */
    const waveformRepaintLoopRef = useRef<RenderLoop | null>(null);
    if (waveformRepaintLoopRef.current === null) {
        waveformRepaintLoopRef.current = createRenderLoop({
            draw: () => pianoRollViewportBus.invalidate(),
        });
    }
    useEffect(() => {
        const loop = waveformRepaintLoopRef.current;
        loop?.start();
        return () => loop?.stop();
    }, []);

    /**
     * 强制重绘参数面板波形（**仅当绘制中的 live 覆盖会改变波形时**）。
     *
     * 必要性：绘制中的响度曲线只写在 `liveEditOverrideRef`（ref 变更不触发
     * React 渲染），而波形面是 memo 组件 + 几何缓存，既收不到 ref 变更、
     * 也不会因 props 未变而重绘。故显式强制重绘一次：总线以同一份投影 force
     * commit，波形图层命中重绘并因修订号变化而重建几何（其余图层内容未变，
     * 开销可忽略）。
     *
     * 【为什么必须按参数过滤】波形画的是「可听结果」
     * （`源峰值 × clip增益×淡化 × volume(t) × dyn增益(t)`，见
     * `makeLoudnessAmplitudeMap`）—— 它**不依赖音高 / 共振峰 / 齿度**等参数。
     * 而波形面的几何重建在总线驱动下是**每次全量**（`WaveformSurface.draw`：
     * 总线驱动的 `canReuse` 恒为 false，见该函数的说明），一次重建要重算
     * 两千余列 × 16 切片的包络。绘制音高时逐帧触发它纯属浪费 —— 一次重建
     * 在参数面板的典型窗口下约 2.7ms（响度映射），叠加曲线自身重绘后会
     * 明显抬高指针帧成本。因此这里用当前 live 覆盖的参数 id 做闸门：
     * 只有编辑 volume / dyn 时才推进修订号并请求重绘。
     *
     * 【与曲线绘制的关系】曲线（选区、绘制中的参数线）由面板自己的
     * `invalidate()` → 宿主帧提交驱动，**不经过本函数**；因此本闸门只影响波形
     * 面，绘制音高时曲线仍然逐帧更新。
     */
    const requestWaveformRepaint = useCallback(() => {
        // 闸门：只有编辑 volume / dyn 时波形才可能变（波形画的是可听结果，
        // 与音高 / 共振峰等参数无关）。判定复用读取器的解析缓存，零分配。
        if (!liveOverrideReaderRef.current?.affectsWaveform(liveEditOverrideRef.current)) {
            return;
        }
        // 修订号在**请求时**推进（不是绘制时）：同一帧内其它路径触发的绘制也要
        // 看到"上次重建之后 live 覆盖变过"，否则几何缓存会误判为可复用。
        loudnessWaveformRevisionRef.current += 1;
        // 绘制请求帧内合并：同一帧内多次请求只重绘一次（见 waveformRepaintLoop）。
        waveformRepaintLoopRef.current?.invalidate();
        // eslint-disable-next-line react-hooks/exhaustive-deps -- liveOverrideReaderRef / waveformRepaintLoopRef 是稳定引用（惰性创建）；live 覆盖经 ref 读取，故本回调必须保持引用稳定（它进入 usePianoRollInteractions 的依赖链）
    }, []);

    /**
     * 参数面板波形的幅度映射（**所有参数统一**）。
     *
     * 把源波形画成**应用响度自动化之后的可听结果**
     * （`源峰值 × clip增益×淡化 × volume(t) × dyn增益(t)`）：
     * - 编辑任何参数时画一笔音量/动态曲线，波形立刻跟着起伏；
     * - 切换参数时波形保持稳定（映射不依赖 editParam），只有曲线叠加层变化；
     * - 音量↔动态互转前后波形逐像素不变 —— 等效性最直观的佐证。
     *
     * 【引用稳定性】该值参与 `WaveformSurface` 的几何缓存键，因此必须 memo：
     * 只在快照对象真正变化时换引用。绘制中的 live 覆盖不改变本对象
     * （延迟取值 + 修订号），由 `requestWaveformRepaint` 驱动重建。
     *
     * 【恒等快化】volume 恒 1 且动态无基线（未使用响度自动化的工程）时
     * `identity = true` → 不挂映射，与时间线及既有行为逐像素一致。
     */
    const pianoRollAmplitudeMap = useMemo(() => {
        if (!loudnessSnapshot || loudnessSnapshot.identity) return undefined;
        if (loudnessSnapshot.volume.length === 0) return undefined;
        return makeLoudnessAmplitudeMap(
            loudnessSnapshot,
            {
                volume: () => readLiveOverrideFor("volume"),
                dyn: () => readLiveOverrideFor("dyn"),
            },
            () => loudnessWaveformRevisionRef.current,
            // 拖拽期间的几何映射：把基线/曲线搬到 clip 的当前位置，消除
            // 「旧位置的基线 × 新位置的峰值」造成的整段错位（见该模块的文件头）。
            readLoudnessWarp,
        );
    }, [loudnessSnapshot, readLiveOverrideFor, readLoudnessWarp]);

    const refreshSecondaryNowRef = useRef(refreshSecondaryNow);
    useEffect(() => {
        refreshSecondaryNowRef.current = refreshSecondaryNow;
    }, [refreshSecondaryNow]);

    useEffect(() => {
        if (!rootTrackId) {
            invalidate();
            return;
        }
        if (visibleSecondaryParamIds.length > 0 || visibleReferenceRootTrackIds.length > 0) {
            void refreshSecondaryNowRef.current();
            return;
        }
        invalidate();
    }, [invalidate, rootTrackId, visibleReferenceRootTrackIds, visibleSecondaryParamIds]);

    const handleRequestEnableCompose = useCallback(() => {
        const rtId = rootTrackId;
        if (!rtId) return;
        dispatch(
            setTrackStateRemote({
                trackId: rtId,
                composeEnabled: true,
            }),
        );
    }, [dispatch, rootTrackId]);

    /*
     * MIDI 导入：对话框状态、导入参数、拖放接入与「导入为 Clip」都归这一个 hook
     * （见 `useMidiImport.ts`）。它自带 15 个 useState 与一条独立通路，与画布、滚动、
     * 绘制没有交集 —— 是面板里少数几个边界清楚、可以整块搬走的功能。
     */
    const {
        clipboardGuid,
        closeLeadingGap,
        fillGaps,
        handleCloseLeadingGapChange,
        handleFillGapsChange,
        handleImportAsClip,
        handleImportBpmAsProjectChange,
        handleImportPositionChange,
        handleImportTargetChange,
        handleImportTempoMapEnabledChange,
        handleImportTempoMapKeySignatureChange,
        handleImportTempoMapTempoChange,
        handleImportTempoMapTimeSignatureChange,
        handleMidiImported,
        handleMultiTrackMergeChange,
        handleNoteBpmModeChange,
        handleOpenMidiDialog,
        handleSpecifiedBpmChange,
        importBpmAsProject,
        importPosition,
        importTargetParamEditor,
        importTargetReaperClipboard,
        importTempoMapEnabled,
        importTempoMapKeySignature,
        importTempoMapTempo,
        importTempoMapTimeSignature,
        midiDialogOpen,
        midiDialogOpenParamsRef,
        midiDialogSourceRef,
        midiPath,
        midiSelRanges,
        midiSelectionAvailable,
        multiTrackMerge,
        noteBpmMode,
        paramEditorMidiDragOver,
        setClipboardGuid,
        setMidiDialogOpen,
        setMidiDialogSelection,
        setMidiPath,
        specifiedBpm,
    } = useMidiImport({ dispatch, paramEditorRef, refreshNow, s, selectionRef, store });

    // 将当前选区发布到 interaction 切片，供主窗口 MenuBar 判断“工程音阶”是否
    // 受 Tempo Map 影响。独立窗口里的参数编辑器发布后经 detachBridge 复制到主窗口。
    // 多选区发布**包围区间**（首段起点 → 末段终点）：该提示只关心"选区覆盖的
    // 时间跨度里有没有音阶变化点"，包围区间是它的保守上界。
    useEffect(() => {
        const sel = selectionUi;
        const bounding = selectionBoundingSpan(sel);
        if (!bounding) {
            dispatch(setPianoRollSelection(null));
            return;
        }
        // 选区已经是帧制：直接发布，不再有任何换算（此前要经 `secPerBeat` 转一道）。
        dispatch(
            setPianoRollSelection({
                startFrame: Math.max(0, bounding.startFrame),
                frameCount: Math.max(1, bounding.frameCount),
                framePeriodMs: paramView?.framePeriodMs ?? 5,
            }),
        );
        return () => {
            dispatch(setPianoRollSelection(null));
        };
    }, [dispatch, selectionUi, paramView?.framePeriodMs]);

    // 获取当前 track 下的所 ?clips，用 ?per-clip 波形叠加绘制
    // 获取轨道组内所有 clips（包含 root 轨道及所有子轨道的 clip）
    const trackClips = useMemo(() => {
        const inGroup = s.clips.filter((c) => groupTrackIds.has(c.trackId));
        if (inGroup.length > 0) return inGroup;
        // 旧工程 / 浏览器 mock 可能没有显式 childTrackIds；此时根轨道本身就是
        // 唯一成员，不能把整组当成空组，否则参数波形与块都会消失。
        const rootId = rootTrackId;
        if (rootId === null) return [];
        return s.clips.filter((c) => c.trackId === rootId);
    }, [s.clips, groupTrackIds, rootTrackId]);
    /**
     * 「REAPER 音高互转」的三个作用域（工具栏菜单直接读这三份 id 列表）。
     *
     * 【为什么在模型里算】作用域的两个输入都在模型内部：当前根轨道**组**的轨道 id
     * （`groupTrackIds`）与参数选区的**帧区间**（`selectionUi`）。把帧换算成秒、
     * 把"与选区重叠"算出来，视图层就只拿到 id 列表 —— 菜单组件因此不必认识轨道树，
     * 也不必知道帧周期。解析本身是纯函数（见 `features/hostPitchBridge/scope`）。
     *
     * 【为什么跟着 `s.clips` 重算】计数要实时：用户在菜单开着的时候切轨道、改选区，
     * 括号里的数字必须跟着变，否则那是一次"看起来对、实际改了另一批片段"的操作。
     */
    const pitchBridgeScopes = useMemo(() => {
        const framePeriodMs = paramView?.framePeriodMs ?? 5;
        const rangesSec =
            selectionUi === null
                ? []
                : selectionUi.map(
                      (range) =>
                          [
                              (range.startFrame * framePeriodMs) / 1000,
                              ((range.startFrame + range.frameCount) * framePeriodMs) / 1000,
                          ] as const,
                  );
        return resolvePitchBridgeScopes({
            clips: s.clips,
            trackIds: groupTrackIds,
            rangesSec,
        });
    }, [groupTrackIds, paramView?.framePeriodMs, s.clips, selectionUi]);

    /**
     * 参数块的 Clip 来源。
     *
     * 参数编辑器画的是“根轨道组”的一条参数线，而参考音频 Clip 在
     * `trackClips` 里；`s.clips` 是**整个工程**的全部 Clip。把二者兜底混用会
     * 在根轨道没有子组时把别的轨道也派生进来；若当前选中轨道暂时没有可解析
     * 的 Clip，又会出现“曲线有数据但块规格为空”。这里只按根轨道组取。
     */
    const paramBlockClips = useMemo(() => {
        if (trackClips.length > 0) return trackClips;
        if (rootTrackId === null) return [];
        return s.clips.filter((clip) => clip.trackId === rootTrackId);
    }, [rootTrackId, s.clips, trackClips]);
    useClipPitchHydration({ dispatch, editParam, session: s, clips: paramBlockClips });

    /** Block spans whose analyzed window still contains the audible window. */
    const paramBlockSyllableSpans = useMemo(() => {
        const byClip = new Map<
            string,
            Array<{ startSec: number; endSec: number; note?: number | null }>
        >();
        for (const clip of paramBlockClips) {
            const activeTake =
                clip.takes?.find((take) => take.id === clip.activeTakeId) ?? clip.takes?.[0];
            const spans = activeTake?.syllableSpansSec ?? clip.syllableSpansSec;
            // Stale windows keep visible spans and only trigger reanalysis.
            // Stale/missing analysis still draws intersecting full-source events.
            if (spans?.length) byClip.set(clip.id, spans);
        }
        return byClip;
    }, [paramBlockClips]);
    useEffect(() => {
        // 【"还没分析"不是缺陷】自动音节分析只在块层可见 + 合成开启时才会被请求
        // （见下方分析批处理）。图层关着时每一条 clip 都处于 `missing` ——
        // 那是**设置**，不是诊断信号；逐条上报只会在日志里刷出上百条
        // `analysis_window_stale`，把真正需要看的 `stale`（有旧结果但窗口
        // 覆盖不到）淹掉。两层判据与下方批处理取同一来源，声明在更后面，
        // 这里按值读取（依赖数组同样按值）。
        if (
            !isParamBlockLayerVisible({
                alwaysShowParamBlocks: s.alwaysShowParamBlocks,
                toolMode: s.toolMode,
                selectToolMode: s.selectToolMode,
                paramLineVisible: pitchEnabled,
            }) ||
            !pitchEnabled
        )
            return;
        for (const clip of paramBlockClips) {
            const take =
                clip.takes?.find((item) => item.id === clip.activeTakeId) ?? clip.takes?.[0];
            const analyzed = take?.syllableAnalysisWindowSec ?? clip.syllableAnalysisWindowSec;
            const spans = take?.syllableSpansSec ?? clip.syllableSpansSec;
            const audible = audibleSourceWindow(projectionForClip(toParamBlockSourceClip(clip)));
            if (analysisWindowStatus(audible, analyzed, spans) !== "current") {
                reportParamBlockDiagnostic({
                    code: "analysis_window_stale",
                    gesture: "layout",
                    rootTrackId,
                    blockId: null,
                    frame: null,
                    detail: JSON.stringify({
                        clipId: clip.id,
                        window: [audible.startSec, audible.endSec],
                        analyzed,
                    }),
                });
            }
        }
    }, [
        s.alwaysShowParamBlocks,
        s.toolMode,
        s.selectToolMode,
        paramBlockClips,
        pitchEnabled,
        rootTrackId,
    ]);

    /** Drag-time loudness warp from the frozen geometry to the current one. */
    const loudnessSnapshotKey = loudnessSnapshot?.baselineKey ?? null;
    // 非收尾期：基准跟随最新快照。拖拽期间后端几何被冻结，期间落地的快照同样是
    // "按下之前"的几何，对它可以安全地继续套用映射（不 re-base 会让映射平白失效）。
    if (!warpSettlingRef.current) {
        warpBasisKeyRef.current = loudnessSnapshotKey;
        warpBasisSnapshotRef.current = loudnessSnapshot;
    }
    /**
     * 收尾是否已完成：手势结束**之后**才落地的一份快照带回了不同的溯源键
     * （= 它反映的是新几何）。
     *
     * 键不可用（后端从未组装过基线）时退化为「快照换了对象即算追上」—— 该路径下
     * 后端没有可比对的几何信息，且基线本身也多半为空（映射在画面上无作用）。
     */
    const warpSettled =
        warpSettlingRef.current &&
        (warpBasisKeyRef.current !== null && loudnessSnapshotKey !== null
            ? loudnessSnapshotKey !== warpBasisKeyRef.current
            : loudnessSnapshot !== warpBasisSnapshotRef.current);

    const loudnessGeometryWarp = useMemo(() => {
        if (clipGeometryPreviewOrigin === null || warpSettled) return null;
        return createLoudnessGeometryWarp({
            origin: clipGeometryPreviewOrigin,
            clips: trackClips,
            framePeriodMs: loudnessFpMs,
            lockParamLines: s.lockParamLinesEnabled,
            amplitudeGainOf: (clip) =>
                clipWaveformGain(clip as { gain?: number; clip_gain?: number }),
        });
    }, [
        clipGeometryPreviewOrigin,
        trackClips,
        s.lockParamLinesEnabled,
        loudnessFpMs,
        // 快照对象本身**不是**依赖：映射只由"按下时几何 + 当前几何"决定，快照换了
        // 对象而键没变（拖拽期间后端几何被冻结时的重取）不该让映射重算。
        // 需要跟着快照变化的那一件事 —— 收尾判据 `warpSettled` —— 已在依赖里。
        warpSettled,
    ]);

    // 收尾完成 ⇒ 清掉本地收尾标记。手势快照本身由 interaction.end 统一清空，
    // 这里不再持有第二份可写的 origin 状态（否则独立窗口会各自清各自的副本）。
    useEffect(() => {
        if (!warpSettled) return;
        warpSettlingRef.current = false;
        setClipGeometryPreviewOrigin(null);
    }, [warpSettled]);

    /**
     * 映射变化 ⇒ **渲染期**推进修订号。
     *
     * 【为什么必须在渲染期】映射引用在渲染期写入 `loudnessWarpRef`（读取方在绘制期
     * 惰性读取），而修订号此前在被动 effect 里推进 —— 两者不同步：`WaveformSurface`
     * 的 layout effect 会在同一次提交里同步全量重建，它读到的将是「新映射 / 旧修订号」，
     * 几何缓存据此误判"可复用"从而画出上一帧的顶点。这里把修订号与引用一起在渲染期
     * 更新，任何一次绘制看到的 `(amplitudeMap, revision)` 都与当前映射一致。
     * 重绘**请求**仍交给下面的 effect（那只影响"什么时候画"，不影响"画得对不对"）。
     */
    const warpRevisionRef = useRef<LoudnessGeometryWarp | null>(null);
    if (warpRevisionRef.current !== loudnessGeometryWarp) {
        warpRevisionRef.current = loudnessGeometryWarp;
        loudnessWaveformRevisionRef.current += 1;
    }
    // 渲染期同步镜像（本文件既有的取值新鲜度模式：读取方在绘制期惰性读取）。
    loudnessWarpRef.current = loudnessGeometryWarp;

    /**
     * 映射变化 ⇒ 请求一次重绘。
     *
     * 【为什么不能只靠 rows 变化】拖拽期间 `rows` 确实每帧都换（几何跟着走），
     * 但映射的变化源不止几何：手势结束、锁定参数线开关、以及"等权威快照追上"的
     * 收尾，都可能在 `rows` 不变的情况下换掉映射。少了这一步，那些帧会停在旧映射
     * 上（画面与数据不一致）。
     */
    const lastLoudnessWarpRef = useRef<LoudnessGeometryWarp | null>(null);
    useEffect(() => {
        if (lastLoudnessWarpRef.current === loudnessGeometryWarp) return;
        lastLoudnessWarpRef.current = loudnessGeometryWarp;
        waveformRepaintLoopRef.current?.invalidate();
    }, [loudnessGeometryWarp]);

    // 帧装配（轴投影 → 峰值 → live 覆盖 → 曲线/选区图层 → `drawRef.current`）整块在
    // `usePianoRollFrameAssembly` 里（见该文件头）。调用点必须留在原位：`useClipsPeaksForPianoRoll`
    // 与 `useLiveParamEditing` 由它调用，状态槽与 effect 顺序取决于这个位置。
    const {
        prTickAxis,
        clipPeaks,
        paramViewRef,
        liveEditOverrideRef,
        ensureLiveEditBase,
        applyDenseToLiveEdit,
        resetLiveEditPreview,
        clearLiveEditOverride,
        commitStroke,
        onParamCommitSucceeded,
    } = usePianoRollFrameAssembly({
        s,
        t,
        themeMode,
        fontFamily,
        pxPerSec,
        pxPerBeat,
        scrollLeft,
        viewSize,
        editParam,
        // 视图菜单的显示开关（持久化在 UI 设置里，不进工程）。
        clipPitchOverlayVisible: s.showClipPitchOverlay,
        currentParamDefaultValue,
        pitchEnabled,
        pitchHardDisableReason,
        childPitchHardDisableReason,
        effectiveProjectScale,
        trackClips,
        groupTrackIds,
        rootTrackId,
        rootTrack,
        visibleReferenceRootTrackIds,
        visibleSecondaryParamIds,
        hoveredReferenceRootTrackId,
        snapToggleHeld,
        paramView,
        authoritySnapshot: paramAuthoritySnapshot,
        getAuthorityWatermark,
        paramBlockInteractionCurveRef,
        setParamView,
        secondaryParamViews,
        referencePitchViews,
        bumpRefreshToken,
        notifyLiveEditEnded,
        loudnessAnalysisPending,
        loudnessSnapshotFetchSeq,
        getLatestLoudnessFetchSeq,
        flushLoudnessPending,
        selectionRef,
        clipboardRef,
        paramViewsRef,
        pitchViewRef,
        paramMorphOverlays,
        pxPerSecRef,
        scrollLeftRef,
        viewSizeRef,
        visualPlayheadSecRef,
        canvasRef,
        axisCanvasRef,
        hostRef,
        kernelDataRef,
        drawRef,
        liveEditActiveRef,
        liveEditEndHandlerRef,
        valueToY,
        invalidate,
    });

    return {
        applyDenseToLiveEdit,
        bumpRefreshToken,
        canvasCursor,
        clearLiveEditOverride,
        clipPeaks,
        clipboardGuid,
        clipboardRef,
        closeLeadingGap,
        commitStroke,
        ensureLiveEditBase,
        fillGaps,
        getAuthorityWatermark,
        handleCloseLeadingGapChange,
        handleFillGapsChange,
        handleImportAsClip,
        handleImportBpmAsProjectChange,
        handleImportPositionChange,
        handleImportTargetChange,
        handleImportTempoMapEnabledChange,
        handleImportTempoMapKeySignatureChange,
        handleImportTempoMapTempoChange,
        handleImportTempoMapTimeSignatureChange,
        handleMidiImported,
        handleMultiTrackMergeChange,
        handleNoteBpmModeChange,
        handleOpenMidiDialog,
        handleRequestEnableCompose,
        handleSpecifiedBpmChange,
        importBpmAsProject,
        importPosition,
        importTargetParamEditor,
        importTargetReaperClipboard,
        importTempoMapEnabled,
        importTempoMapKeySignature,
        importTempoMapTempo,
        importTempoMapTimeSignature,
        isLoading,
        liveEditActiveRef,
        liveEditOverrideRef,
        midiDialogOpen,
        midiDialogOpenParamsRef,
        midiDialogSourceRef,
        midiPath,
        midiSelRanges,
        midiSelectionAvailable,
        multiTrackMerge,
        noteBpmMode,
        onParamCommitSucceeded,
        panRef,
        paramAuthoritySnapshot,
        paramBlockClips,
        paramBlockSyllableSpans,
        paramEditorMidiDragOver,
        paramView,
        paramViewRef,
        pianoRollAmplitudeMap,
        pitchBridgeScopes,
        prTickAxis,
        requestWaveformRepaint,
        resetLiveEditPreview,
        selectionRef,
        selectionUi,
        setCanvasCursor,
        setClipboardGuid,
        setMidiDialogOpen,
        setMidiDialogSelection,
        setMidiPath,
        setParamMorphOverlays,
        setParamView,
        setSelectionUi,
        specifiedBpm,
        strokeRef,
    };
}

export type PianoRollCurveStateResult = ReturnType<typeof usePianoRollCurveState>;
