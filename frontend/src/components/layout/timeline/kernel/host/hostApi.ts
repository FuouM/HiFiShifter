/**
 * Timeline kernel host · the public handle (`TimelineKernelHost`) returned by
 * `createTimelineKernelHost`: invalidation, viewport access and commands, header
 * anchors, hit queries, gesture cancel, viewport layer registry. `dispose` is supplied
 * by the factory because it owns the listener and observer wiring.
 */
import { clipItemGain } from "../../clipGain";
import { resolveVerticalZoomScrollTop } from "../input/verticalZoomRequest";
import {
    CLIP_HEADER_RATE_BADGE_ANCHOR_WIDTH_PX,
    resolveClipHeaderLayout,
} from "../interaction/clipHeaderLayout";
import type { HitTestClip } from "../interaction/hitTest";
import type { TimelineHostContext } from "./hostContext";
import { resolveClipContentKind } from "../../../../../utils/clipContentKind";
import type { TimelineKernelHost } from "./hostTypes";

/**
 * Build the public host handle over the host context.
 *
 * @param h Host context (fully assembled).
 * @param dispose Releases every resource and listener the factory created.
 * @returns The host handle.
 */
export function createTimelineKernelHostHandle(
    h: TimelineHostContext,
    dispose: () => void,
): TimelineKernelHost {
    const { container, data, loop, onZoomChange, scroll, state, viewportLayers } = h;

    return {
        invalidateScene() {
            state.sceneDirty = true;
            loop.invalidate();
        },

        paintNow() {
            // 与 rAF 帧**同一条** `draw()`（唯一绘制路径），并取消已排队的那一帧；
            // 未标脏时是空操作（见 `renderLoop.flush`）。
            loop.flush();
        },

        dispatchWheel(event) {
            h.onWheel(event);
        },

        invalidatePlayhead() {
            // 刻意不置 sceneDirty：见接口处的说明（几何重建是 60fps 不可承受的成本）。
            // 卸载后无需自查：`dispose` 会 `loop.stop()`，其后的 `invalidate()`
            // 因 `running === false` 不再调度（见 renderLoop 的设计约束 3）。
            loop.invalidate();
        },

        reclamp() {
            // 内容域（工程时长 / 轨道数）收缩后必须重新钳制滚动位置。
            //
            // 【为什么必须由外部主动调用】旧实现是浏览器的原生滚动容器：`scrollWidth`
            // / `scrollHeight` 一变，浏览器立刻把 `scrollLeft/Top` 夹回合法范围并发
            // 一次 `scroll` 事件。内核自己持有滚动状态，没有这层自动兜底——少了这一
            // 次钳制，删轨 / 缩短工程之后视图会停在越界位置（画面上是空白或错位），
            // 直到用户下次滚动才被纠正。`ScrollKernel` 的契约里写明由宿主负责调用
            // （原先只有 ResizeObserver 那一处）。
            scroll.reclamp();
            state.sceneDirty = true;
            loop.invalidate();
        },

        setScrollTop(px: number) {
            // 由 ScrollKernel 统一钳制；值未变化时不会通知订阅者（因此不会空重绘）。
            scroll.setScrollTop(px);
        },

        setScrollLeft(px: number) {
            scroll.setScrollLeft(px);
        },

        getMirroredTrackListScrollTop() {
            return state.lastTrackListScrollTop;
        },

        isVerticalZoomInFlight() {
            return state.verticalZoomInFlight != null;
        },

        applyPendingVerticalZoom(committedRowHeight: number) {
            if (!Number.isFinite(committedRowHeight)) return;
            const pending = state.pendingVerticalZoom;
            if (pending === null) {
                // 没有待定请求：让内核跟上 React 提交的行高（外部来源：持久化恢复 /
                // 轨道头缩放）。与 `ensureScene` 的镜像回灌同一口径，此处只是让"行高
                // 落地"这一时机不必等到下一次绘制。
                scroll.setRowHeight(committedRowHeight);
                return;
            }
            // 行高还没轮到本次请求（本次提交是别的原因触发的，或行高被别的来源改过）
            // → 保留请求，等真正落地的那次提交。**不得**在此消费掉请求：一旦丢掉，
            // 行高落地时就只剩"改行高、不改位置"，锚点丢失即视口跳动。
            if (Math.abs(pending.rowHeight - committedRowHeight) > 1e-6) return;
            state.pendingVerticalZoom = null;
            // 行高与位置**一次**提交：读侧不会观察到"新行高 + 旧位置"的中间态。
            // 用**已提交**的行高反算位置（不是请求值）——内核不得领先 React。
            scroll.setRowHeightAndScrollTop(
                committedRowHeight,
                resolveVerticalZoomScrollTop(pending, committedRowHeight),
            );
        },

        staleGeometryFrameCount() {
            return state.staleGeometryFrameCount;
        },

        setViewport(next: { pxPerSec?: number; scrollLeft?: number }) {
            const beforePxPerSec = scroll.get().pxPerSec;
            const applied = scroll.setViewport(next);
            // 外部路径改了缩放 → 滚轮缩放的累计基准作废（见 `pendingZoom` 的说明）。
            if (applied.pxPerSec !== beforePxPerSec) state.pendingZoom = null;
            // 缩放真值源在内核：变化时必须回调 React 侧派生量（标尺刻度 / 内容宽度），
            // 否则「网格已缩放、标尺还在旧刻度」。
            if (applied.pxPerSec !== beforePxPerSec) onZoomChange?.(applied.pxPerSec);
            return { scrollLeft: applied.scrollLeft, pxPerSec: applied.pxPerSec };
        },

        getContainerRect() {
            return container.getBoundingClientRect();
        },

        getViewport() {
            const view = scroll.get();
            return {
                scrollLeft: view.scrollLeft,
                scrollTop: view.scrollTop,
                pxPerSec: view.pxPerSec,
                viewportWidth: state.viewportWidthPx,
                viewportHeight: state.viewportHeightPx,
            };
        },

        getAxis() {
            return h.currentAxis();
        },

        getClipHeaderAnchor(clipId, field) {
            const d = data();
            const clip = d.clips.find((item) => item.id === clipId);
            if (clip === undefined) return null;
            const rowIndex = d.tracks.findIndex((item) => item.id === clip.trackId);
            if (rowIndex < 0) return null;
            const view = scroll.get();
            const clipWidthPx = Math.max(1, clip.lengthSec * view.pxPerSec);
            const style = h.buildHeaderStyle(
                {
                    id: clip.id,
                    trackId: clip.trackId,
                    startSec: clip.startSec,
                    lengthSec: clip.lengthSec,
                    muted: clip.muted,
                    gain: clipItemGain(clip),
                    playbackRate: clip.playbackRate,
                    name: clip.name,
                    groupId: clip.groupId,
                    isMidiClip: resolveClipContentKind(clip) !== "audio",
                    contentKind: resolveClipContentKind(clip),
                },
                clipWidthPx,
            );
            const clipLeftPx = clip.startSec * view.pxPerSec;
            const rowTopPx = rowIndex * view.rowHeight;
            if (field === "name") {
                const hitClip: HitTestClip = {
                    id: clip.id,
                    trackId: clip.trackId,
                    startSec: clip.startSec,
                    lengthSec: clip.lengthSec,
                    muted: clip.muted,
                    gain: clipItemGain(clip),
                    playbackRate: clip.playbackRate,
                    name: clip.name,
                    groupId: clip.groupId,
                    isMidiClip: resolveClipContentKind(clip) !== "audio",
                    contentKind: resolveClipContentKind(clip),
                };
                const headerLayout = resolveClipHeaderLayout({
                    clipWidthPx,
                    trailingOverlapPx: h.trailingHeaderOverlapPxOf({
                        clip: hitClip,
                        trackIndex: rowIndex,
                    }),
                    leadingControlsWidth: style.leadingControlsWidth,
                    showGainLabel: style.showGainLabel,
                    showPlaybackRate: style.showPlaybackRate,
                    gainLabelWidth: style.gainLabelWidth,
                    rateLabelWidth: style.rateLabelWidth,
                });
                const left = clipLeftPx + headerLayout.nameLeftPx;
                const available = headerLayout.nameWidthPx;
                return {
                    contentLeftPx: left,
                    contentTopPx: rowTopPx,
                    widthPx: Math.max(60, Math.min(240, available)),
                };
            }
            if (field === "gain") {
                const headerLayout = resolveClipHeaderLayout({
                    clipWidthPx,
                    trailingOverlapPx: h.trailingHeaderOverlapPxOf({
                        clip: {
                            id: clip.id,
                            trackId: clip.trackId,
                            startSec: clip.startSec,
                            lengthSec: clip.lengthSec,
                        },
                        trackIndex: rowIndex,
                    }),
                    leadingControlsWidth: style.leadingControlsWidth,
                    showGainLabel: style.showGainLabel,
                    showPlaybackRate: style.showPlaybackRate,
                    gainLabelWidth: style.gainLabelWidth,
                    rateLabelWidth: style.rateLabelWidth,
                });
                return {
                    contentLeftPx: clipLeftPx + headerLayout.gainLabelLeftPx,
                    contentTopPx: rowTopPx,
                    widthPx: CLIP_HEADER_RATE_BADGE_ANCHOR_WIDTH_PX,
                };
            }
            const headerLayout = resolveClipHeaderLayout({
                clipWidthPx,
                trailingOverlapPx: h.trailingHeaderOverlapPxOf({
                    clip: {
                        id: clip.id,
                        trackId: clip.trackId,
                        startSec: clip.startSec,
                        lengthSec: clip.lengthSec,
                    },
                    trackIndex: rowIndex,
                }),
                leadingControlsWidth: style.leadingControlsWidth,
                showGainLabel: style.showGainLabel,
                showPlaybackRate: style.showPlaybackRate,
                gainLabelWidth: style.gainLabelWidth,
                rateLabelWidth: style.rateLabelWidth,
            });
            return {
                contentLeftPx: clipLeftPx + headerLayout.rateLabelLeftPx,
                contentTopPx: rowTopPx,
                widthPx: CLIP_HEADER_RATE_BADGE_ANCHOR_WIDTH_PX,
            };
        },

        hitTestAt(clientX: number, clientY: number) {
            return h.hitAt(clientX, clientY).kind === "clip" ? "clip" : "empty";
        },

        cancelActiveGesture() {
            // 与系统抢占（pointercancel）走**同一条**收尾路径：回滚乐观值、
            // 不提交、释放捕获、停掉边缘自动滚屏。合成事件只用来满足形状，
            // 坐标全零且标记 synthetic —— seek 类提交必须跳过（见收尾函数的说明）。
            h.finalizeActiveGesture(
                {
                    clientX: 0,
                    clientY: 0,
                    ctrlKey: false,
                    shiftKey: false,
                    altKey: false,
                    metaKey: false,
                },
                true,
                null,
                true,
            );
        },

        debugClipDetails(clipId: string) {
            const clip = h.state.detailDrawClips.find((entry) => entry.id === clipId);
            if (!clip) return null;
            const headerHeight = Math.max(1, Math.min(clip.heightPx, clip.headerHeightPx));
            const noteBlocks = (preview: unknown) => {
                const value = preview as
                    | {
                          mode?: string;
                          blocks?: readonly {
                              leftPx: number;
                              topPx: number;
                              widthPx: number;
                              heightPx: number;
                          }[];
                      }
                    | undefined;
                if (value?.mode !== "blocks" || value.blocks == null) return [];
                return value.blocks.slice(0, 256).map((block) => ({
                    leftPx: block.leftPx,
                    topPx: block.topPx,
                    widthPx: block.widthPx,
                    heightPx: block.heightPx,
                }));
            };
            return {
                id: clip.id,
                leftPx: clip.leftPx,
                topPx: clip.topPx,
                widthPx: clip.widthPx,
                heightPx: clip.heightPx,
                bodyTopPx: clip.topPx + headerHeight,
                bodyHeightPx: Math.max(1, clip.heightPx - headerHeight),
                midiLoopMarkerOffsetsPx: clip.midiLoopMarkerOffsetsPx ?? null,
                takeLaneSeparatorOffsetsPx: clip.takeLaneSeparatorOffsetsPx ?? null,
                midiTakePreviewLanes:
                    clip.midiTakePreviewLanes?.map((lane) => ({
                        takeId: lane.takeId,
                        topPx: lane.topPx,
                        heightPx: lane.heightPx,
                        inactive: lane.inactive,
                        loopMarkersPx: lane.loopMarkersPx ?? null,
                        noteMode: lane.notePreview?.mode ?? null,
                        noteBlocks: noteBlocks(lane.notePreview),
                        pitchCurvePx: (lane.pitchCurvePx ?? []).slice(0, 256),
                    })) ?? null,
                midiNotePreviewBlocks: noteBlocks(clip.midiNotePreviewPx),
            };
        },

        debugHitAt(clientX: number, clientY: number) {
            const hit = h.hitAt(clientX, clientY);
            if (hit.kind !== "clip") {
                return { kind: hit.kind, sec: hit.sec };
            }
            return {
                kind: hit.kind,
                region: hit.region,
                control: h.resolveHeaderControl(hit) ?? undefined,
                clipId: hit.clip.id,
                localX: hit.localX,
                localY: hit.localY,
                sec: hit.sec,
            };
        },

        registerViewportLayer(layer, order) {
            viewportLayers.push({ name: layer.name, paint: layer.paint, order });
            viewportLayers.sort((a, b) => a.order - b.order);
            return () => {
                const index = viewportLayers.findIndex((item) => item.name === layer.name);
                if (index >= 0) viewportLayers.splice(index, 1);
            };
        },

        dispose,
    };
}
