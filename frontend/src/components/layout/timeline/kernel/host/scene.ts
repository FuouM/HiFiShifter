/**
 * Timeline kernel host · scene: detail layer redraw/position, axis assembly, scene
 * invalidation checks, GPU instance rebuild, and row-height sync from the React mirror.
 */
import { CLIP_INSTANCE_FLOATS, writeFlatInstance } from "../../../renderKernel/gl/instanceLayout";
import type { ClipInfo } from "../../../../../features/session/sessionTypes";
import {
    HORIZONTAL_MARGIN_PX,
    NOOP_GL_BODY_SINK,
    VERTICAL_OVERSCAN_ROWS,
    buildRowBorderInstances,
    resolveThemeRgba,
} from "./hostShared";
import { type TimelineAxis, createTimelineAxis } from "../../../renderKernel/timelineAxis";
import type { TimelineKernelData } from "./hostTypes";
import { type TimelineTick, buildTimelineTicks } from "../../runtime/buildTimelineTicks";
import type { TimelineViewportState } from "../../../renderKernel/scrollKernel";
import { buildGridInstances } from "../scene/gridInstances";
import { buildSparseClipRenderModel } from "../../runtime/timelineCanvasModel";
import { clearCanvasPhysical, rasterize } from "../../../renderKernel/canvasRaster";
import { createTickAxis } from "../../runtime/tickAxis";
import { drawTimelineCanvas } from "../../runtime/timelineCanvasRenderer";
import { drawTimelineClipHeaderLayer } from "../../runtime/timelineClipHeaderRenderer";
import { resolveFontFamily } from "../../runtime/timelineCanvasStyle";
// 场景重建判定：**行高判据必须与几何构建所用行高同源**（都用内核值，不用 React
// 镜像）。用镜像会让"内核已换行高、几何还是旧行高"的那一帧逃过重建 —— 画布按旧
// 行高绘制一帧，即用户报告的"竖直缩放后竖直方向抽动"。见该模块文件头与回归测试。
import { shouldRebuildScene } from "../input/sceneRebuildPolicy";
import { shouldWrite } from "./timelineDomWriteGuards";
import { snapToDevicePx } from "../../../../../utils/devicePixelLine";
import type { TimelineHostContext } from "./hostContext";

/** Scene operations (geometry rebuild and detail layer). */
export interface SceneOps {
    redrawDetails(): void;
    redrawClipHeaderLayer(view: TimelineViewportState): void;
    positionDetailLayer(view: TimelineViewportState): void;
    snapRenderView(view: TimelineViewportState): TimelineViewportState;
    currentAxis(): TimelineAxis;
    currentRenderAxis(): TimelineAxis;
    sceneContentChanged(d: TimelineKernelData): boolean;
    rebuildInstances(axis: TimelineAxis): void;
    syncRowHeightFromMirror(): void;
    ensureScene(view: TimelineViewportState, axis: TimelineAxis): boolean;
}

/**
 * Create the scene operations bound to one host instance.
 *
 * @param h Host context (state, wiring, and the other modules' operations).
 * @returns The bound operations.
 */
export function createSceneOps(h: TimelineHostContext): SceneOps {
    const {
        clipBuilder,
        data,
        detailCanvas,
        detailCtx,
        headerCanvas,
        headerCtx,
        onVisibleRowsChange,
        readDpr,
        scroll,
        state,
    } = h;

    /**
     * 重绘细节层（仅在几何重建时调用）。
     *
     * 流程：按窗口尺寸光栅化 → 设 DPR 变换 → 清屏 → 平移到窗口原点 →
     * 用**内容坐标**调用既有 Canvas2D 渲染器（传空 GL sink，只画细节）。
     *
     * 特殊说明：`drawTimelineCanvas` 内部会自行清屏且用 save/restore 包裹，
     * 不会破坏这里设置的 DPR 变换与平移。
     *
     * @returns 无返回值；细节上下文不可用时静默跳过（不影响块面与网格）。
     */
    function redrawDetails(): void {
        if (detailCtx === null) return;
        if (state.detailWindowWidth <= 0 || state.detailWindowHeight <= 0) return;
        const target = rasterize(
            detailCanvas,
            state.detailWindowWidth,
            state.detailWindowHeight,
            readDpr(),
        );
        detailCtx.setTransform(target.dpr, 0, 0, target.dpr, 0, 0);
        clearCanvasPhysical(detailCtx, target);
        detailCtx.translate(-state.detailWindowStartX, -state.detailWindowStartY);
        drawTimelineCanvas(detailCtx, {
            width: target.cssWidthPx,
            height: target.cssHeightPx,
            clips: state.detailDrawClips,
            fontFamily: resolveFontFamily(),
            rowGuides: state.detailRowGuides,
            viewportLeft: state.detailWindowStartX,
            viewportTopPx: state.detailWindowStartY,
            darkMode: data().darkMode,
            glBodies: NOOP_GL_BODY_SINK,
            // 编组状态：描边与锁链徽标配色都由它决定（见 `detailActiveGroupIds`）。
            activeGroupIds: state.detailActiveGroupIds as Set<string>,
            disabledGroupIds: [...state.detailDisabledGroupIds],
            // 块面归 GL（细节层在波形之上，画块面会盖住波形）；这里只补那一圈描边。
            groupOutlineOverGl: true,
            originXPx: state.detailWindowStartX,
            originYPx: state.detailWindowStartY,
        });
    }

    /**
     * 重画 clip header 内容层（视口坐标）。
     *
     * 【为什么每帧重画】header 的锚点与可用宽度都是 scrollLeft 的函数：clip 左缘
     * 滚出后内容粘在可见左缘，滚动一下就要重排。这一层只含可见 clip 的 header
     * 内容（十几个到几十个），远比细节层的淡变曲线 / 音高折线 / 音符预览便宜；
     * 细节层仍保持滚动零重绘。
     *
     * @param view 当前视口状态（渲染吸附后的同一份快照）。
     * @returns 无返回值。
     */
    function redrawClipHeaderLayer(view: TimelineViewportState): void {
        if (headerCtx === null) return;
        if (state.viewportWidthPx <= 0 || state.viewportHeightPx <= 0) return;
        const target = rasterize(
            headerCanvas,
            state.viewportWidthPx,
            state.viewportHeightPx,
            readDpr(),
        );
        headerCtx.setTransform(target.dpr, 0, 0, target.dpr, 0, 0);
        clearCanvasPhysical(headerCtx, target);
        headerCtx.translate(-view.scrollLeft, -view.scrollTop);
        drawTimelineClipHeaderLayer(headerCtx, {
            width: target.cssWidthPx,
            height: target.cssHeightPx,
            clips: state.detailDrawClips,
            viewportLeftPx: view.scrollLeft,
            viewportTopPx: view.scrollTop,
            fontFamily: resolveFontFamily(),
            darkMode: data().darkMode,
            activeGroupIds: state.detailActiveGroupIds,
            disabledGroupIds: state.detailDisabledGroupIds,
        });
    }

    /**
     * 把细节层平移到当前视口（滚动帧只做这一步，零重绘）。
     *
     * @param view 当前视口状态。
     * @returns 无返回值。
     */
    function positionDetailLayer(view: TimelineViewportState): void {
        const left = state.detailWindowStartX - view.scrollLeft;
        const top = state.detailWindowStartY - view.scrollTop;
        if (shouldWrite(left, state.lastDetailLeft)) {
            state.lastDetailLeft = left;
            detailCanvas.style.left = `${left}px`;
        }
        if (shouldWrite(top, state.lastDetailTop)) {
            state.lastDetailTop = top;
            detailCanvas.style.top = `${top}px`;
        }
    }

    /**
     * 把**渲染用**的视口偏移吸附到设备像素栅格。
     *
     * 【为什么必须吸附】块面与网格线的几何按**内容坐标**常驻 GPU（滚动只改
     * `u_viewOrigin`），而实例 x 已在内容坐标里按设备像素取整过
     * （`Math.round(x * dpr) / dpr`，见 `buildGridInstances`）。若原点用**带小数的**
     * `scrollLeft`，最终设备位置 = `取整后的内容 x − 小数原点` ——**不再落在设备像素
     * 边界上**：1px 宽（1 物理像素）的网格线会被摊到相邻两个物理像素上，且随滚动
     * 逐帧改变相位。表现就是"水平滚动 / 缩放时网格线抖动、忽粗忽细"（分数 DPR 的
     * Windows 缩放下尤其明显）。
     *
     * 旧实现的对策正是**在视口空间吸附**：`BackgroundGrid` 画线用的是
     * `deviceSnap(内容 x − offset)`。内核模式下几何不能跟着滚动重建（"滚动零重建"
     * 是这套架构的根基），因此改为把**原点**吸到设备栅格——`取整(内容 x) −
     * 取整(原点)` 仍是设备像素的整数倍，线宽恒为整数物理像素且滚动时不抖。
     *
     * 代价：内核层的平移量按设备像素离散（dpr=1 时 1px、dpr=2 时 0.5px），视觉上
     * 不可辨；换来全部内核内容（网格、块面、徽标、播放头）边缘清晰且彼此绝对对齐。
     *
     * 特殊说明：**只有渲染**用这个吸附值。输入换算（命中、指针→时间）与滚动状态
     * 仍用精确值——那里需要连续分辨率，且与渲染无关。
     */
    function snapRenderView(view: TimelineViewportState): TimelineViewportState {
        const dpr = readDpr();
        if (!(dpr > 0)) return view;
        const scrollLeft = snapToDevicePx(view.scrollLeft, dpr);
        const scrollTop = snapToDevicePx(view.scrollTop, dpr);
        if (scrollLeft === view.scrollLeft && scrollTop === view.scrollTop) return view;
        return { ...view, scrollLeft, scrollTop };
    }

    /** 组装当前 axis（内容坐标投影）。 */
    function currentAxis(): TimelineAxis {
        const view = scroll.get();
        return createTimelineAxis({
            pxPerSec: view.pxPerSec,
            scrollLeftPx: view.scrollLeft,
            scrollTopPx: view.scrollTop,
            viewportWidthPx: state.viewportWidthPx,
            dpr: readDpr(),
        });
    }

    /** 同上，但偏移取**渲染吸附后**的值：供每帧绘制的各图层共用同一个原点。 */
    function currentRenderAxis(): TimelineAxis {
        const view = snapRenderView(scroll.get());
        return createTimelineAxis({
            pxPerSec: view.pxPerSec,
            scrollLeftPx: view.scrollLeft,
            scrollTopPx: view.scrollTop,
            viewportWidthPx: state.viewportWidthPx,
            dpr: readDpr(),
        });
    }

    /**
     * 场景内容是否变化。
     *
     * 用**引用比较**（Redux/Immer 在未变更时保持引用稳定）而不是字段值比较：
     * clip 拖动 / 编辑只改元素内容、不改数组长度，按长度比较会漏掉重建；
     * 引用比较既准确又零分配（不拼字符串）。
     *
     * 特殊说明：**行高不在这里判**。行高改变所有行的内容坐标，必须重建，但判据必须与
     * 几何构建所用行高同源（内核值），因此由 `ensureScene` 交给 `shouldRebuildScene`
     * 统一判（见该模块文件头：用 React 镜像判会漏掉"内核先行"的那一帧）。
     */
    function sceneContentChanged(d: TimelineKernelData): boolean {
        return (
            state.builtClipsRef !== d.clips ||
            state.builtTracksRef !== d.tracks ||
            state.builtProjectSec !== d.projectSec ||
            state.builtGrid !== d.grid ||
            state.builtBpm !== d.bpm ||
            state.builtBeatsPerBar !== d.beatsPerBar ||
            state.builtMinLabelSpacingPx !== d.minLabelSpacingPx ||
            state.builtMinGridSpacingPx !== d.minGridSpacingPx ||
            state.builtSwingPercent !== d.swingPercent ||
            state.builtSelectedClipId !== d.selectedClipId ||
            state.builtMultiSelectedRef !== d.multiSelectedClipIds
        );
    }

    /** 重建网格 + clip 实例（写入同一个合并缓冲：网格在前、clip 在后）。 */
    function rebuildInstances(axis: TimelineAxis): void {
        const d = data();
        const view = scroll.get();
        const windowLeft = Math.max(0, view.scrollLeft - HORIZONTAL_MARGIN_PX);
        const windowWidth = state.viewportWidthPx + HORIZONTAL_MARGIN_PX * 2;

        // 竖直窗口：只构建可见轨道行（含 overscan）。
        const visibleRowCount = Math.max(1, Math.ceil(state.viewportHeightPx / view.rowHeight));
        const firstRow = Math.max(
            0,
            Math.floor(view.scrollTop / view.rowHeight) - VERTICAL_OVERSCAN_ROWS,
        );
        const lastRow = Math.min(
            d.tracks.length,
            firstRow + visibleRowCount + VERTICAL_OVERSCAN_ROWS * 2,
        );
        const visibleTracks = d.tracks.slice(firstRow, Math.max(firstRow, lastRow));

        // 取刻度用的轴：与 DOM 标尺（`useTimelineState` 的 `createTickAxis`）走
        // **同一个入口**。此前这里直接用几何轴（`currentRenderAxis()`：未量化、
        // 宽度不补量化步长），与标尺的 `viewportWidthPx` 不同 ⇒
        // `resolveGridLineSpacing` 算出的预算不同 ⇒ 两者的 `stepBeats` 可能差一档，
        // 表现为"网格线有、标尺数字没有"（或反之）。刻度位置本身与窗口无关
        // （见 `buildTimelineTicks`），但**步长**依赖视口宽度，必须同源。
        //
        // 几何（clip / 波形 / 网格实例的窗口裁剪）仍用传入的 `axis` —— 那是每帧
        // 绘制吸附后的原点，刻度轴只是"取刻度"用的投影。
        const tickAxis = createTickAxis({
            pxPerSec: view.pxPerSec,
            scrollLeftPx: view.scrollLeft,
            viewportWidthPx: state.viewportWidthPx,
            dpr: axis.dpr,
        }).axis;
        const ticks: TimelineTick[] = buildTimelineTicks({
            axis: tickAxis,
            bpm: d.bpm,
            beatsPerBar: d.beatsPerBar,
            grid: d.grid,
            primaryUnit: d.primaryTimeUnit,
            secondaryUnit: d.secondaryTimeUnit,
            minLabelSpacingPx: d.minLabelSpacingPx,
            minGridSpacingPx: d.minGridSpacingPx,
            swingPercent: d.swingPercent,
            tempoMap: d.tempoMap,
        });

        // 配色与旧实现同源（`--qt-graph-grid-weak` / `strong`）：硬编码按主题取
        // 灰会让浅色主题的网格几乎不可见（真实弱线是 rgba(74,88,112,0.3)）。
        const gridInstances = buildGridInstances({
            ticks,
            windowLeftPx: windowLeft,
            windowWidthPx: windowWidth,
            contentBottomPx: d.tracks.length * view.rowHeight,
            dpr: axis.dpr,
            weakRgba: resolveThemeRgba("--qt-graph-grid-weak", "rgba(255,255,255,0.1)"),
            strongRgba: resolveThemeRgba("--qt-graph-grid-strong", "rgba(255,255,255,0.22)"),
        });

        // 轨道行分界线：旧实现由 Canvas2D 逐行画 `--qt-border`；位置必须与左侧
        // 轨道头的行边框一致，否则左右两列看起来是错开的。
        const rowBorders = buildRowBorderInstances({
            firstRow,
            rowCount: Math.max(0, lastRow - firstRow),
            rowHeight: view.rowHeight,
            windowLeftPx: windowLeft,
            windowWidthPx: windowWidth,
            dpr: axis.dpr,
            rgba: resolveThemeRgba("--qt-border", "rgba(148,163,184,0.22)"),
        });

        // clip 几何：复用既有稀疏模型（窗口裁剪 + 内容坐标投影）。
        const clipsByTrackId: Record<string, ClipInfo[]> = {};
        for (const track of visibleTracks) clipsByTrackId[track.id] = [];
        const safePxPerSec = Math.max(1e-9, view.pxPerSec);
        const bufferSec = Math.max(1.5, HORIZONTAL_MARGIN_PX / safePxPerSec);
        const startSec = Math.max(0, view.scrollLeft / safePxPerSec - bufferSec);
        const endSec = (view.scrollLeft + state.viewportWidthPx) / safePxPerSec + bufferSec;
        for (const clip of d.clips) {
            const list = clipsByTrackId[clip.trackId];
            if (list === undefined) continue;
            if (clip.startSec + clip.lengthSec < startSec || clip.startSec > endSec) continue;
            list.push(clip);
        }

        const model = buildSparseClipRenderModel({
            visibleTracks: visibleTracks.map((track) => ({ id: track.id, color: track.color })),
            startTrackIndex: firstRow,
            // ClipInfo 与 SparseRenderClip 的字段结构兼容（缺省字段由模型内部兜底）。
            visibleTrackClipsById: clipsByTrackId as never,
            axis,
            rowHeight: view.rowHeight,
            // 选中态来自数据镜像：内核不持有选中真值，只消费（与旧实现同一套
            // 样式模块，选中描边 / 高亮因此逐像素一致）。
            selectedClipId: d.selectedClipId,
            multiSelectedClipIds: [...d.multiSelectedClipIds],
            renamingClipId: null,
            // 悬停提示环：模型据此给「悬停且不属于任何编组」的 clip 打标，
            // 细节层画那 1px 深色环（旧实现 `ClipItem` 的
            // `interactionHintBoxShadow`）。
            hoveredClipId: state.hoveredClipId,
            // 编组状态参与两件事：overlay 展开（激活编组的成员一并进 DOM 覆盖层）
            // 与样式（锁链徽标配色）。漏传会让"点锁链禁用联动"没有任何视觉反馈。
            disabledGroupIds: [...d.disabledGroupIds],
            // 静音检测预览：由细节层画半透明红色（旧实现是 ClipItem 内的 DOM 层）。
            silenceSegmentsByClipId: d.silenceSegmentsByClipId as
                Record<string, ReadonlyArray<readonly [number, number]>> | undefined,
            // 多 Take lane 分界线：与波形面 / 点击命中同一套 takeLanes 数学。
            showAllTakes: d.showAllTakes,
        });

        const clipResult = clipBuilder.build({
            clips: model.drawClips,
            darkMode: d.darkMode,
            fontFamily: resolveFontFamily(),
            seamColor: d.darkMode ? "rgb(31, 31, 31)" : "rgb(237, 240, 245)",
            // 编组状态进 GL 样式：激活编组的块面描边/徽标配色与旧实现同源。
            activeGroupIds: model.activeGroupIds,
            disabledGroupIds: [...d.disabledGroupIds],
        });

        // 合并：网格 → 行分界线 → clip（同一 draw call 内的层叠顺序，后者覆盖前者）。
        const gridCount = gridInstances.length;
        const borderCount = rowBorders.length;
        const needed = (gridCount + borderCount + clipResult.count) * CLIP_INSTANCE_FLOATS;
        if (state.combinedInstances.length < needed)
            state.combinedInstances = new Float32Array(needed);
        for (let index = 0; index < gridCount; index += 1) {
            writeFlatInstance(state.combinedInstances, index, gridInstances[index]);
        }
        for (let index = 0; index < borderCount; index += 1) {
            writeFlatInstance(state.combinedInstances, gridCount + index, rowBorders[index]);
        }
        state.combinedInstances.set(
            clipResult.instances.subarray(0, clipResult.count * CLIP_INSTANCE_FLOATS),
            (gridCount + borderCount) * CLIP_INSTANCE_FLOATS,
        );
        state.combinedCount = gridCount + borderCount + clipResult.count;

        state.builtPxPerSec = view.pxPerSec;
        state.builtScrollLeftPx = view.scrollLeft;
        state.builtScrollTopPx = view.scrollTop;
        state.builtDarkMode = d.darkMode;
        state.builtClipsRef = d.clips;
        state.builtTracksRef = d.tracks;
        state.builtProjectSec = d.projectSec;
        state.builtGrid = d.grid;
        state.builtBpm = d.bpm;
        state.builtBeatsPerBar = d.beatsPerBar;
        state.builtMinLabelSpacingPx = d.minLabelSpacingPx;
        state.builtMinGridSpacingPx = d.minGridSpacingPx;
        state.builtSwingPercent = d.swingPercent;
        // 记**内核行高**而不是 React 镜像：判据（`shouldRebuildScene`）必须与几何
        // 构建所用行高同源，否则镜像滞后的那一帧会逃过重建（见该模块文件头）。
        state.builtRowHeight = view.rowHeight;
        state.builtSelectedClipId = d.selectedClipId;
        state.builtMultiSelectedRef = d.multiSelectedClipIds;
        // 细节层窗口：与 GL 几何窗口完全一致（同一批 drawClips、同一内容坐标
        // 范围），因此两层在滚动时一起平移，不会出现细节与块面错位。
        state.detailWindowStartX = windowLeft;
        state.detailWindowStartY = firstRow * view.rowHeight;
        state.detailWindowWidth = windowWidth;
        state.detailWindowHeight = Math.max(1, (lastRow - firstRow) * view.rowHeight);
        state.detailDrawClips = model.drawClips;
        state.detailActiveGroupIds = model.activeGroupIds;
        state.detailDisabledGroupIds = d.disabledGroupIds;
        state.detailRowGuides = {
            startTrackIndex: firstRow,
            rowCount: Math.max(0, lastRow - firstRow),
            rowHeight: view.rowHeight,
            contentBottomPx: d.tracks.length * view.rowHeight,
        };
        redrawDetails();
        positionDetailLayer(view);

        // 可见行窗口变化：低频通知 React 侧（波形 scene rows 按行构建）。
        const rowCount = Math.max(0, lastRow - firstRow);
        if (state.lastVisibleFirstRow !== firstRow || state.lastVisibleRowCount !== rowCount) {
            state.lastVisibleFirstRow = firstRow;
            state.lastVisibleRowCount = rowCount;
            onVisibleRowsChange?.(firstRow, rowCount);
        }

        // 几何已重建 → 需要重新上传 GPU（下一帧走 render 而不是 repaint）。
        state.sceneUploaded = false;
        state.sceneDirty = false;
    }

    /**
     * 把 React 镜像的行高同步进内核。
     *
     * 行高的真值源在 React（左侧轨道头与内核必须同源），但**只在镜像值真正变化时**才
     * 推入内核：每帧无条件回灌会把缩放分支刚写入的新行高改回滞后的旧值，产生
     * 「新位置 + 旧行高」的错配帧（见 `lastMirroredRowHeight`）。
     *
     * 【为什么必须是独立的一步、且必须在取视口快照**之前**调用】
     * `scroll.setRowHeight` 会顺带按新行高**钳制竖直位置**（见 `ScrollKernel` 的约束 1），
     * 即它可能改变本帧的视口。若先取快照再同步，本帧就会出现"几何按同步后的行高、
     * 各图层按同步前的位置"的错配 —— 与"竖直缩放抽动"同一类缺陷（几何与视口不同源）。
     * 因此调用方（`draw`）必须先调本函数，再取快照，且两者之间不得插入其它写入。
     *
     * @returns 无返回值；镜像未变化时不产生任何状态变化。
     */
    function syncRowHeightFromMirror(): void {
        const d = data();
        if (d.rowHeight === state.lastMirroredRowHeight) return;
        state.lastMirroredRowHeight = d.rowHeight;
        scroll.setRowHeight(d.rowHeight);
        // React 行高已落地：结算在途的竖直缩放（补写轨道头位置，见该状态的说明）。
        h.settleVerticalZoom();
    }

    /**
     * 判断是否需要重建几何（判据本体在 `shouldRebuildScene`，纯函数、可单测）。
     *
     * 触发条件（任一成立即重建）：显式标脏 / 水平缩放变化 / 主题变化 / 内容引用变化 /
     * **行高变化** / 水平滚动超出余量 / 竖直滚动超出 overscan 行。
     * 余量内的纯滚动不重建 —— 这正是"滚动零重绘"的实现点。
     *
     * 【调用契约】`view` 与 `axis` 必须是**行高镜像同步之后**取的同一份快照
     * （见 `syncRowHeightFromMirror`）：行高同步可能钳制竖直位置，取早了本帧的
     * 几何与视口偏移就不同源。
     *
     * 特殊说明：`view` 必须是**未吸附**的视口真值。几何的记账（`built*`）取自未吸附
     * 值，余量比较同口径才不会在边界上随机多重建一帧；吸附值只服务渲染。
     *
     * @param view 同步后的视口真值快照（未吸附）。
     * @param axis 同一快照派生的内容坐标投影（渲染吸附后的值，供几何记账用）。
     * @returns 已重建时为 true。
     */
    function ensureScene(view: TimelineViewportState, axis: TimelineAxis): boolean {
        const d = data();
        const needsRebuild = shouldRebuildScene({
            sceneDirty: state.sceneDirty,
            builtPxPerSec: state.builtPxPerSec,
            viewPxPerSec: view.pxPerSec,
            builtDarkMode: state.builtDarkMode,
            darkMode: d.darkMode,
            contentChanged: sceneContentChanged(d),
            builtScrollLeftPx: state.builtScrollLeftPx,
            viewScrollLeft: view.scrollLeft,
            builtScrollTopPx: state.builtScrollTopPx,
            viewScrollTop: view.scrollTop,
            // 行高判据与几何同源：几何用内核值构建（见 rebuildInstances），这里也用内核值。
            viewRowHeight: view.rowHeight,
            builtRowHeight: state.builtRowHeight,
            horizontalMarginPx: HORIZONTAL_MARGIN_PX,
            verticalOverscanRows: VERTICAL_OVERSCAN_ROWS,
        });
        if (!needsRebuild) return false;
        rebuildInstances(axis);
        return true;
    }

    return {
        redrawDetails,
        redrawClipHeaderLayer,
        positionDetailLayer,
        snapRenderView,
        currentAxis,
        currentRenderAxis,
        sceneContentChanged,
        rebuildInstances,
        syncRowHeightFromMirror,
        ensureScene,
    };
}
