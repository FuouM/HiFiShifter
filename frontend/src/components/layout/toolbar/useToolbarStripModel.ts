/**
 * State and handlers behind the main toolbar (`ToolbarStrip`): session selectors,
 * dialog/menu open state, tempo field editing (BPM / beats / scale) and recording labels.
 * Groups under `toolbar/groups/` render from the returned model.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useAppDispatch, useAppSelector } from "../../../app/hooks";
import { shallowEqual } from "react-redux";
import type { RootState } from "../../../app/store";
import { useI18n } from "../../../i18n/I18nProvider";
import { useDevicePixelRatio } from "../../../hooks/useDevicePixelRatio";
import { updateTransportBpm } from "../../../features/session/thunks/transportThunks";
import {
    setProjectTimelineSettingsRemote,
    setProjectBaseScaleRemote,
    setProjectCustomScaleRemote,
} from "../../../features/session/thunks/projectThunks";
import { setBpm, setTempoMap } from "../../../features/session/slices/documentSlice";
import { setTempoMapRemote } from "../../../features/session/thunks/tempoMapThunks";
import {
    computeEffectiveSnap,
    isSnapGestureActive,
    subscribeSnapGesture,
} from "../../../utils/timelineSnapping";
import type { TempoMapScaleData, TempoTimeSignature } from "../../../utils/tempoMap";
import {
    clampBpm,
    effectiveScaleAtSec,
    pointIndexAtSec,
    scaleLikeToScaleData,
    tempoAtSec,
    updateTempoPoint,
} from "../../../utils/tempoMap";
import { SCALE_KEYS, type ScaleLike } from "../../../utils/musicalScales";
import { useNonPassiveWheel } from "../../../utils/useNonPassiveWheel";
import { wheelPolicyAllows } from "../../../utils/wheelPolicy";
import { numericCommitChanged } from "./commitGuards";
import { createFrameCommitter } from "../../../utils/commitOncePerFrame";
import {
    isModifierActive,
    selectKeybinding,
    selectKeybindings,
} from "../../../features/keybindings/keybindingsSlice";
import { openPanelById, selectPanelVisible } from "../../../features/dock/dockApi";
import {
    PANEL_FILE_BROWSER,
    PANEL_NOTEBOOK,
    PANEL_UNDO_HISTORY,
} from "../../dock/registerBuiltinPanels";
import { store } from "../../../app/store";
import { saveRecordingSettings } from "../../../features/recording/recordingSlice";
import type { RecordingSettings } from "../../../services/api/recording";
import { selectIsPlaying, selectPlayheadSec } from "../../../features/session/selectors/transport";
import {
    selectAutoCrossfadeEnabled,
    selectAutoScrollEnabled,
    selectAutoScrollMode,
    selectIgnoreGrouping,
    selectMetronomeAccent,
    selectMetronomeEnabled,
    selectMetronomeGain,
    selectMetronomeMode,
    selectMetronomeSound,
    selectParamEditorSeekPlayheadEnabled,
    selectParamEditorTimelineClickSelectTrackEnabled,
    selectPlayheadZoomEnabled,
    selectRippleEnabled,
    selectRippleScope,
    selectSnapEnabled,
    selectSplitTransitionEnabled,
} from "../../../features/session/selectors/editorPrefs";
import {
    selectBeats,
    selectBpm,
    selectGrid,
    selectProject,
    selectTempoMap,
} from "../../../features/session/selectors/document";
import {
    selectHistoryRedoDepth,
    selectHistoryUndoDepth,
} from "../../../features/session/selectors/editPipeline";

/** ActionBar 实际消费的 session 字段子集（配合 shallowEqual 阻断播放轮询的重渲染）。
 *  新增消费字段时必须同步补充到这里。 */
const selectActionBarSession = (state: RootState) => {
    return {
        // 撤销/重做按钮的可用性（后端 history_state 事件驱动的镜像）
        historyRedoDepth: selectHistoryRedoDepth(state),
        historyUndoDepth: selectHistoryUndoDepth(state),
        autoCrossfadeEnabled: selectAutoCrossfadeEnabled(state),
        autoScrollEnabled: selectAutoScrollEnabled(state),
        autoScrollMode: selectAutoScrollMode(state),
        beats: selectBeats(state),
        bpm: selectBpm(state),
        grid: selectGrid(state),
        ignoreGrouping: selectIgnoreGrouping(state),
        metronomeAccent: selectMetronomeAccent(state),
        metronomeEnabled: selectMetronomeEnabled(state),
        metronomeGain: selectMetronomeGain(state),
        metronomeMode: selectMetronomeMode(state),
        metronomeSound: selectMetronomeSound(state),
        paramEditorSeekPlayheadEnabled: selectParamEditorSeekPlayheadEnabled(state),
        paramEditorTimelineClickSelectTrackEnabled:
            selectParamEditorTimelineClickSelectTrackEnabled(state),
        playheadSec: selectPlayheadSec(state),
        playheadZoomEnabled: selectPlayheadZoomEnabled(state),
        project: selectProject(state),
        rippleEnabled: selectRippleEnabled(state),
        rippleScope: selectRippleScope(state),
        snapEnabled: selectSnapEnabled(state),
        splitTransitionEnabled: selectSplitTransitionEnabled(state),
        tempoMap: selectTempoMap(state),
    };
};

export function useToolbarStripModel(variant: "desktop" | "sheet") {
    const dispatch = useAppDispatch();
    // 与 `AppToolbar` 同一口径：分隔线宽度取整数个物理像素。
    // 主工具栏没有套 `AppToolbar`（它需要按功能组换行），因此必须自己把
    // `--hs-toolbar-hairline` 放在根上；否则 `AppToolbarSeparator` 会退回 1px
    // CSS —— 在 Windows 125% / 150% 下就是 1.25 / 1.5 个物理像素，边缘发虚。
    const dpr = useDevicePixelRatio();
    // 只选取本组件实际消费的字段子集并以 shallowEqual 比较：播放期间
    // runtime.playbackPositionSec 每 ~33ms 变一次，整片 session 的对象引用
    // 随之失效，若直接订阅整片会话状态，本组件（含全部子菜单定义）会以
    // ≥30Hz 重渲染。
    const s = useAppSelector(selectActionBarSession, shallowEqual);
    // runtime 的两个标量单独订阅：runtime 对象随播放轮询每 tick 新建，
    // 但 isPlaying 本身只在播放/暂停时变化。
    const isPlaying = useAppSelector(selectIsPlaying);
    const fileBrowserVisible = useAppSelector(selectPanelVisible(PANEL_FILE_BROWSER));
    const notebookVisible = useAppSelector(selectPanelVisible(PANEL_NOTEBOOK));
    const recording = useAppSelector((state: RootState) => state.recording);
    const paramFineAdjustKb = useAppSelector((state) =>
        selectKeybinding(state, "modifier.paramFineAdjust"),
    );
    const { t, tf } = useI18n();

    const [pitchSnapOpen, setPitchSnapOpen] = useState(false);
    const [snapSettingsOpen, setSnapSettingsOpen] = useState(false);
    const [splitTransitionOpen, setSplitTransitionOpen] = useState(false);
    const [customScaleOpen, setCustomScaleOpen] = useState(false);
    const [recordingSettingsOpen, setRecordingSettingsOpen] = useState(false);
    /*
     * 工具栏弹出菜单：**全部**是"锚在按钮下方的菜单"（`AppAnchoredMenu`），
     * 与参数编辑器的选择/绘制工具菜单同一种表面。
     *
     * 【为什么不再按指针坐标弹】同一排按钮上的右键菜单，有的贴按钮、有的飘在光标
     * 处，用户学到的"右键会从哪里弹出"就是错的。锚定在按钮下方之后，菜单属于
     * 那枚按钮，与它是不是贴着屏幕右缘无关（夹紧由原语做）。
     */
    const [recordingMenuOpen, setRecordingMenuOpen] = useState(false);
    const recordingMenuAnchorRef = useRef<HTMLDivElement | null>(null);
    const recordingMenuRef = useRef<HTMLDivElement | null>(null);
    const [metronomeMenuOpen, setMetronomeMenuOpen] = useState(false);
    const metronomeMenuAnchorRef = useRef<HTMLDivElement | null>(null);
    const metronomeMenuRef = useRef<HTMLDivElement | null>(null);
    // 「操作记录」面板：右键撤销/重做按钮打开。它是**可停靠面板**，显隐由停靠
    // 布局决定（不再是本组件的局部 state），因此它能被拖到任意位置、与其他面板
    // 合并成标签页，也能被"布局"菜单统一管理。
    const undoButtonRef = useRef<HTMLButtonElement | null>(null);
    const openHistoryPanel = useCallback(() => {
        // 【落点提示：按钮矩形】从撤销/重做按钮打开时，面板浮在按钮**正下方**
        // （下方放不下则翻到上方）—— 用户刚点的按钮就是他的注意力所在，把它丢到
        // 屏幕角落会让人以为没打开。见 `resolveFloatNearRect`。
        const rect = undoButtonRef.current?.getBoundingClientRect() ?? null;
        openPanelById(
            dispatch,
            store.getState,
            PANEL_UNDO_HISTORY,
            rect ? { x: rect.x, y: rect.y, w: rect.width, h: rect.height } : null,
        );
    }, [dispatch]);
    // 按钮 tooltip 里的快捷键提示（跟随用户在快捷键设置中的自定义绑定）。
    // 重做默认绑了两个键，tooltip 要把两个都写出来（`;` 连接）。
    const undoShortcutKb = useAppSelector((state: RootState) =>
        selectKeybindings(state, "edit.undo"),
    );
    const redoShortcutKb = useAppSelector((state: RootState) =>
        selectKeybindings(state, "edit.redo"),
    );

    // ── "拖动时切换吸附"（modifier.clipNoSnap）────────────────────────
    // 时间轴拖拽手势进行中且按住该修饰键时，工具栏吸附按钮临时显示为
    // 取反后的状态（与参数编辑器音高吸附按钮的做法一致）。
    const noSnapKb = useAppSelector((state: RootState) =>
        selectKeybinding(state, "modifier.clipNoSnap"),
    );
    const [snapToggleHeld, setSnapToggleHeld] = useState(false);
    const [snapGestureActive, setSnapGestureActive] = useState(isSnapGestureActive());

    useEffect(() => {
        const kb = noSnapKb;
        const sync = (e: KeyboardEvent | null) => {
            setSnapToggleHeld(e ? isModifierActive(kb, e) : false);
        };
        const onKey = (e: KeyboardEvent) => sync(e);
        const onBlur = () => sync(null);
        window.addEventListener("keydown", onKey as EventListener);
        window.addEventListener("keyup", onKey as EventListener);
        window.addEventListener("blur", onBlur);
        return () => {
            window.removeEventListener("keydown", onKey as EventListener);
            window.removeEventListener("keyup", onKey as EventListener);
            window.removeEventListener("blur", onBlur);
        };
    }, [noSnapKb]);

    useEffect(() => subscribeSnapGesture(() => setSnapGestureActive(isSnapGestureActive())), []);

    // 拖拽手势期间按住修饰键 → 吸附按钮临时显示取反后的状态。
    const effectiveSnapVisual = computeEffectiveSnap(
        s.snapEnabled,
        snapGestureActive && snapToggleHeld,
    );

    const recordingSourceLabel = (() => {
        switch (recording.settings.captureMode) {
            case "loopback":
                return tf("recording_mode_loopback");
            case "application":
                return tf("recording_mode_application");
            default:
                return tf("recording_mode_device");
        }
    })();

    const recordingDeviceLabel = (() => {
        const { captureMode } = recording.settings;
        if (captureMode === "device") {
            // "default" 是后端枚举出的合成项（未本地化），始终显示本地化文案。
            if (recording.settings.sourceDevice === "default") {
                return tf("recording_device_default");
            }
            const device = recording.devices.find(
                (item) => !item.isLoopback && item.id === recording.settings.sourceDevice,
            );
            return device?.name ?? tf("recording_device_default");
        }
        if (captureMode === "loopback") {
            if (
                recording.settings.loopbackDevice === "default" ||
                recording.settings.loopbackDevice === "loopback:default"
            ) {
                return tf("recording_loopback_default");
            }
            const device = recording.devices.find(
                (item) => item.isLoopback && item.id === recording.settings.loopbackDevice,
            );
            return device?.name ?? tf("recording_loopback_default");
        }
        const app = recording.apps.find((item) => item.id === recording.settings.captureAppId);
        return app?.name || recording.settings.captureAppName || tf("recording_application");
    })();

    const recordingTooltip = [
        recording.active
            ? tf("recording_tooltip_stop")
            : recording.countdownRemaining > 0
              ? tf("recording_tooltip_cancel_countdown")
              : tf("recording_tooltip_start"),
        `${tf("recording_source_mode")}: ${recordingSourceLabel}`,
        `${tf("recording_device")}: ${recordingDeviceLabel}`,
    ].join("\n");

    async function applyRecordingSettings(patch: Partial<RecordingSettings>) {
        try {
            await dispatch(saveRecordingSettings({ ...recording.settings, ...patch })).unwrap();
        } catch {
            // 快速设置失败时保持菜单关闭；详细错误仍可在录音设置对话框中查看。
        } finally {
            setRecordingMenuOpen(false);
        }
    }

    function formatBpmValue(value: number): string {
        const normalized = Number(value);
        return Number.isFinite(normalized) ? String(normalized) : "120";
    }

    /** 拍号分子与后端 / Tempo Map 共用的合法区间。 */
    function clampBeats(value: number): number {
        return Math.min(32, Math.max(1, Math.round(value)));
    }

    const [bpmText, setBpmText] = useState(() => formatBpmValue(s.bpm || 120));
    /** 用户正在输入时置位，阻止显示值变化覆写输入草稿。 */
    const [bpmDirty, setBpmDirty] = useState(false);

    /** 拍号分子输入草稿 —— 与 BPM 同一套手感：输入中不回写，失焦/回车提交。 */
    const [beatsText, setBeatsText] = useState(() => String(Math.round(s.beats || 4)));
    /** 用户正在输入时置位，阻止显示值变化覆写输入草稿。 */
    const [beatsDirty, setBeatsDirty] = useState(false);

    // Tempo Map 存在时，BPM 显示为播放头位置的生效速度。
    const displayBpm = useMemo(() => {
        if (s.tempoMap && s.tempoMap.points.length > 0) {
            const at = tempoAtSec(s.tempoMap, s.playheadSec, {
                bpm: s.bpm,
                beatsPerBar: s.beats || 4,
            });
            return at.bpm;
        }
        return s.bpm || 120;
    }, [s.tempoMap, s.playheadSec, s.bpm, s.beats]);

    const displayBeats = useMemo(() => {
        if (s.tempoMap && s.tempoMap.points.length > 0) {
            const at = tempoAtSec(s.tempoMap, s.playheadSec, {
                bpm: s.bpm,
                beatsPerBar: s.beats || 4,
            });
            return at.numerator;
        }
        return Math.round(s.beats || 4);
    }, [s.tempoMap, s.playheadSec, s.bpm, s.beats]);

    // Tempo Map 存在时，拍号分母显示播放头位置的实际值（如 3/8、6/8）；否则为工程基准值。
    const displayDenominator = useMemo(() => {
        if (s.tempoMap && s.tempoMap.points.length > 0) {
            const at = tempoAtSec(s.tempoMap, s.playheadSec, {
                bpm: s.bpm,
                beatsPerBar: s.beats || 4,
            });
            return at.denominator;
        }
        return s.project.timeSignatureDenominator || 4;
    }, [s.tempoMap, s.playheadSec, s.bpm, s.beats, s.project.timeSignatureDenominator]);

    // 工程音阶（无 Tempo Map 时的显示与回退值）。
    const projectScaleLike = useMemo<ScaleLike | null>(
        () =>
            s.project?.useCustomScale && s.project?.customScale
                ? s.project.customScale.notes
                : (s.project?.baseScale ?? "C"),
        [s.project],
    );

    // Tempo Map 存在时，基准音阶显示播放头位置及以前最近变化点的生效音阶。
    const displayScale = useMemo<ScaleLike | null>(() => {
        if (s.tempoMap && s.tempoMap.points.length > 0) {
            return (
                effectiveScaleAtSec(s.tempoMap, s.playheadSec, projectScaleLike ?? undefined) ??
                null
            );
        }
        return projectScaleLike;
    }, [s.tempoMap, s.playheadSec, projectScaleLike]);

    /** 播放头位置最近变化点的自定义音阶名称（用于显示）。 */
    const tempoCustomScaleName = useMemo(() => {
        if (!s.tempoMap || s.tempoMap.points.length === 0) return null;
        for (let i = pointIndexAtSec(s.tempoMap, s.playheadSec); i >= 0; i -= 1) {
            const scale = s.tempoMap.points[i].scale;
            if (scale?.notes && scale.notes.length > 0) {
                return scale.name || scale.notes.join(", ");
            }
            if (scale?.key) return null;
        }
        return null;
    }, [s.tempoMap, s.playheadSec]);

    /** 当前显示音阶是否即工程自定义音阶（显示/选项归并用）。 */
    const displayScaleMatchesProjectCustom = useMemo(() => {
        if (!Array.isArray(displayScale)) return false;
        if (!s.project?.useCustomScale || !s.project?.customScale) return false;
        const a = displayScale;
        const b = s.project.customScale.notes;
        return a.length === b.length && a.every((v, i) => v === b[i]);
    }, [displayScale, s.project]);

    const showTempoCustomScaleItem =
        s.tempoMap != null &&
        s.tempoMap.points.length > 0 &&
        Array.isArray(displayScale) &&
        !displayScaleMatchesProjectCustom;

    const displayScaleSelectValue = Array.isArray(displayScale)
        ? displayScaleMatchesProjectCustom
            ? "__custom__"
            : "__tempo_custom__"
        : typeof displayScale === "string" &&
            (SCALE_KEYS as readonly string[]).includes(displayScale)
          ? displayScale
          : "__custom__";

    const baseScaleWheelOptions = [
        ...SCALE_KEYS,
        ...(s.project?.customScale ? (["__custom__"] as const) : []),
        ...(showTempoCustomScaleItem ? (["__tempo_custom__"] as const) : []),
        "__custom_dialog__",
    ];

    // 显示值变化时同步输入框（渲染期调整，避免 effect 级联渲染）。
    const displayBpmText = formatBpmValue(displayBpm);
    if (!bpmDirty && displayBpmText !== bpmText) {
        setBpmText(displayBpmText);
    }
    // 拍号分子同理：store 值（含播放期间 ~30 Hz 的 transport 轮询触发的重渲染）
    // 不得覆写正在输入的草稿，否则受控输入会把用户键入的中间值顶回去。
    const displayBeatsText = String(Math.round(displayBeats));
    if (!beatsDirty && displayBeatsText !== beatsText) {
        setBeatsText(displayBeatsText);
    }

    /**
     * Tempo Map 存在时：更新从播放头位置开始、往前寻找的最近一个变化点
     * （初始点即工程基准记录，同样参与更新；不再自动新建变化点）。
     */
    const updateTempoPointAtPlayhead = useCallback(
        (patch: {
            bpm?: number;
            timeSignature?: TempoTimeSignature | null;
            scale?: TempoMapScaleData | null;
        }) => {
            if (!s.tempoMap || s.tempoMap.points.length === 0) return null;
            const map = s.tempoMap;
            const idx = pointIndexAtSec(map, s.playheadSec);
            const nextMap = updateTempoPoint(map, map.points[idx].id, patch);
            dispatch(setTempoMap(nextMap));
            void dispatch(setTempoMapRemote(nextMap));
            return nextMap;
        },
        [s.tempoMap, s.playheadSec, dispatch],
    );

    /** 基准音阶变更：有 Tempo Map 时写最近变化点，否则写工程音阶。 */
    const applyBaseScale = useCallback(
        (next: ScaleLike | null, customName?: string) => {
            if (s.tempoMap && s.tempoMap.points.length > 0) {
                updateTempoPointAtPlayhead({ scale: scaleLikeToScaleData(next, customName) });
                return;
            }
            if (next == null) return;
            if (Array.isArray(next)) {
                if (s.project?.customScale) {
                    dispatch(setProjectCustomScaleRemote(s.project.customScale));
                }
                return;
            }
            if ((SCALE_KEYS as readonly string[]).includes(next as string)) {
                dispatch(setProjectBaseScaleRemote(next as (typeof SCALE_KEYS)[number]));
            }
        },
        [s.tempoMap, s.project, dispatch, updateTempoPointAtPlayhead],
    );

    /**
     * BPM 的**落地提交**（每帧最多一次）。
     *
     * 【为什么要合并】一次滚轮手势会产生几十个 wheel 事件，每个事件各提交一次
     * 意味着订阅方（标尺刻度、网格、波形）全量重算几十次 —— 用户看到的就是标尺
     * "抽搐"，且滚得越快越明显。合并到帧粒度后，手势期间画面仍然逐帧跟随
     * （手感不变），但每帧只重算一次。
     */
    const applyBpmCommit = useCallback(
        (value: number) => {
            if (s.tempoMap && s.tempoMap.points.length > 0) {
                updateTempoPointAtPlayhead({ bpm: value });
                return;
            }
            dispatch(setBpm(value));
            void dispatch(updateTransportBpm(value));
        },
        [s.tempoMap, updateTempoPointAtPlayhead, dispatch],
    );
    /** 提交体经 ref 现读：宿主回调只创建一次，闭包捕获会用到旧的 tempoMap。 */
    const applyBpmCommitRef = useRef(applyBpmCommit);
    useEffect(() => {
        applyBpmCommitRef.current = applyBpmCommit;
    }, [applyBpmCommit]);

    const [bpmCommitRef] = useState(() =>
        createFrameCommitter<number>((value) => applyBpmCommitRef.current(value)),
    );
    useEffect(() => {
        return () => {
            // 卸载即手势结束：挂起帧不该在组件销毁后继续向 store 发命令。
            bpmCommitRef.cancel();
        };
    }, [bpmCommitRef]);

    /**
     * 拍号分子滚轮的**落地提交**（每帧最多一次）。
     *
     * 与 BPM 同一纪律：一次滚轮手势可能带来几十个事件，逐事件各发一条
     * `set_project_timeline_settings` 会让线程池、撤销组和整棵订阅树跟着
     * 重算几十次。这里只在帧边界提交最终值，输入文本仍逐事件更新。
     */
    const applyBeatsCommit = useCallback(
        (value: number) => {
            if (s.tempoMap && s.tempoMap.points.length > 0) {
                updateTempoPointAtPlayhead({
                    timeSignature: { numerator: value, denominator: displayDenominator },
                });
                return;
            }
            void dispatch(
                setProjectTimelineSettingsRemote({
                    beatsPerBar: value,
                    timeSignatureDenominator: displayDenominator,
                    gridSize: s.grid,
                }),
            );
        },
        [s.tempoMap, s.grid, displayDenominator, dispatch, updateTempoPointAtPlayhead],
    );
    /** 提交体经 ref 现读：原生 wheel 回调只创建一次，闭包捕获会用到旧设置。 */
    const applyBeatsCommitRef = useRef(applyBeatsCommit);
    useEffect(() => {
        applyBeatsCommitRef.current = applyBeatsCommit;
    }, [applyBeatsCommit]);
    const [beatsCommitRef] = useState(() =>
        createFrameCommitter<number>((value) => applyBeatsCommitRef.current(value)),
    );
    useEffect(() => {
        return () => beatsCommitRef.cancel();
    }, [beatsCommitRef]);
    /** 同一手势内的当前值；React state 在高频 wheel 之间尚未刷新。 */
    const wheelBeatsBaseRef = useRef<number | null>(null);
    const wheelBeatsAtRef = useRef(0);
    /** Escape 会主动 blur；那一次 blur 不得把刚丢弃的草稿又提交回去。 */
    const skipBpmBlurCommitRef = useRef(false);
    const skipBeatsBlurCommitRef = useRef(false);

    /**
     * 滚轮累积的起点。
     *
     * 【为什么不能直接读 `bpmText`】`setBpmText` 是异步的，同一帧内的多个 wheel
     * 事件会读到同一个旧值，各算出同一个"下一格"，连续滚动因此只前进一格。
     * 这里用 ref 持有手势内的当前值；手势结束（提交后静默 200ms）或外部改动时失效。
     */
    const wheelBpmBaseRef = useRef<number | null>(null);
    const wheelBpmAtRef = useRef(0);

    /**
     * BPM 输入的滚轮调值。
     *
     * 【为什么用非被动原生监听】React 的 `onWheel` 是 passive 的，里面的
     * `preventDefault()` 是空操作（本仓库其它数值滚轮控件都用 `useNonPassiveWheel`
     * 或 `useRangeWheelGuard`）：滚轮调值会同时滚动祖先容器，产生第二路视觉位移，
     * 并触发浏览器干预告警。
     */
    const attachBpmWheel = useNonPassiveWheel<HTMLElement>((e) => {
        // 【归属判据】工具栏没有可滚动祖先 ⇒ auto 放行（行为不变）；判据在此是为了
        // 与其余取值控件同一口径，容器将来可滚时不再吃掉滚轮。
        if (!wheelPolicyAllows(e.currentTarget as Element, "auto")) return;
        // 【必须调用】换成非被动原生监听的意义正是让这两句生效：滚轮调值不得同时
        // 滚动祖先容器（ActionBar 自己是 overflow-x-auto），也不得被其它滚轮逻辑
        // 顺带处理。曾经在改写监听方式时把它们一起删掉，结果滚轮既改 BPM 又滚动
        // 容器，产生第二路视觉位移 —— 用户报告的"仍然抽搐"。
        e.preventDefault();
        e.stopPropagation();
        const now = performance.now();
        // 手势起点：距上一次滚轮超过 200ms，或尚未开始过手势。
        if (wheelBpmBaseRef.current === null || now - wheelBpmAtRef.current > 200) {
            const current = Number(bpmText);
            wheelBpmBaseRef.current = Number.isFinite(current) ? current : displayBpm;
        }
        wheelBpmAtRef.current = now;
        const direction = e.deltaY < 0 ? 1 : -1;
        const step = isModifierActive(paramFineAdjustKb, e) ? 0.1 : 1;
        const next = Math.round((wheelBpmBaseRef.current + direction * step) * 1000) / 1000;
        // 与 Tempo Map 变化点一致的 BPM 范围（10-960）。
        const clamped = clampBpm(next);
        if (Math.abs(clamped - wheelBpmBaseRef.current) < 1e-9) return; // 已到边界
        wheelBpmBaseRef.current = clamped;
        // 文本逐事件更新（手感不变，且它不触发标尺重算）；Redux 提交合并到每帧一次。
        setBpmText(formatBpmValue(clamped));
        setBpmDirty(false);
        bpmCommitRef.schedule(clamped);
    });

    function commitBpm(nextText?: string) {
        const raw = (nextText ?? bpmText).trim();
        const next = Number(raw);
        setBpmDirty(false);
        // 取消尚未落地的帧提交：否则失焦 / 回车与 rAF 会发两条同样的命令。
        bpmCommitRef.cancel();
        // 键盘 / 失焦提交结束当前滚轮手势：下一次滚轮从新值重新累积。
        wheelBpmBaseRef.current = null;
        if (!Number.isFinite(next)) {
            setBpmText(formatBpmValue(displayBpm));
            return;
        }
        // 与 Tempo Map 变化点一致的 BPM 范围（10-960）。
        const clamped = clampBpm(next);
        // Focus traversal must have zero side effects: tabbing through a field is
        // not an edit. Compare against the effective value before any command so
        // a no-op blur neither dirties the project nor creates an undo step.
        const current = clampBpm(displayBpm);
        if (!numericCommitChanged(current, clamped)) {
            setBpmText(formatBpmValue(current));
            return;
        }
        applyBpmCommitRef.current(clamped);
        setBpmText(formatBpmValue(clamped));
    }

    /**
     * 拍号分子输入的提交（失焦 / 回车 / 滚轮）。
     *
     * 返回提交后的有效值，让滚轮以同一份基准步进，草稿与 store 不分叉。
     * 滚轮走下面的 `useNonPassiveWheel`：React 的 `onWheel` 是 passive 监听，
     * `preventDefault()` 不会阻止 ActionBar 自己的横向滚动。
     */
    function commitBeats(nextText?: string): number {
        const raw = (nextText ?? beatsText).trim();
        const next = Number(raw);
        setBeatsDirty(false);
        const fallback = clampBeats(displayBeats);
        const clamped = Number.isFinite(next) ? clampBeats(next) : fallback;
        // 取消尚未落地的帧提交：显式提交只发一次，且始终用最终值。
        beatsCommitRef.cancel();
        wheelBeatsBaseRef.current = null;
        setBeatsText(String(clamped));
        if (numericCommitChanged(fallback, clamped)) applyBeatsCommitRef.current(clamped);
        return clamped;
    }

    const attachBeatsWheel = useNonPassiveWheel<HTMLElement>((e) => {
        if (!wheelPolicyAllows(e.currentTarget as Element, "auto")) return;
        e.preventDefault();
        e.stopPropagation();
        if (!Number.isFinite(e.deltaY) || e.deltaY === 0) return;
        const now = performance.now();
        // 与 BPM 同一套手势累加器：同一帧内的多次 wheel 不能都从旧的
        // beatsText 起步，否则连续滚动只前进一格。
        if (wheelBeatsBaseRef.current === null || now - wheelBeatsAtRef.current > 200) {
            const draft = Number(beatsText);
            wheelBeatsBaseRef.current = Number.isFinite(draft)
                ? clampBeats(draft)
                : clampBeats(displayBeats);
        }
        wheelBeatsAtRef.current = now;
        const direction = e.deltaY < 0 ? 1 : -1;
        const next = clampBeats(
            (wheelBeatsBaseRef.current ?? clampBeats(displayBeats)) + direction,
        );
        if (next === wheelBeatsBaseRef.current) return;
        wheelBeatsBaseRef.current = next;
        setBeatsText(String(next));
        setBeatsDirty(false);
        beatsCommitRef.schedule(next);
    });

    function formatRecordingTime(seconds: number): string {
        const total = Math.max(0, Math.floor(seconds));
        const minutes = Math.floor(total / 60);
        const secs = total % 60;
        return `${String(minutes).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
    }

    function recordingErrorMessage(code: string): string {
        // Backend errors may carry a `:detail` suffix (e.g.
        // "recording_error_wasapi_init:0x80004005"); localize the base key.
        const baseKey = code.split(":")[0] ?? code;
        const text = tf(baseKey);
        if (text && text !== baseKey) return text;
        return tf(
            code.startsWith("recording_error_stop")
                ? "recording_error_stop_failed"
                : "recording_error_start_failed",
        );
    }

    // Custom styles for Radix components to match Qt look
    // Note: Radix Themes handles a lot, but we might need overrides for exact pixel matching if needed.
    // For now, we use standard Radix "gray" theme which fits well.

    /*
     * 【两种形态只差排版，不差内容】见文件头。桌面沿用原来的整串类名（像素级不变），
     * sheet 只留 `hs-toolbar` —— 换行、内边距、44px 命中面积全部由 index.css 决定。
     */
    const rootClass =
        variant === "sheet"
            ? "hs-toolbar bg-qt-window text-qt-text"
            : "hs-toolbar min-h-qt-bar-main bg-qt-window border-b border-qt-border px-1 py-1 text-qt-text flex-wrap items-center overflow-hidden";

    return {
        variant,
        applyRecordingSettings,
        dispatch,
        dpr,
        s,
        isPlaying,
        fileBrowserVisible,
        notebookVisible,
        recording,
        t,
        tf,
        pitchSnapOpen,
        setPitchSnapOpen,
        snapSettingsOpen,
        setSnapSettingsOpen,
        splitTransitionOpen,
        setSplitTransitionOpen,
        customScaleOpen,
        setCustomScaleOpen,
        recordingSettingsOpen,
        setRecordingSettingsOpen,
        recordingMenuOpen,
        setRecordingMenuOpen,
        recordingMenuAnchorRef,
        recordingMenuRef,
        metronomeMenuOpen,
        setMetronomeMenuOpen,
        metronomeMenuAnchorRef,
        metronomeMenuRef,
        undoButtonRef,
        openHistoryPanel,
        undoShortcutKb,
        redoShortcutKb,
        snapToggleHeld,
        snapGestureActive,
        effectiveSnapVisual,
        recordingTooltip,
        formatBpmValue,
        clampBeats,
        bpmText,
        setBpmText,
        setBpmDirty,
        beatsText,
        setBeatsText,
        setBeatsDirty,
        displayBpm,
        displayBeats,
        displayDenominator,
        displayScale,
        tempoCustomScaleName,
        showTempoCustomScaleItem,
        displayScaleSelectValue,
        baseScaleWheelOptions,
        updateTempoPointAtPlayhead,
        applyBaseScale,
        bpmCommitRef,
        beatsCommitRef,
        wheelBeatsBaseRef,
        skipBpmBlurCommitRef,
        skipBeatsBlurCommitRef,
        wheelBpmBaseRef,
        attachBpmWheel,
        commitBpm,
        commitBeats,
        attachBeatsWheel,
        formatRecordingTime,
        recordingErrorMessage,
        rootClass,
    };
}

export type ToolbarStripModel = ReturnType<typeof useToolbarStripModel>;
