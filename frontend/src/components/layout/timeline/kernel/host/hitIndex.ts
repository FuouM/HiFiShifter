/**
 * Timeline kernel host · hit testing: the per-track hit index, `hitAt` / `secAt`,
 * clips and fade side under the pointer, and clip header control resolution.
 */
import { CLIP_HEADER_HEIGHT } from "../../constants";
import { type ClipHeaderControl, hitClipHeaderControl } from "../interaction/clipHeaderControls";
import { resolveClipHeaderViewportGeometry } from "../interaction/clipHeaderLayout";
import { type ClipHitRegion, type HitTestClip, hitTest } from "../interaction/hitTest";
import type { FadeContextSide } from "../../FadeContextMenu";
import { buildTimelineClipVisualStyle, resolveFontFamily } from "../../runtime/timelineCanvasStyle";
import { clipItemGain } from "../../clipGain";
import { effectiveFadeSec, hitClipFadeTarget } from "../interaction/fadeTargets";
import { hitOverlapControl } from "../interaction/overlapControls";
import type { TimelineHostContext } from "./hostContext";
import { resolveClipContentKind } from "../../../../../utils/clipContentKind";
import { resolveMidiPreviewIdentity } from "../../../../../features/midiEditor/previewIdentity";

/**
 * 内核命中结果。
 *
 * `hitTest` 的原始结果 + 重叠区解析补充的字段（`partnerClipId` 只在交叉点
 * 抓手上出现：抓手需要同时知道两侧的 clip）。
 */
export type KernelHit = ReturnType<typeof hitTest> & {
    readonly partnerClipId?: string;
    /** 重叠区配对里后开始的 clip（淡化控件的配对信息）。 */
    readonly laterClipId?: string;
    /** 普通左键仍选择绘制在最上层的片段，不受淡化控件归属影响。 */
    readonly foregroundClip?: HitTestClip;
    /**
     * 淡变命中是否为包络线本体（`false` = 区域边缘竖线）。
     *
     * 双击重置曲率只对本体生效（旧实现 `zone.line` / `isLine` 同义）。
     */
    readonly fadeIsLine?: boolean;
    /**
     * 该命中是否由**重叠区解析**改写而来（`hitOverlapControl`）。
     *
     * 用于选择起手阈值：旧实现在重叠区里用的是 9px，其余控件是 3px
     * （见 `OVERLAP_DRAG_THRESHOLD_PX`）。分区名不足以区分来源——重叠区里的
     * 边缘 / 淡变会映射成与普通情形完全相同的 region。
     */
    readonly fromOverlapRegion?: boolean;
};

/**
 * clip 视觉样式的返回类型。
 *
 * 从函数推导而不是手写接口：字段会随绘制端演进而增删，手写副本迟早漏字段，
 * 而漏掉的往往正是命中端需要的那一个。
 */
export type ClipHeaderStyle = ReturnType<typeof buildTimelineClipVisualStyle>;

/** Hit-testing operations (pointer → clip / region / time). */
export interface HitIndexOps {
    rebuildHitIndex(): void;
    ensureHitIndex(): void;
    hitAt(clientX: number, clientY: number): KernelHit;
    secAt(clientX: number): number;
    clipsAtPointer(trackId: string, sec: number): string[];
    fadeSideAt(clipId: string, isOut: boolean): FadeContextSide | null;
    buildHeaderStyle(clip: HitTestClip, clipWidthPx: number): ClipHeaderStyle;
    trailingHeaderOverlapPxOf(hit: {
        readonly clip: HitTestClip;
        readonly trackIndex: number;
    }): number;
    resolveHeaderControl(hit: {
        readonly clip: HitTestClip;
        readonly region: ClipHitRegion;
        readonly trackIndex: number;
        readonly localX: number;
        readonly localY: number;
    }): ClipHeaderControl;
}

/**
 * Create the hit-testing operations bound to one host instance.
 *
 * @param h Host context (state, wiring, and the other modules' operations).
 * @returns The bound operations.
 */
export function createHitIndexOps(h: TimelineHostContext): HitIndexOps {
    const { container, data, scroll, state } = h;

    // ── 命中索引（内容变化时重建）───────────────────────────────────
    // 命中必须覆盖**全部** clip，而不是几何窗口内的可见子集——窗口外的 clip
    // 在滚动回来之前仍需能被点击命中。索引按轨道分桶、桶内按 startSec 升序
    // （命中测试用二分定位候选）。

    /** 重建命中索引（按 clip / 轨道引用变化判定，避免滚动重建时白做）。 */
    function rebuildHitIndex(): void {
        const d = data();
        const map = new Map<string, HitTestClip[]>();
        for (const track of d.tracks) map.set(track.id, []);
        for (const clip of d.clips) {
            const list = map.get(clip.trackId);
            if (list === undefined) continue;
            list.push({
                id: clip.id,
                trackId: clip.trackId,
                startSec: clip.startSec,
                lengthSec: clip.lengthSec,
                // 吸附偏移：**`hitTest` 会消费它**（SnapOffset 手柄的命中区左缘
                // 跟随该值），与下方纯透传的业务字段不同，必须随几何一起更新。
                snapOffsetSec: clip.snapOffsetSec,
                // 以下字段 `hitTest` 本身不消费，只做透传：header 控件级命中需要
                // 它们构造 `buildTimelineClipVisualStyle`（与绘制端同一份样式）。
                muted: clip.muted,
                // 视图片段只带**一层**增益：item 层（旋钮拧的那层）。
                gain: clipItemGain(clip),
                playbackRate: clip.playbackRate,
                name: clip.name,
                groupId: clip.groupId,
                isMidiClip: resolveClipContentKind(clip) !== "audio",
                contentKind: resolveClipContentKind(clip),
                // 身份与监听：MIDI chip 的可见性与"有没有小圆点"都读它们。
                previewIdentityKind: resolveMidiPreviewIdentity(clip).kind,
                midiPreviewEnabled: clip.midiPreviewEnabled === true,
                fadeInSec: clip.fadeInSec,
                autoFadeInSec: clip.autoFadeInSec,
                fadeInShape: clip.fadeInShape,
                fadeInDir: clip.fadeInDir,
                fadeOutSec: clip.fadeOutSec,
                autoFadeOutSec: clip.autoFadeOutSec,
                fadeOutShape: clip.fadeOutShape,
                fadeOutDir: clip.fadeOutDir,
                // 宿主淡化轴随几何一起透传：命中块与画布必须用同一个求值器
                // （见 `fadeHitTargets` 的文件头）。
                hostFades: clip.hostFades,
            });
        }
        for (const list of map.values()) list.sort((a, b) => a.startSec - b.startSec);
        state.hitClipsByTrack = map;
        state.hitTracks = d.tracks;
        state.hitClipsRef = d.clips;
        state.hitTracksRef = d.tracks;
    }

    /** 按需刷新命中索引（引用比较：Redux/Immer 未变更时引用稳定）。 */
    function ensureHitIndex(): void {
        const d = data();
        if (state.hitClipsRef !== d.clips || state.hitTracksRef !== d.tracks) rebuildHitIndex();
    }

    /**
     * 把视口内坐标换算为命中结果（内容坐标下的轨道 + clip）。
     *
     * @param clientX 指针视口坐标 X。
     * @param clientY 指针视口坐标 Y。
     * @returns 命中结果。
     */
    function hitAt(clientX: number, clientY: number): KernelHit {
        const rect = container.getBoundingClientRect();
        const view = scroll.get();
        ensureHitIndex();
        const contentX = view.scrollLeft + (clientX - rect.left);
        const contentY = view.scrollTop + (clientY - rect.top);
        const hit = hitTest({
            contentX,
            contentY,
            pxPerSec: view.pxPerSec,
            rowHeight: view.rowHeight,
            tracks: state.hitTracks,
            clipsByTrack: state.hitClipsByTrack,
            headerHeightPx: CLIP_HEADER_HEIGHT,
        });
        if (hit.kind !== "clip" || hit.region === "header") return hit;
        // SnapOffset 手柄的层级高于重叠区的边缘/淡变控件；重叠解析不能抢走
        // 重叠区左下角的 ◣ 握把。
        if (hit.region === "snap-offset-handle") return hit;

        // ── 重叠区按位置改写（同轨 ≥ 2 个 clip 才有重叠）──
        // 通用命中取视觉最上层的短片段；重叠区还须提供双方的边缘与淡化控件。
        // 按旧实现 `OverlapEditLayer` 的位置规则解析控件，但保留普通点击的前景目标。
        const track = state.hitTracks[hit.trackIndex];
        if (track === undefined) return hit;
        const trackClips = state.hitClipsByTrack.get(track.id) ?? [];
        const overlap =
            trackClips.length >= 2
                ? hitOverlapControl({
                      clips: trackClips,
                      contentX,
                      localY: hit.localY,
                      pxPerSec: view.pxPerSec,
                      rowHeight: view.rowHeight,
                  })
                : null;

        if (overlap !== null) {
            const target = trackClips.find((item) => item.id === overlap.clipId);
            if (target === undefined) return hit;
            const region: ClipHitRegion =
                overlap.kind === "clip-left-edge"
                    ? "left-edge"
                    : overlap.kind === "clip-right-edge"
                      ? "right-edge"
                      : overlap.kind === "crossfade-grip"
                        ? "crossfade-grip"
                        : overlap.fadeSide === "out"
                          ? "fade-out-corner"
                          : "fade-in-corner";
            // 说明：淡变命中（`kind === "fade"`）映射到既有角部区域，复用同一条
            // `clip-fade` 手势——包络线拖拽与角部拖拽在旧实现里是同一个语义（调长度），
            // 只是抓取位置不同。
            // clip 是控件归属，foregroundClip 是 body 前景；二者不能合并。
            // 把 clip 换成 foregroundClip 会让 A 的淡出线去拖 B。
            return {
                kind: "clip",
                clip: target,
                region,
                sec: hit.sec,
                trackIndex: hit.trackIndex,
                localX: contentX - target.startSec * view.pxPerSec,
                localY: hit.localY,
                partnerClipId: overlap.partnerClipId,
                laterClipId: overlap.laterClipId,
                fadeIsLine: overlap.fadeIsLine,
                fromOverlapRegion: true,
                foregroundClip: hit.clip,
            };
        }

        // ── 淡变包络线 / 区域边缘竖线（非重叠情形，**包括同轨只有 1 个 clip**）──
        // 旧实现由 `ClipItem` 内的 `FadeHitLayer` 提供「画线即控件」，沿包络线
        // 任意位置都能抓住调长度；内核原先只有角部小方块能抓，长淡变的曲线
        // 中段完全抓不到。
        //
        // 【必须与重叠判定解耦】淡变控件是**每个 clip 各自**的（旧实现挂在
        // `ClipItem` 内），与"同轨有几个 clip"无关；重叠判定才需要 ≥ 2 个。
        // 曾经这里在 `trackClips.length < 2` 时直接 `return hit`，把单 clip 轨道的
        // 淡变控件整体废掉：按在淡变曲线上会解析成 `body`（拖动 clip），右键也拿不到
        // 淡变菜单。实测（Chrome，同轨仅 1 个 clip）：包络线中段按下的 region 是
        // `body`，而角部小方块仍是 `fade-in-corner`——用户因此"只能碰那个小方块"。
        //
        // 只在 `body` 分区检查：header 有自己的控件；clip 边缘与角部已在
        // `hitTest` 内判过——旧实现的优先级是「clip 边缘 > 淡变边缘线 > 包络线」，
        // 把淡变放在边缘之后正好吻合。
        if (hit.region === "body") {
            const fade = hitClipFadeTarget({
                clip: hit.clip,
                clipLeftPx: hit.clip.startSec * view.pxPerSec,
                clipWidthPx: Math.max(1, hit.clip.lengthSec * view.pxPerSec),
                contentX,
                localY: hit.localY,
                pxPerSec: view.pxPerSec,
                rowHeight: view.rowHeight,
            });
            if (fade !== null) {
                return {
                    kind: "clip",
                    clip: hit.clip,
                    region: fade.side === "out" ? "fade-out-corner" : "fade-in-corner",
                    sec: hit.sec,
                    trackIndex: hit.trackIndex,
                    localX: hit.localX,
                    localY: hit.localY,
                    fadeIsLine: fade.kind === "line",
                };
            }
        }
        return hit;
    }

    /**
     * 把视口内坐标换算为工程时间。
     *
     * @param clientX 指针视口坐标 X。
     * @returns 工程时间（秒，已钳制到 >= 0）。
     */
    function secAt(clientX: number): number {
        const rect = container.getBoundingClientRect();
        const view = scroll.get();
        return Math.max(
            0,
            (view.scrollLeft + (clientX - rect.left)) / Math.max(1e-9, view.pxPerSec),
        );
    }

    /**
     * 收集某轨道上覆盖指定时间点的全部 clip（按 startSec 升序）。
     *
     * 特殊说明：用**闭区间**（`sec <= 右端`）而不是命中测试的半开区间——右键菜单
     * 要列出"指针处有哪些 clip"，相邻紧贴的两个在交界处都该出现（用户可能想选
     * 被压住的那个）。
     *
     * @param trackId 轨道 id。
     * @param sec 工程时间（秒）。
     * @returns clip id 列表。
     */
    function clipsAtPointer(trackId: string, sec: number): string[] {
        ensureHitIndex();
        const list = state.hitClipsByTrack.get(trackId) ?? [];
        const result: string[] = [];
        for (const clip of list) {
            if (sec >= clip.startSec && sec <= clip.startSec + clip.lengthSec) {
                result.push(clip.id);
            }
        }
        return result;
    }

    /**
     * 构造淡变专属菜单的单侧载荷（形状 / 方向 / 生效长度）。
     *
     * 特殊说明：长度取**生效值**（自动交叉淡化 > 0 时覆盖手动值），与绘制端和旧实现
     * `OverlapEditLayer.effectiveFadeInSec` 同一规则——菜单里显示的必须是画面上真正
     * 生效的那个长度，否则会出现「菜单写 0.8s、包络线却是 1.2s」。
     *
     * @param clipId 目标 clip。
     * @param isOut true = 淡出侧，false = 淡入侧。
     * @returns 载荷；clip 已不存在时为 null（调用方退化为不弹菜单）。
     */
    function fadeSideAt(clipId: string, isOut: boolean): FadeContextSide | null {
        const clip = data().clips.find((item) => item.id === clipId);
        if (clip === undefined) return null;
        return {
            clipId,
            isOut,
            shape: (isOut ? clip.fadeOutShape : clip.fadeInShape) ?? 0,
            dir: (isOut ? clip.fadeOutDir : clip.fadeInDir) ?? 0,
            // S 轴只对 continuous 宿主存在；legacy/独立 App 恒 0。
            s: Number((isOut ? clip.fadeOutS : clip.fadeInS) ?? 0) || 0,
            lengthSec: effectiveFadeSec(
                isOut ? clip.fadeOutSec : clip.fadeInSec,
                isOut ? clip.autoFadeOutSec : clip.autoFadeInSec,
            ),
            hostFades: clip.hostFades,
        };
    }

    function buildHeaderStyle(clip: HitTestClip, clipWidthPx: number): ClipHeaderStyle {
        const d = data();
        const track = d.tracks.find((item) => item.id === clip.trackId);
        return buildTimelineClipVisualStyle({
            widthPx: clipWidthPx,
            trackColor: track?.color,
            // 描边只问"是否在选中集合里"。焦点环由 header 的 primary 判定另画，
            // 因此"焦点仍在 C、但 C 未被选中"不会在视觉上装成选中。
            selected: d.selectedClipIds.includes(clip.id),
            muted: clip.muted === true,
            gain: clip.gain ?? 0,
            playbackRate: clip.playbackRate ?? 1,
            name: clip.name ?? "",
            fontFamily: resolveFontFamily(),
            contentKind: clip.contentKind,
            identityKind: clip.previewIdentityKind ?? null,
            midiPreviewEnabled: clip.midiPreviewEnabled === true,
            groupId: clip.groupId,
            isGroupActive: clip.groupId != null && d.activeGroupIds.includes(clip.groupId),
            isGroupDisabled: clip.groupId != null && d.disabledGroupIds.includes(clip.groupId),
            darkMode: d.darkMode,
        });
    }

    /**
     * header 尾部被后序同轨 Clip 覆盖的像素宽度。
     *
     * 与模型侧 `trailingHeaderOverlapPx` 同一口径：取所有后序块中
     * `startSec` 的最小值，再钳到本 Clip 的宽度。命中端用它把前一个 Clip
     * 的尾部标签与名称收在重叠起点之前。
     */
    function trailingHeaderOverlapPxOf(hit: {
        readonly clip: HitTestClip;
        readonly trackIndex: number;
    }): number {
        const view = scroll.get();
        const track = state.hitTracks[hit.trackIndex];
        if (track === undefined) return 0;
        const list = state.hitClipsByTrack.get(track.id) ?? [];
        const clipWidthPx = Math.max(1, hit.clip.lengthSec * view.pxPerSec);
        const clipEndSec = hit.clip.startSec + hit.clip.lengthSec;
        let coveredFromSec = Number.POSITIVE_INFINITY;
        for (const other of list) {
            if (other.id === hit.clip.id) continue;
            const startsAfter =
                other.startSec > hit.clip.startSec + 1e-9 ||
                (Math.abs(other.startSec - hit.clip.startSec) <= 1e-9 &&
                    String(other.id) > String(hit.clip.id));
            if (!startsAfter || other.startSec >= clipEndSec - 1e-9) continue;
            coveredFromSec = Math.min(coveredFromSec, other.startSec);
        }
        if (!Number.isFinite(coveredFromSec)) return 0;
        return Math.max(0, Math.min(clipWidthPx, (clipEndSec - coveredFromSec) * view.pxPerSec));
    }

    /**
     * 判定指针落在 clip header 的哪个控件上。
     *
     * 流程：按 clip 几何与业务字段构造 `buildTimelineClipVisualStyle`（**与绘制端
     * 同一个函数、同一组参数**）→ 交给 `hitClipHeaderControl` 做控件级命中。
     *
     * 特殊说明：必须传 `activeGroupIds` / `disabledGroupIds` / `isMidiClip`——它们
     * 改变 header 控件的**可见性**，而可见性决定偏移量（静音徽标的 x 依赖链徽标
     * 是否显示）。漏传会让命中区整体偏移，表现为"点静音点到了链"。
     *
     * @param hit `hitTest` 的 clip 命中结果（已含 `localX` / `localY`）。
     * @returns 命中的控件；非 header 分区或未命中控件时为 null。
     */
    function resolveHeaderControl(hit: {
        readonly clip: HitTestClip;
        readonly region: ClipHitRegion;
        readonly trackIndex: number;
        readonly localX: number;
        readonly localY: number;
    }): ClipHeaderControl {
        if (hit.region !== "header") return null;
        const view = scroll.get();
        const clipWidthPx = Math.max(1, hit.clip.lengthSec * view.pxPerSec);
        const trailingHeaderOverlapPx = trailingHeaderOverlapPxOf(hit);
        /*
         * 与绘制端同一套**视口几何**：clip 左缘滚出后内容锚在可见左缘，可用宽度
         * 是可见部分的宽度（sticky）。localX 先减掉锚点，样式也按可见宽度重建，
         * 「看到的 = 可点的」才成立。
         */
        const geometry = resolveClipHeaderViewportGeometry({
            clipLeftPx: hit.clip.startSec * view.pxPerSec,
            clipWidthPx,
            trailingOverlapPx: trailingHeaderOverlapPx,
            viewportLeftPx: view.scrollLeft,
            viewportWidthPx: state.viewportWidthPx,
        });
        if (geometry.availableWidthPx <= 0) return null;
        const style = buildHeaderStyle(hit.clip, geometry.availableWidthPx);
        return hitClipHeaderControl({
            localX: hit.localX - geometry.contentLeftPx,
            localY: hit.localY,
            clipWidthPx: geometry.availableWidthPx,
            style,
            headerHeightPx: CLIP_HEADER_HEIGHT,
            trailingHeaderOverlapPx: 0,
        });
    }

    return {
        rebuildHitIndex,
        ensureHitIndex,
        hitAt,
        secAt,
        clipsAtPointer,
        fadeSideAt,
        buildHeaderStyle,
        trailingHeaderOverlapPxOf,
        resolveHeaderControl,
    };
}
