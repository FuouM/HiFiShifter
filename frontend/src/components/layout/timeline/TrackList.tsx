// 原轨道列表；插件保留选择/混音/算法控制，轨道结构与命名由宿主拥有。
import React, { useEffect, useMemo, useRef, useState } from "react";
import {
    isPluginMode,
    canCreateHostTracks,
    canEditTrackVolume,
} from "../../../services/hostCapabilities";
import { Flex, Box, IconButton } from "@radix-ui/themes";
import { Cross2Icon, PlusIcon } from "@radix-ui/react-icons";
import { shallowEqual } from "react-redux";
import type { TrackInfo } from "../../../features/session/sessionTypes";
import {
    buildPitchAlgoOptions,
    resolvePitchAlgoSelectValue,
} from "../../../features/tracks/pitchAlgoOptions";
import type { Keybinding } from "../../../features/keybindings/types";
import type { MessageKey } from "../../../i18n/messages";
import { formatTemplate } from "../../../i18n/format";
import { useAppSelector } from "../../../app/hooks";
import { useDevicePixelRatio } from "../../../hooks/useDevicePixelRatio";
import { wholeDevicePxLength } from "../../../utils/devicePixelLine";
import {
    GAIN_MAX_LINEAR,
    formatGainDbLabel,
    gainKnobAngleDeg,
    gainToDb,
} from "../../../utils/gainDb";
import { TRACK_ADD_ROW_HEIGHT } from "./constants";
import { AppTooltipBubble } from "../../AppTooltip";
import { TempoMapCornerButton } from "./TempoMapCornerButton";
import { PlayheadTimeReadoutSlot } from "../transport/PlayheadTimeReadoutSlot";
import { computeVisibleTrackWindow } from "./runtime/timelineWindowing";
import { resolveScrollCommitStepPx, shouldCommitScroll } from "./scrollCommit";
import { normalizedTrackColorCss } from "./runtime/timelineCanvasStyle";
import { useAppTheme } from "../../../theme/AppThemeProvider";
import { AppContextMenu } from "../../../ui/Menu";
import { AppSelect, useMenuShortcut } from "../../../ui";
import type { GainAudition } from "../../../features/session/gainAudition";
import {
    aggregateTrackMeters,
    formatPeakLabel,
    isArrowNavigationKey,
    isEditableTarget,
    meterHeightPercent,
    meterZoneClass,
    resolveTrackMeterDisplay,
    TRACK_COLOR_PALETTE_KEYS,
} from "./trackList/trackListModel";
import { useTrackListScrollInput } from "./trackList/useTrackListScrollInput";
import { useTrackReorderDrag } from "./trackList/useTrackReorderDrag";
import { useTrackVolumeControls } from "./trackList/useTrackVolumeControls";
import { selectTrackMeters } from "../../../features/session/selectors/document";
import { selectVslibAvailable } from "../../../features/session/selectors/editorPrefs";

type TrackListProps = {
    t: (key: MessageKey) => string;
    tracks: TrackInfo[];
    selectedTrackId: string | null;
    rowHeight: number;
    setRowHeight?: React.Dispatch<React.SetStateAction<number>>;
    verticalZoomKb?: Keybinding;
    paramFineAdjustKb: Keybinding;
    trackVolumeUi: Record<string, number>;
    onSelectTrack: (trackId: string) => void;
    onRemoveTrack: (trackId: string) => void;
    onMoveTrack: (payload: {
        trackId: string;
        targetIndex: number;
        parentTrackId: string | null;
    }) => void;
    /** “复制拖动”修饰键：按住时拖拽轨道头 = 在放置位置克隆轨道。 */
    copyDragKb?: Keybinding;
    onDuplicateTrackTo?: (payload: {
        trackId: string;
        targetIndex: number;
        parentTrackId: string | null;
    }) => void;
    onToggleMute: (trackId: string, nextMuted: boolean) => void;
    onToggleSolo: (trackId: string, nextSolo: boolean) => void;
    onToggleCompose: (trackId: string, nextComposeEnabled: boolean) => void;
    onVolumeUiChange: (trackId: string, nextVolume: number) => void;
    onVolumeCommit: (
        trackId: string,
        nextVolume: number,
        previewGestureId?: string,
    ) => Promise<unknown> | void;
    /** 拖动/滚轮期间的可丢弃试听；缺省 = 只写 Redux（测试/旧调用方）。 */
    audition?: GainAudition;
    onAddTrack: () => void;
    onCreateTrackBelow?: (trackId: string) => void;
    onTrackColorChange?: (trackId: string, color: string) => void;
    onAlgoChange?: (trackId: string, algo: string) => void;
    onTrackNameChange?: (trackId: string, name: string) => void;
    onDuplicateTrack?: (trackId: string) => void;
    onScrollTopChange?: (scrollTop: number) => void;
    /** 外部持有该滚动容器的 ref，用于同步右侧轨道区的竖向滚动。 */
    listScrollRef?: React.MutableRefObject<HTMLDivElement | null>;
    /** 顶部角落高度（与右侧时间标尺对齐；Tempo Map 行可见时增高）。 */
    headerHeight?: number;
    /** 底部占位条高度（= 右侧时间轴水平滚动条的占用高度，由 TimelinePanel
     * 实测传入）。轨道头列表底部留出同高空间后，两侧竖直滚动范围一致，
     * 滚动到底时轨道行与时间轴区域严格对齐。 */
    bottomGutterHeightPx?: number;
};

const TrackListInner: React.FC<TrackListProps> = ({
    t,
    tracks,
    selectedTrackId,
    rowHeight,
    setRowHeight,
    verticalZoomKb,
    paramFineAdjustKb,
    trackVolumeUi,
    onSelectTrack,
    onRemoveTrack,
    onMoveTrack,
    copyDragKb,
    onDuplicateTrackTo,
    onToggleMute,
    onToggleSolo,
    onToggleCompose,
    onVolumeUiChange,
    onVolumeCommit,
    audition,
    onAddTrack,
    onCreateTrackBelow,
    onTrackColorChange,
    onAlgoChange,
    onTrackNameChange,
    onDuplicateTrack,
    onScrollTopChange,
    listScrollRef,
    headerHeight = 48,
    bottomGutterHeightPx = 0,
}) => {
    const listRef = useRef<HTMLDivElement | null>(null);
    // 电平表数据由本组件**自行订阅**：电平条是 trackMeters 的唯一消费方，播放中
    // 每 33ms 一事件。此前它从 TimelinePanel 一路传下来，面板选择器因此把它纳入
    // 浅比较 —— 每次事件连 2000 行的面板主体一起重渲染。改成本组件叶子订阅后
    // （同文件电平表叶子订阅的先例），重渲染范围收敛到轨道头本身，
    // 面板主体不再陪跑。
    const trackMeters = useAppSelector(selectTrackMeters, shallowEqual);
    /** 当前 dpr：渲染期写出的物理像素细线用它，并在 dpr 变化时触发重渲染。 */
    const dpr = useDevicePixelRatio();
    // 轨道头色条/取色预览需要和时间线画布同一套主题化轨道色。
    const { mode, fontFamily } = useAppTheme();
    const darkMode = mode === "dark";
    // vslib 可用性：不可用（或尚未探测到）时算法下拉里不出现 vslib。
    const vslibAvailable = useAppSelector(selectVslibAvailable);

    // 轨道颜色选择器弹出状态。
    const [colorPickerTrackId, setColorPickerTrackId] = useState<string | null>(null);

    // 轨道名称行内编辑状态。
    const [editingTrackId, setEditingTrackId] = useState<string | null>(null);
    const [editingName, setEditingName] = useState("");
    const nameInputRef = useRef<HTMLInputElement | null>(null);
    function beginTrackNameEdit(trackId: string) {
        if (isPluginMode()) return;
        const track = tracks.find((entry) => entry.id === trackId);
        if (!track) return;
        setEditingTrackId(trackId);
        setEditingName(track.name);
        setTimeout(() => {
            nameInputRef.current?.select();
        }, 0);
    }

    // F2 in the hidden timeline tree opens the same inline editor as a
    // double-click on the visible track name.
    useEffect(() => {
        const onBegin = (event: Event) => {
            const trackId = (event as CustomEvent<{ trackId?: string }>).detail?.trackId;
            if (trackId) beginTrackNameEdit(trackId);
        };
        window.addEventListener("hifi:beginTrackInlineEdit", onBegin);
        return () => window.removeEventListener("hifi:beginTrackInlineEdit", onBegin);
        // beginTrackNameEdit reads the current tracks array; re-bind when it changes.
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [tracks]);

    // 轨道右键菜单状态。
    const [trackCtxMenu, setTrackCtxMenu] = useState<{
        x: number;
        y: number;
        trackId: string;
    } | null>(null);
    const [listScrollTop, setListScrollTop] = useState(0);
    /**
     * 上一次真正提交给 `setListScrollTop` 的位置。
     *
     * 【为什么要单独记一份】量化判据必须拿"上次提交值"当基准。若拿上一帧值比，
     * 每帧的小位移永远达不到阈值，窗口化会彻底停更（见 `scrollCommit` 的单测）。
     * 用 ref 而不是 state：它只服务于判定，不需要触发渲染。
     */
    const listScrollTopCommittedRef = useRef(0);
    const [listViewportHeight, setListViewportHeight] = useState(0);

    // 轨道右键菜单的快捷键提示（随用户在快捷键设置中的自定义绑定实时变化）。
    const trackAddShortcut = useMenuShortcut("track.add");
    const trackCloneShortcut = useMenuShortcut("track.clone");
    const trackDeleteShortcut = useMenuShortcut("track.delete");

    function commitTrackName() {
        if (!editingTrackId) return;
        const trimmed = editingName.trim();
        if (trimmed && onTrackNameChange) {
            onTrackNameChange(editingTrackId, trimmed);
        }
        setEditingTrackId(null);
    }

    // 名称编辑中：点击输入框以外的任意位置都视为确认并退出编辑。
    // 时间轴画布等区域会在自身的 pointerdown 处理里 preventDefault，
    // 导致输入框收不到 blur 事件；因此这里用 window 捕获阶段的全局
    // 监听兜底，保证点击界面任何其他位置都能确认并退出编辑框。
    const commitTrackNameRef = useRef(commitTrackName);
    useEffect(() => {
        commitTrackNameRef.current = commitTrackName;
    });
    useEffect(() => {
        if (!editingTrackId) return;
        const handler = (e: PointerEvent) => {
            const target = e.target as Node | null;
            if (target && nameInputRef.current?.contains(target)) return;
            commitTrackNameRef.current();
        };
        window.addEventListener("pointerdown", handler, true);
        return () => window.removeEventListener("pointerdown", handler, true);
    }, [editingTrackId]);

    // 点击其他区域关闭颜色选择器。
    useEffect(() => {
        if (!colorPickerTrackId) return;
        const handler = (e: PointerEvent) => {
            const target = e.target as HTMLElement | null;
            if (target?.closest?.("[data-track-color-picker]")) return;
            setColorPickerTrackId(null);
        };
        window.addEventListener("pointerdown", handler, true);
        return () => window.removeEventListener("pointerdown", handler, true);
    }, [colorPickerTrackId]);

    const parentById = useMemo(() => {
        const m = new Map<string, string | null>();
        for (const tr of tracks) {
            m.set(tr.id, tr.parentId ?? null);
        }
        return m;
    }, [tracks]);

    /** 根轨道数量。*/
    const rootTrackCount = useMemo(
        () => tracks.filter((t) => (t.parentId ?? null) == null).length,
        [tracks],
    );

    const backendTrackVolumeById = useMemo(() => {
        const out: Record<string, number> = {};
        for (const tr of tracks) {
            out[tr.id] = Math.max(0, Math.min(GAIN_MAX_LINEAR, Number(tr.volume ?? 1)));
        }
        return out;
    }, [tracks]);

    const currentTrackVolumeById = useMemo(() => {
        const out: Record<string, number> = {};
        for (const tr of tracks) {
            const backendVolume = Math.max(0, Math.min(GAIN_MAX_LINEAR, Number(tr.volume ?? 1)));
            const uiOverride = trackVolumeUi[tr.id];
            out[tr.id] = Number.isFinite(uiOverride)
                ? Math.max(0, Math.min(GAIN_MAX_LINEAR, uiOverride))
                : backendVolume;
        }
        return out;
    }, [tracks, trackVolumeUi]);

    const aggregatedTrackMeters = useMemo(
        () => aggregateTrackMeters(tracks, trackMeters),
        [tracks, trackMeters],
    );

    const meterDisplayByTrackId = useMemo(
        () =>
            resolveTrackMeterDisplay(
                tracks,
                aggregatedTrackMeters,
                backendTrackVolumeById,
                parentById,
            ),
        [aggregatedTrackMeters, backendTrackVolumeById, parentById, tracks],
    );

    /**
     * 判断是否不允许删除该轨道。
     * 当该轨道是根轨道且只剩最后一个根轨道时，禁止删除（否则会导致零轨道）。
     * 子轨道的删除不会导致零轨道，始终允许。
     */
    function isLastRootTrack(trackId: string): boolean {
        if (rootTrackCount > 1) return false;
        const track = tracks.find((t) => t.id === trackId);
        return !!track && (track.parentId ?? null) == null;
    }

    const { dragRef, dragUi, setDragUi, startTrackReorderDrag } = useTrackReorderDrag({
        listRef,
        tracks,
        parentById,
        rowHeight,
        copyDragKb,
        onMoveTrack,
        onDuplicateTrackTo,
    });
    const {
        volumeCommitTimersRef,
        volumeTooltipPos,
        setVolumeHoveredTrackId,
        setVolumeTooltipPos,
        queueVolumeTooltipPos,
        editingGainTrackId,
        editingGainValue,
        setEditingGainValue,
        editingGainWidthPx,
        editingGainInputRef,
        clearPendingVolumeCommit,
        scheduleVolumeCommit,
        beginTrackGainEdit,
        commitTrackGainEdit,
        cancelTrackGainEdit,
        beginVolumeKnobDrag,
        buildVolumeTooltip,
        volumeTooltipText,
        showVolumeTooltip,
    } = useTrackVolumeControls({
        t,
        tracks,
        fontFamily,
        paramFineAdjustKb,
        currentTrackVolumeById,
        onVolumeUiChange,
        onVolumeCommit,
        audition,
    });
    const { startPanPointerLocal } = useTrackListScrollInput({
        listRef,
        rowHeight,
        setRowHeight,
        verticalZoomKb,
        paramFineAdjustKb,
        currentTrackVolumeById,
        onVolumeUiChange,
        onVolumeCommit,
        audition,
        scheduleVolumeCommit,
        onScrollTopChange,
    });

    useEffect(() => {
        return () => {
            // Safety cleanup.
            dragRef.current = null;
            setDragUi(null);
            const timerIds = Object.values(volumeCommitTimersRef.current);
            for (const timerId of timerIds) {
                window.clearTimeout(timerId);
            }
            volumeCommitTimersRef.current = {};
            audition?.cancel();
        };
        // Refs and the state setter from the hooks are stable; only `audition` re-runs this.
    }, [audition, dragRef, setDragUi, volumeCommitTimersRef]);

    useEffect(() => {
        const el = listRef.current;
        if (!el) return;

        const updateViewportHeight = () => {
            setListViewportHeight(el.clientHeight || 0);
        };

        updateViewportHeight();

        if (typeof ResizeObserver !== "undefined") {
            const observer = new ResizeObserver(() => {
                updateViewportHeight();
            });
            observer.observe(el);
            return () => {
                observer.disconnect();
            };
        }

        window.addEventListener("resize", updateViewportHeight);
        return () => {
            window.removeEventListener("resize", updateViewportHeight);
        };
    }, []);

    /**
     * 行窗口化使用的 overscan 行数。
     *
     * 提为常量是因为它同时决定**滚动提交步长**（`listScrollCommitStepPx`）：
     * 两者必须同源，否则步长可能超过 overscan 预算而渲染出空白行。
     */
    const LIST_OVERSCAN_ROWS = 2;
    /** 滚动位置提交步长（= overscan 安全预算的一半，见 `scrollCommit`）。 */
    const listScrollCommitStepPx = resolveScrollCommitStepPx({
        rowHeight,
        overscanRows: LIST_OVERSCAN_ROWS,
    });

    const visibleTrackWindow = useMemo(
        () =>
            computeVisibleTrackWindow({
                totalTracks: tracks.length,
                rowHeight,
                scrollTopPx: listScrollTop,
                viewportHeightPx: listViewportHeight,
                overscanRows: LIST_OVERSCAN_ROWS,
            }),
        [listScrollTop, listViewportHeight, rowHeight, tracks.length],
    );
    const visibleTracks = useMemo(
        () => tracks.slice(visibleTrackWindow.startIndex, visibleTrackWindow.endIndex + 1),
        [tracks, visibleTrackWindow.endIndex, visibleTrackWindow.startIndex],
    );

    return (
        // 编辑表面声明：文档级 pointerdown/focusin 捕获据此把轨道列解析为
        // 「trackHeader」表面（嵌套于 TimelinePanel 的 timeline 表面内，
        // closest 就近解析优先命中，见 focusSurface.ts / data-hs-surface）。
        <Flex
            direction="column"
            className="h-full w-full border-r border-qt-border bg-qt-window"
            data-hs-surface="trackHeader"
        >
            {/* 【为什么用 `Flex` 而不是 `Box className="flex …"`】Radix 的 `.rt-Box`
                把 `display: block` 写在自己未分层的样式表里，会盖掉 Tailwind 4
                分层后的 `.flex` 工具类 —— 于是这一行退化成块级布局，"轨道"标签与
                右侧时间读数被拆到上下两行，时间读数又正好压到右下角的速度映射
                按钮上。`Flex` 由 Radix 自己给 `display: flex`，不依赖工具类。 */}
            <Flex
                align="center"
                justify="between"
                gap="2"
                className="border-b border-qt-border px-2 bg-qt-window shadow-xs z-10 relative"
                style={{ height: headerHeight }}
            >
                {/* 【“轨道”标签永远在】它此前被时间读数**替换**掉了：读数一开，用户就再也
                    看不到这一列是什么。读数只能是标签旁的附加槽位（见 PlayheadTimeReadoutSlot），
                    而且只在放置策略指向轨道头时才出现。 */}
                <span className="hs-type-label font-semibold shrink-0">{t("common_tracks")}</span>
                <PlayheadTimeReadoutSlot slot="trackHeader" />
                {/* 速度映射小按钮（右下角）：显示/创建 或 清空/隐藏。 */}
                <TempoMapCornerButton />
            </Flex>
            <div
                ref={(el) => {
                    (listRef as React.MutableRefObject<HTMLDivElement | null>).current = el;
                    if (listScrollRef) listScrollRef.current = el;
                }}
                data-track-list-panel
                onPointerDown={(e) => {
                    startPanPointerLocal?.(e);
                }}
                onKeyDownCapture={(e) => {
                    if (isEditableTarget(e.target)) return;
                    const key = e.key.toLowerCase();
                    if (isArrowNavigationKey(key)) {
                        e.preventDefault();
                    }
                }}
                onAuxClick={(e) => {
                    // Prevent native autoscroll overlay on middle click
                    e.preventDefault();
                    e.stopPropagation();
                }}
                onMouseDown={(e) => {
                    if (e.button === 1) {
                        e.preventDefault();
                        e.stopPropagation();
                    }
                }}
                className="flex-1 relative overflow-y-auto custom-scrollbar hide-v-scrollbar no-scroll-anchor"
                onScroll={(e) => {
                    const nextScrollTop = (e.currentTarget as HTMLDivElement).scrollTop;
                    // 【为什么这里要量化】内核模式下本容器每帧都被镜像回写，
                    // 该事件因此**每帧都触发**；若每帧都 setState，轨道头列表会每帧
                    // 重渲染一次。实测（1920×1200，80 步拖竖向滚动条）：React 提交
                    // 130 次、最长帧 49.9ms；阻断该事件后提交降到 1 次、最长帧 16.8ms。
                    // 即用户报告的"改善很多但还有一点吸附感"。
                    //
                    // 量化是安全的：本 state 的唯一消费者是下方的
                    // `computeVisibleTrackWindow`，它带 `overscanRows` 余量；且行元素用
                    // `translateY(startIndex × rowHeight)` 定位，滞后只会少渲染末尾几行，
                    // 不会错位。步长推导见 `scrollCommit` 的文件头。
                    if (
                        shouldCommitScroll({
                            committedPx: listScrollTopCommittedRef.current,
                            nextPx: nextScrollTop,
                            stepPx: listScrollCommitStepPx,
                        })
                    ) {
                        listScrollTopCommittedRef.current = nextScrollTop;
                        setListScrollTop(nextScrollTop);
                    }
                    // 【必须传原值】这条是"真实原生输入"（焦点 scroll-into-view）的唯一
                    // 通道，且上游要靠它与镜像写入值**逐值比较**来判别回声
                    // （见 `scrollEcho`）。量化它会让判据失配。
                    onScrollTopChange?.(nextScrollTop);
                }}
            >
                {dragUi?.mode === "reorder" && typeof dragUi.indicatorY === "number" ? (
                    <div
                        className="absolute left-1 right-1 pointer-events-none z-50"
                        style={{ top: dragUi.indicatorY }}
                    >
                        <div
                            className="bg-qt-highlight"
                            // 重排落点指示线：取整数个物理像素，任意缩放下粗细恒定
                            // （`h-px` 是 1 CSS px，在 dpr=1.25/1.5 下会渲染成 1.25/1.5
                            // 物理像素，边缘发虚）。
                            style={{ height: wholeDevicePxLength(1, dpr) }}
                        />
                    </div>
                ) : null}
                <div
                    style={{
                        position: "relative",
                        minHeight: tracks.length * rowHeight,
                    }}
                >
                    <div
                        style={{
                            transform: `translateY(${visibleTrackWindow.startIndex * rowHeight}px)`,
                        }}
                    >
                        {visibleTracks.map((track) => {
                            const selected = selectedTrackId === track.id;
                            const depth = Math.max(0, Number(track.depth ?? 0) || 0);
                            const indent = depth * 16;
                            const dragging = dragUi?.draggingTrackId === track.id;
                            const isOver = dragUi?.overTrackId === track.id;
                            const muted = Boolean(track.muted);
                            const solo = Boolean(track.solo);
                            const isRoot = (track.parentId ?? null) == null;
                            const composeEnabled = Boolean(track.composeEnabled);
                            const volume = currentTrackVolumeById[track.id] ?? 1;
                            const meter = meterDisplayByTrackId[track.id];
                            const peakLinear = meter?.peakLinear ?? 0;
                            const maxPeakLinear = meter?.maxPeakLinear ?? 0;
                            const clipped = Boolean(meter?.clipped);
                            // 与 Clip 旋钮共用同一个角度函数；负值不会被钉死在 −135°。
                            const knobDeg = gainKnobAngleDeg(volume);
                            const volumeEditable = canEditTrackVolume();
                            // 【插件里 M/S 是宿主状态】REAPER 的轨道静音/独奏只有宿主自己的
                            // 控件能改（插件没有写回入口）。本地翻转的只是插件时间线里的
                            // 假状态，且宿主撤销栈里没有这一步 —— 实测撤销回不来。与增益
                            // 同一处置：禁用并说明原因，而不是让用户对着一个点了没反应的钮。
                            const trackStateEditable = !isPluginMode();
                            const volumeTooltip = buildVolumeTooltip(track.id, volume);

                            // 算法下拉的选项与取值：唯一来源（见 pitchAlgoOptions.ts）。
                            // 当前值即使不可用也保留（标注"不可用"），避免下拉框
                            // 回退显示成 nsf-hifigan 而谎报轨道真实算法。
                            const algoOptions = buildPitchAlgoOptions({
                                noneLabel: t("common_none"),
                                vslibAvailable,
                                formatUnavailable: (label) =>
                                    formatTemplate(t("algo_unavailable_label"), { name: label }),
                                currentValue: track.pitchAnalysisAlgo,
                            });

                            const guideLines = depth > 0 ? Array.from({ length: depth }) : [];

                            return (
                                <div
                                    key={track.id}
                                    style={{ height: rowHeight }}
                                    className="border-b border-qt-border relative group overflow-hidden"
                                    onPointerDownCapture={(e) => {
                                        if (e.button !== 0) return;
                                        if (selectedTrackId === track.id) return;
                                        onSelectTrack(track.id);
                                    }}
                                    onContextMenu={(e) => {
                                        if (isPluginMode()) {
                                            e.preventDefault();
                                            return;
                                        }
                                        e.preventDefault();
                                        setTrackCtxMenu({
                                            x: e.clientX,
                                            y: e.clientY,
                                            trackId: track.id,
                                        });
                                    }}
                                    onPointerDown={(e) => startTrackReorderDrag(e, track)}
                                >
                                    {/* Always-visible left accent bar (pinned to list edge).
                                        显示归一化轨道色：与时间线 Clip 色块同源，
                                        挑的颜色与实际出现的颜色严格一致。 */}
                                    <div
                                        className={`absolute left-0 top-0 bottom-0 w-1 transition-opacity ${selected ? "opacity-100" : "opacity-80 group-hover:opacity-90"}`}
                                        style={{
                                            backgroundColor:
                                                track.color != null
                                                    ? normalizedTrackColorCss(track.color, darkMode)
                                                    : normalizedTrackColorCss(undefined, darkMode),
                                        }}
                                    />

                                    {/* Left gutter: makes nesting depth visible at a glance */}
                                    <div
                                        className="absolute left-0 top-0 bottom-0 bg-qt-window pointer-events-none"
                                        style={{ width: indent }}
                                    >
                                        {guideLines.map((_, i) => (
                                            <div
                                                key={i}
                                                className="absolute top-0 bottom-0 border-l border-qt-border opacity-60"
                                                style={{ left: i * 16 + 8 }}
                                            />
                                        ))}
                                        {depth > 0 ? (
                                            <div
                                                className="absolute border-t border-qt-border opacity-60"
                                                style={{
                                                    left: (depth - 1) * 16 + 8,
                                                    right: 0,
                                                    top: "50%",
                                                }}
                                            />
                                        ) : null}
                                    </div>

                                    {/* Content block: shifted right by depth */}
                                    <Box
                                        className={`absolute top-0 bottom-0 right-0 bg-qt-base transition-colors overflow-hidden ${selected ? "bg-qt-button-hover" : "hover:bg-qt-button-hover"} ${dragging ? "opacity-60" : ""} ${isOver ? "bg-qt-button-hover" : ""}`}
                                        style={{ left: indent }}
                                    >
                                        {/* Keep a subtle in-row bar too, but don't rely on it */}
                                        <div
                                            className={`absolute left-0 top-0 bottom-0 w-1 transition-opacity ${selected ? "opacity-100" : "opacity-10 group-hover:opacity-30"}`}
                                            style={{
                                                backgroundColor:
                                                    track.color != null
                                                        ? normalizedTrackColorCss(
                                                              track.color,
                                                              darkMode,
                                                          )
                                                        : normalizedTrackColorCss(
                                                              undefined,
                                                              darkMode,
                                                          ),
                                            }}
                                        />

                                        {isOver && dragUi?.mode === "nest" ? (
                                            <div
                                                className="absolute inset-0 pointer-events-none"
                                                style={{
                                                    backgroundColor:
                                                        "color-mix(in oklab, var(--qt-highlight) 14%, transparent)",
                                                    border: "1px dashed var(--qt-highlight)",
                                                }}
                                            />
                                        ) : null}

                                        <Flex height="100%" align="stretch">
                                            <Flex
                                                direction="column"
                                                p="2"
                                                gap="2"
                                                justify="center"
                                                className="min-w-0 flex-1"
                                            >
                                                <Flex justify="between" align="center" gap="2">
                                                    <Flex
                                                        align="center"
                                                        gap="1"
                                                        className="min-w-0 flex-1"
                                                    >
                                                        {/* ??????????????? */}
                                                        <div
                                                            className="relative shrink-0"
                                                            data-track-color-picker
                                                        >
                                                            <button
                                                                type="button"
                                                                aria-label={`${t("a11y_track_color")}: ${track.name || track.id}`}
                                                                aria-haspopup="dialog"
                                                                aria-expanded={
                                                                    colorPickerTrackId === track.id
                                                                }
                                                                className="w-3.5 h-3.5 rounded-full border border-white/20 hover:scale-125 transition-transform cursor-pointer"
                                                                style={{
                                                                    backgroundColor:
                                                                        track.color || "#4f8ef7",
                                                                }}
                                                                data-tooltip={t(
                                                                    "track_change_color",
                                                                )}
                                                                onPointerDown={(e) =>
                                                                    e.stopPropagation()
                                                                }
                                                                onClick={(e) => {
                                                                    e.stopPropagation();
                                                                    setColorPickerTrackId(
                                                                        colorPickerTrackId ===
                                                                            track.id
                                                                            ? null
                                                                            : track.id,
                                                                    );
                                                                }}
                                                            />
                                                            {colorPickerTrackId === track.id && (
                                                                <div
                                                                    className="absolute left-0 top-full mt-1 z-50 p-1.5 rounded border border-qt-border bg-qt-window shadow-lg flex gap-1 flex-wrap"
                                                                    style={{
                                                                        width: 120,
                                                                    }}
                                                                    data-track-color-picker
                                                                >
                                                                    {TRACK_COLOR_PALETTE_KEYS.map(
                                                                        (opt) => (
                                                                            <button
                                                                                key={opt.value}
                                                                                data-tooltip={t(
                                                                                    opt.key,
                                                                                )}
                                                                                className={`w-4 h-4 rounded-full transition-transform hover:scale-125 ${
                                                                                    (track.color ||
                                                                                        "#4f8ef7") ===
                                                                                    opt.value
                                                                                        ? "ring-2 ring-white/80 scale-110"
                                                                                        : ""
                                                                                }`}
                                                                                style={{
                                                                                    backgroundColor:
                                                                                        opt.value,
                                                                                }}
                                                                                onPointerDown={(
                                                                                    e,
                                                                                ) =>
                                                                                    e.stopPropagation()
                                                                                }
                                                                                onClick={(e) => {
                                                                                    e.stopPropagation();
                                                                                    onTrackColorChange?.(
                                                                                        track.id,
                                                                                        opt.value,
                                                                                    );
                                                                                    setColorPickerTrackId(
                                                                                        null,
                                                                                    );
                                                                                }}
                                                                            />
                                                                        ),
                                                                    )}
                                                                </div>
                                                            )}
                                                        </div>
                                                        {editingTrackId === track.id ? (
                                                            <input
                                                                ref={nameInputRef}
                                                                value={editingName}
                                                                className="bg-transparent outline-solid outline-1 outline-qt-highlight rounded px-0.5 flex-1 min-w-0 text-qt-text text-qt-md font-medium pr-2"
                                                                onChange={(e) =>
                                                                    setEditingName(e.target.value)
                                                                }
                                                                onBlur={commitTrackName}
                                                                onKeyDown={(e) => {
                                                                    if (e.key === "Enter") {
                                                                        commitTrackName();
                                                                    } else if (e.key === "Escape") {
                                                                        setEditingTrackId(null);
                                                                    }
                                                                }}
                                                                onPointerDown={(e) =>
                                                                    e.stopPropagation()
                                                                }
                                                                onClick={(e) => e.stopPropagation()}
                                                                autoFocus
                                                            />
                                                        ) : (
                                                            <span
                                                                className={`hs-type-body font-medium text-qt-text truncate pr-2 ${depth > 0 ? "opacity-90" : ""} cursor-text select-none`}
                                                                onPointerDown={(e) =>
                                                                    e.stopPropagation()
                                                                }
                                                                onDoubleClick={(e) => {
                                                                    e.stopPropagation();
                                                                    beginTrackNameEdit(track.id);
                                                                }}
                                                            >
                                                                {track.name}
                                                            </span>
                                                        )}
                                                    </Flex>
                                                    {isRoot && composeEnabled && onAlgoChange ? (
                                                        <div
                                                            className="shrink-0"
                                                            onPointerDown={(e) =>
                                                                e.stopPropagation()
                                                            }
                                                        >
                                                            <AppSelect
                                                                // 轨道头内的紧凑控件
                                                                density="compact"
                                                                // 轨道列表自己需要滚轮滚动：滚轮落在算法下拉上时
                                                                // 不得偷偷改算法，而应让事件冒泡去滚列表。
                                                                wheelSelection="never"
                                                                value={resolvePitchAlgoSelectValue(
                                                                    track.pitchAnalysisAlgo,
                                                                    algoOptions,
                                                                )}
                                                                onValueChange={(v) => {
                                                                    onAlgoChange(track.id, v);
                                                                }}
                                                                fullWidth={false}
                                                                className="min-w-[80px]"
                                                                ariaLabel={t("algo_label")}
                                                                options={algoOptions}
                                                            />
                                                        </div>
                                                    ) : null}
                                                    <IconButton
                                                        size="1"
                                                        variant="ghost"
                                                        color="gray"
                                                        aria-label={t("history_op_remove_track")}
                                                        /* 默认 `opacity-0`：Tab 到它时必须显形，
                                                           否则焦点环画在一个透明元素上。 */
                                                        className="opacity-0 group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100"
                                                        disabled={
                                                            isPluginMode() ||
                                                            isLastRootTrack(track.id)
                                                        }
                                                        onPointerDown={(e) => e.stopPropagation()}
                                                        onClick={(e) => {
                                                            e.stopPropagation();
                                                            onRemoveTrack(track.id);
                                                        }}
                                                    >
                                                        <Cross2Icon />
                                                    </IconButton>
                                                </Flex>

                                                <div
                                                    className="min-w-0 pt-1"
                                                    data-track-volume-control
                                                    data-track-id={track.id}
                                                    onClick={(e) => e.stopPropagation()}
                                                    onDoubleClick={(e) => {
                                                        e.stopPropagation();
                                                        if (!canEditTrackVolume()) return;
                                                        const target =
                                                            e.target instanceof HTMLElement
                                                                ? e.target
                                                                : null;
                                                        if (
                                                            target?.closest?.(
                                                                "[data-track-gain-value]",
                                                            )
                                                        ) {
                                                            beginTrackGainEdit(track.id, volume);
                                                            return;
                                                        }
                                                        clearPendingVolumeCommit(track.id);
                                                        onVolumeUiChange(track.id, 1);
                                                        onVolumeCommit(track.id, 1);
                                                    }}
                                                >
                                                    <Flex align="center" gap="2">
                                                        <button
                                                            type="button"
                                                            className="daw-knob"
                                                            style={
                                                                {
                                                                    "--daw-knob-angle": knobDeg,
                                                                    "--daw-knob-origin": 0,
                                                                } as React.CSSProperties
                                                            }
                                                            aria-disabled={
                                                                !volumeEditable || undefined
                                                            }
                                                            aria-label={`${track.name || track.id}: ${volumeTooltip}`}
                                                            data-track-volume-knob
                                                            data-track-id={track.id}
                                                            disabled={!volumeEditable}
                                                            onPointerEnter={(e) => {
                                                                setVolumeHoveredTrackId(track.id);
                                                                setVolumeTooltipPos({
                                                                    x: e.clientX,
                                                                    y: e.clientY,
                                                                });
                                                            }}
                                                            onPointerMove={(e) => {
                                                                queueVolumeTooltipPos({
                                                                    x: e.clientX,
                                                                    y: e.clientY,
                                                                });
                                                            }}
                                                            onPointerLeave={() => {
                                                                setVolumeHoveredTrackId((prev) =>
                                                                    prev === track.id ? null : prev,
                                                                );
                                                            }}
                                                            onPointerDown={(e) =>
                                                                beginVolumeKnobDrag(
                                                                    e,
                                                                    track.id,
                                                                    volume,
                                                                )
                                                            }
                                                        >
                                                            {/* SoulWindow `.daw-knob`：角度来自 `--daw-knob-angle`
                                                                （0 dB = 0°，±135°），弧线从 0 dB（origin 0）向两侧填充。 */}
                                                            <span className="daw-knob-face">
                                                                <span className="daw-knob-pointer" />
                                                            </span>
                                                        </button>
                                                        {editingGainTrackId === track.id ? (
                                                            <input
                                                                ref={editingGainInputRef}
                                                                className="text-qt-xs rounded px-1 outline-hidden text-left tabular-nums bg-qt-base text-qt-text border border-qt-border"
                                                                style={{
                                                                    // 实测文本宽度：自定义字体下 ch 估算不可靠
                                                                    width: `${editingGainWidthPx}px`,
                                                                }}
                                                                value={editingGainValue}
                                                                onChange={(e) =>
                                                                    setEditingGainValue(
                                                                        e.target.value,
                                                                    )
                                                                }
                                                                autoFocus
                                                                onFocus={(e) =>
                                                                    e.currentTarget.select()
                                                                }
                                                                onKeyDown={(e) => {
                                                                    e.stopPropagation();
                                                                    if (e.key === "Enter") {
                                                                        commitTrackGainEdit();
                                                                    }
                                                                    if (e.key === "Escape") {
                                                                        cancelTrackGainEdit();
                                                                    }
                                                                }}
                                                                onBlur={commitTrackGainEdit}
                                                                onPointerDown={(e) =>
                                                                    e.stopPropagation()
                                                                }
                                                                onDoubleClick={(e) =>
                                                                    e.stopPropagation()
                                                                }
                                                            />
                                                        ) : (
                                                            <span
                                                                /* 0.0 dB 用**强调色的高对比档**
                                                                   （Radix step 12，原实现是
                                                                   color="iris" highContrast）标记
                                                                   "默认增益"；其余用正文色 —— 两者
                                                                   都可读，不再用 accent-9 那种
                                                                   偏暗的底色档当文字色。 */
                                                                style={{
                                                                    color:
                                                                        Math.abs(gainToDb(volume)) <
                                                                        0.05
                                                                            ? "var(--qt-accent-text)"
                                                                            : "var(--qt-text)",
                                                                }}
                                                                className="hs-type-label tabular-nums select-none"
                                                                data-track-gain-value
                                                                onPointerDown={(e) =>
                                                                    e.stopPropagation()
                                                                }
                                                            >
                                                                {volumeEditable
                                                                    ? formatGainDbLabel(volume)
                                                                    : "—"}
                                                            </span>
                                                        )}
                                                    </Flex>
                                                </div>
                                            </Flex>

                                            <Flex
                                                direction="column"
                                                gap="1"
                                                align="center"
                                                justify="center"
                                                className="w-[22px] shrink-0"
                                            >
                                                {isRoot ? (
                                                    <button
                                                        type="button"
                                                        className="win-button daw-toggle"
                                                        data-tooltip={t("common_compose")}
                                                        aria-label={`${t("common_compose")}: ${track.name || track.id}`}
                                                        aria-pressed={composeEnabled}
                                                        onPointerDown={(e) => e.stopPropagation()}
                                                        onClick={(e) => {
                                                            e.stopPropagation();
                                                            onToggleCompose(
                                                                track.id,
                                                                !composeEnabled,
                                                            );
                                                        }}
                                                    >
                                                        C
                                                    </button>
                                                ) : (
                                                    <div className="w-5 h-5" />
                                                )}
                                                <button
                                                    type="button"
                                                    className="win-button daw-toggle daw-toggle--mute"
                                                    data-tooltip={
                                                        trackStateEditable
                                                            ? muted
                                                                ? t("clip_unmute")
                                                                : t("clip_mute")
                                                            : t("track_mute_host_controlled")
                                                    }
                                                    aria-label={`${t("clip_mute")}: ${track.name || track.id}`}
                                                    aria-pressed={muted}
                                                    disabled={!trackStateEditable}
                                                    onPointerDown={(e) => e.stopPropagation()}
                                                    onClick={(e) => {
                                                        e.stopPropagation();
                                                        if (!trackStateEditable) return;
                                                        onToggleMute(track.id, !muted);
                                                    }}
                                                >
                                                    M
                                                </button>
                                                <button
                                                    type="button"
                                                    className="win-button daw-toggle daw-toggle--solo"
                                                    data-tooltip={
                                                        trackStateEditable
                                                            ? t("common_solo")
                                                            : t("track_solo_host_controlled")
                                                    }
                                                    aria-label={`${t("common_solo")}: ${track.name || track.id}`}
                                                    aria-pressed={solo}
                                                    disabled={!trackStateEditable}
                                                    onPointerDown={(e) => e.stopPropagation()}
                                                    onClick={(e) => {
                                                        e.stopPropagation();
                                                        if (!trackStateEditable) return;
                                                        onToggleSolo(track.id, !solo);
                                                    }}
                                                >
                                                    S
                                                </button>
                                            </Flex>

                                            <div
                                                className="w-[11.25%] min-w-[28px] max-w-[34px] shrink-0"
                                                style={{
                                                    background: "var(--qt-meter-rail)",
                                                }}
                                            >
                                                <Flex
                                                    direction="column"
                                                    align="center"
                                                    justify="between"
                                                    className="h-full pt-1 pb-0"
                                                >
                                                    <span
                                                        className="hs-type-label tabular-nums"
                                                        style={{
                                                            color: clipped
                                                                ? "var(--qt-danger-text)"
                                                                : "var(--qt-text)",
                                                        }}
                                                    >
                                                        {formatPeakLabel(maxPeakLinear, clipped)}
                                                    </span>
                                                    {/* SoulWindow `.daw-meter`：填充高度来自 `--daw-meter-level`（0..1），
                                                        颜色来自分区类（is-warn / is-hot / is-clip）。 */}
                                                    <div
                                                        className={`daw-meter h-full w-full ${meterZoneClass(peakLinear, clipped)}`}
                                                        style={
                                                            {
                                                                "--daw-meter-level":
                                                                    meterHeightPercent(peakLinear) /
                                                                    100,
                                                            } as React.CSSProperties
                                                        }
                                                        aria-hidden="true"
                                                    >
                                                        <span className="daw-meter-rail">
                                                            <span className="daw-meter-fill" />
                                                        </span>
                                                    </div>
                                                </Flex>
                                            </div>
                                        </Flex>
                                    </Box>
                                </div>
                            );
                        })}
                    </div>
                </div>

                {/* 整行是一条"添加轨道"按钮。它是可点区域，因此必须有键盘等价操作
                    与按钮角色 —— 一个只响应 onClick 的 `div` 对键盘用户不存在。
                    插件里这条建的是**宿主**轨道（`create_host_track`），标签与 aria
                    跟着换，否则读屏用户听到的是一个做不到的动作。 */}
                <Flex
                    align="center"
                    justify="center"
                    role="button"
                    tabIndex={0}
                    aria-label={
                        isPluginMode() && canCreateHostTracks()
                            ? t("track_add_host")
                            : t("track_add")
                    }
                    className="h-8 border-b border-qt-border border-dashed text-qt-text-muted hover:text-qt-text hover:bg-qt-button-hover cursor-pointer transition-colors"
                    style={{ height: TRACK_ADD_ROW_HEIGHT }}
                    onClick={onAddTrack}
                    onKeyDown={(event) => {
                        if (event.key !== "Enter" && event.key !== " ") return;
                        event.preventDefault();
                        onAddTrack();
                    }}
                >
                    <PlusIcon className="mr-1" />{" "}
                    <span className="hs-type-label">
                        {isPluginMode() && canCreateHostTracks()
                            ? t("track_add_host")
                            : t("track_add")}
                    </span>
                </Flex>
            </div>

            {/* 底部占位条：高度 = 右侧时间轴水平滚动条的占用高度（TimelinePanel
                实测传入）。轨道头列表可视高度因此与时间轴区域一致，竖直滚动
                范围相同——滚动到底时轨道行与时间轴严格对齐。 */}
            {bottomGutterHeightPx > 0 ? (
                <div
                    aria-hidden
                    className="shrink-0 border-t border-qt-border bg-qt-window pointer-events-none"
                    style={{ height: bottomGutterHeightPx }}
                />
            ) : null}

            {/* 轨道右键菜单 */}
            {trackCtxMenu && (
                <AppContextMenu
                    x={trackCtxMenu.x}
                    y={trackCtxMenu.y}
                    onClose={() => setTrackCtxMenu(null)}
                    items={[
                        {
                            key: "addTrack",
                            label: t("track_add"),
                            shortcut: trackAddShortcut,
                            onSelect: () => onCreateTrackBelow?.(trackCtxMenu.trackId),
                        },
                        {
                            key: "cloneTrack",
                            label: t("track_clone"),
                            shortcut: trackCloneShortcut,
                            onSelect: () => onDuplicateTrack?.(trackCtxMenu.trackId),
                        },
                        {
                            key: "deleteTrack",
                            label: t("ctx_delete"),
                            shortcut: trackDeleteShortcut,
                            danger: true,
                            disabled: isLastRootTrack(trackCtxMenu.trackId),
                            onSelect: () => onRemoveTrack(trackCtxMenu.trackId),
                        },
                    ]}
                />
            )}

            <AppTooltipBubble
                text={volumeTooltipText}
                position={showVolumeTooltip ? volumeTooltipPos : null}
            />
        </Flex>
    );
};

export const TrackList = React.memo(TrackListInner);
