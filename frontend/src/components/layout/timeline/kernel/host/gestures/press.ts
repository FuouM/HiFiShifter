/**
 * Timeline kernel host · left-button press on the tracks: hit resolution, double click,
 * header control dispatch, the pending-select gesture (click vs drag), blank-area seek,
 * and the click finalize (select / seek / header action / take switch).
 */
import {
    resolveClipSelectionModifiers,
    type ClipSelectionModifierState,
} from "../../../../../../features/keybindings/clipSelectionModifiers";
import { modifierView } from "../../../../../../features/keybindings/modifierState";
import { isPluginMode } from "../../../../../../services/hostCapabilities";
import { CLIP_BODY_PADDING_Y, CLIP_HEADER_HEIGHT } from "../../../constants";
import { isFadeShapeCycleModifierHeld } from "../../../fadeShapeCycle";
import { noteFadeLinePointerDown } from "../../../hooks/fadeLineClickGesture";
import { pointerSecAt } from "../../../runtime/dragAnchor.js";
import { hitInactiveTakeLane } from "../../../takeLanes";
import type { FadeSide } from "../../interaction/dragGeometry";
import { effectiveFadeSec } from "../../interaction/fadeTargets";
import type { ClipHitRegion, HitTestClip } from "../../interaction/hitTest";
import { resolveOverlapPressTarget } from "../../interaction/overlapPress";
import type { TimelineHostContext } from "../hostContext";
import { dragModifiersOf } from "./dragModifiers";
import { beginGainGesture } from "./gain";
import type { Gesture, GestureEndEvent } from "./gestureTypes";
import { DOUBLE_CLICK_INTERVAL_MS, DOUBLE_CLICK_MOVE_PX } from "./thresholds";
// （拖拽起手的选区收敛判定在面板侧，见 `interaction/primeSelection`：它需要
// "选区来源"这一 Redux 事实，宿主不持有。）

/** Press / click operations. */
export interface PressGestureOps {
    resolveSelectionMods(event: PointerEvent | MouseEvent): ClipSelectionModifierState;
    primeSelectionOnPress(
        clipId: string,
        region: ClipHitRegion,
        selectionMods: ReturnType<typeof resolveClipSelectionModifiers> | null,
        clientX: number,
        fromOverlapRegion: boolean,
    ): void;
    resolveClickSeekSec(
        gesture: Extract<Gesture, { kind: "pending-select" }>,
        event: GestureEndEvent,
    ): number | null;
    screenAnchor(clientX: number, clientY: number): { x: number; y: number };
    resolveInactiveTakeIdAtPress(
        hit: {
            readonly clip: HitTestClip;
            readonly region: ClipHitRegion;
            readonly localY: number;
        },
        event: PointerEvent,
    ): string | null;
    startPrimaryGesture(event: PointerEvent): void;
    finalizePendingSelectGesture(
        event: GestureEndEvent,
        cancelled: boolean,
        pointerId: number | null,
        synthetic: boolean,
    ): boolean;
}

/**
 * Create the press / click operations bound to one host instance.
 *
 * @param h Host context.
 * @returns The bound operations.
 */
export function createPressGestureOps(h: TimelineHostContext): PressGestureOps {
    const { container, data, interactions, scroll, state } = h;

    /**
     * 解析「点击选择」的两个修饰键（多选切换 / 范围选择）。
     *
     * 【为什么必须在宿主这里解析】选中语义属于面板（它持有锚点与多选集合），但
     * **「按了什么键」必须在按下那一刻由宿主快照**——收尾时才读事件早就没有
     * 修饰键状态了（指针事件只在按下/移动时携带）。
     *
     * 复用旧实现的 `resolveClipSelectionModifiers`（单一事实来源）：它同时处理
     * 「两个修饰键互斥」与「物理 Alt 旁路」两条规则。各写一份必然分叉——用户把
     * 拉伸绑到 Ctrl/Shift 时，写死 Ctrl 的内核会连选择一起搞错。
     *
     * @param event 指针事件。
     * @returns 面板可直接消费的解析结果。
     */
    function resolveSelectionMods(event: PointerEvent | MouseEvent): ClipSelectionModifierState {
        const kb = data().keybindings;
        return resolveClipSelectionModifiers({
            // 与 `dragModifiersOf` 同一口径：虚拟修饰键必须参与「多选切换 /
            // 范围选择」的判定，否则手机上永远只能单选。
            event: modifierView(event),
            multiSelectToggleKb: kb.clipMultiSelectToggle ?? { key: "Control" },
            rangeSelectKb: kb.clipRangeSelect ?? { key: "Shift" },
        });
    }

    /**
     * 「按下即选中」：旧实现每个 DOM 交互层的 `pointerdown` 都会先把被点的 clip
     * 纳入选中集合。
     *
     * 【为什么要在这里做】旧实现在**按下**那一刻就选中，因此"直接拖动一个未选中的
     * clip"在松手后它是选中的。内核原先只在 pointerup 走选中逻辑，而拖动手势根本
     * 不经过那条分支——表现为「把没选中的 clip 拖到别处，它最后还是没被选中」。
     *
     * 【门控分两档（与旧实现逐层对齐）】
     * - clip 本体 / 边缘 / 淡变角（`ClipItem` / `ClipEdgeHandles`）：受
     *   `selectionMods.shouldPrimeSelection` 门控（改绑与两键互斥规则由
     *   `resolveClipSelectionModifiers` 统一给出，不在这里重写）；
     * - 重叠区控件与 SnapOffset 手柄（`OverlapEditLayer`）：**不看**该标志，
     *   只要 clip 当前不在选中集合里就纳入。
     *
     * @param clipId 被按下的 clip。
     * @param region 命中分区。
     * @param selectionMods 按下时解析的选择修饰键（null = 未解析，跳过）。
     * @param clientX 指针视口 x（记入范围选择的锚点位置）。
     * @param fromOverlapRegion 命中是否由重叠区解析改写而来。
     * @returns 无返回值。
     */
    function primeSelectionOnPress(
        clipId: string,
        region: ClipHitRegion,
        selectionMods: ReturnType<typeof resolveClipSelectionModifiers> | null,
        clientX: number,
        fromOverlapRegion: boolean,
    ): void {
        if (selectionMods === null) return;
        const d = data();
        const isSelected = d.selectedClipIds.includes(clipId);
        if (isSelected) return;
        const ungated = fromOverlapRegion || region === "snap-offset-handle";
        if (!ungated && !selectionMods.shouldPrimeSelection) return;
        // `additive = false` / `rangeSelect = false` 等价于旧实现的
        // `ensureSelected + recordLastClickPosition + selectClipRemote`。
        interactions?.onSelectClip?.(clipId, false, false, clientX);
    }

    /**
     * 单击（未拖动）时播放头应落到哪一秒。
     *
     * 旧实现里每个交互层的"单击"语义都不同，这里逐条对齐：
     * - **clip 本体 / header**：跳到**点击位置**（`ClipItem` 的 `seekFromClientX`）；
     * - **trim 边缘**：跳到**该边缘**（`ClipEdgeHandles` 的 `seekToEdgeClientX`）；
     * - **淡变角 / 包络线**：跳到淡变区的**内侧边缘**——淡入 → `起点 + 淡变长度`，
     *   淡出 → `右端 − 淡变长度`（长度取**生效**值，自动交叉淡化优先）；
     * - **交叉点抓手**：跳到点击位置（旧实现明确"抓手仍按点击位置跳转"）；
     * - **SnapOffset 手柄**：**不** seek（旧实现只把它纳入选中）；
     * - 命中 inactive take lane 的单击：切换 Take，不 seek。
     *
     * 旧实现还在 body / header 的点击上加了一道门：按住物理 Alt 或任一**选择**
     * 修饰键（原始标志，不是解析后的"是否生效"）时不 seek —— 那些是"我要编辑 /
     * 多选"的意图，不该顺带把播放头挪走。
     *
     * @param gesture 待选中手势（携带按下时的几何与修饰键快照）。
     * @param event 抬起事件（取点击位置）。
     * @returns 目标秒；本次单击不应 seek 时为 null。
     */
    function resolveClickSeekSec(
        gesture: Extract<Gesture, { kind: "pending-select" }>,
        event: {
            readonly clientX: number;
            readonly clientY: number;
            readonly ctrlKey: boolean;
            readonly shiftKey: boolean;
            readonly altKey: boolean;
            readonly metaKey: boolean;
        },
    ): number | null {
        if (gesture.region === "snap-offset-handle") return null;
        if (gesture.inactiveTakeId !== null) return null;
        if (gesture.overlapClickClipId !== undefined) return h.secAt(event.clientX);
        if (gesture.region === "left-edge") return gesture.originStartSec;
        if (gesture.region === "right-edge") {
            return gesture.originStartSec + gesture.lengthSec;
        }
        if (gesture.region === "fade-in-corner" || gesture.region === "fade-out-corner") {
            const clip = data().clips.find((item) => item.id === gesture.clipId);
            if (clip === undefined) return null;
            const fadeSec =
                gesture.region === "fade-in-corner"
                    ? effectiveFadeSec(clip.fadeInSec, clip.autoFadeInSec)
                    : effectiveFadeSec(clip.fadeOutSec, clip.autoFadeOutSec);
            return gesture.region === "fade-in-corner"
                ? gesture.originStartSec + fadeSec
                : gesture.originStartSec + gesture.lengthSec - fadeSec;
        }
        if (gesture.region === "crossfade-grip") return h.secAt(event.clientX);
        const mods = gesture.selectionMods;
        if (mods.altKeyDown || mods.multiSelectToggleRaw || mods.rangeSelectRaw) return null;
        return h.secAt(event.clientX);
    }

    /**
     * 把视口内坐标换算为屏幕坐标（供浮层 / 输入框锚点使用）。
     *
     * @param clientX 指针视口坐标 x。@param clientY 指针视口坐标 y。
     * @returns 与指针同位置的屏幕坐标（浮层需要的是 `clientX/Y`，直接透传）。
     */
    function screenAnchor(clientX: number, clientY: number): { x: number; y: number } {
        return { x: clientX, y: clientY };
    }

    /**
     * 按下时解析命中的 inactive take lane（多 Take 平铺）。
     *
     * 流程：只接管「body 分区 + 无修饰键」的按下（与旧实现 `ClipItem` 的
     * `!altKeyDown && !doShiftRangeSelect && !doCtrlToggleOnly` 同源——拖拽仍走正常
     * 移动流程，编辑修饰键优先）→ 用与波形 / DOM 命中同一套 `takeLanes` 数学
     * 判定指针落在哪条非活跃 lane 上。
     *
     * @param hit 命中结果。@param event 指针事件（取修饰键与指针位置）。
     * @returns 命中的 take id；未命中或条件不满足时为 null。
     */
    function resolveInactiveTakeIdAtPress(
        hit: {
            readonly clip: HitTestClip;
            readonly region: ClipHitRegion;
            readonly localY: number;
        },
        event: PointerEvent,
    ): string | null {
        if (hit.region !== "body") return null;
        // 插件模式不提供 take 切换。
        //
        // 【为什么】插件里的 take 是**宿主**的所有物：切本地的 active take 不会改变
        // 宿主播放的内容，下一次宿主清单刷新还会把 `takes` / `active_take_id` 覆盖回去
        // —— 那是"点了没反应"的假控件，比不提供更糟。lane 本身仍作为**元数据**绘制
        // （宿主枚举到几个 take、哪个是 active、哪个倒放），只是不可点。
        if (isPluginMode()) return null;
        // 编辑修饰键优先于「点击切换 Take」（旧实现 `ClipItem` 同源）：物理 Alt
        // 旁路 + **解析后**的多选 / 范围选择修饰键。不能写死物理 Ctrl/Shift/Cmd——
        // 用户改绑选择修饰键后，写死的判定会把"选择 + 点击 lane"误当成切换 Take，
        // 反过来也会让改绑后的选择修饰键无法在选择的同时切换 Take。
        const selectionMods = resolveSelectionMods(event);
        if (
            event.altKey ||
            selectionMods.multiSelectToggleActive ||
            selectionMods.rangeSelectActive
        ) {
            return null;
        }
        const clip = data().clips.find((item) => item.id === hit.clip.id);
        if (clip === undefined) return null;
        const rowHeight = scroll.get().rowHeight;
        const bodyHeightPx = Math.max(1, rowHeight - CLIP_BODY_PADDING_Y - CLIP_HEADER_HEIGHT);
        return (
            hitInactiveTakeLane(
                clip,
                data().showAllTakes,
                bodyHeightPx,
                hit.localY - CLIP_HEADER_HEIGHT,
            )?.takeId ?? null
        );
    }

    /** 左键按下：命中 clip → 待选中/待拖拽；命中空白 → 立即 seek 并进入拖拽 seek。 */
    function startPrimaryGesture(event: PointerEvent): void {
        /*
         * 重叠区按下：单击目标与拖拽控件归属分开。
         *
         * hitAt 的 clip 是控件归属（A 的淡出线仍是 A），foregroundClip 只是
         * body 的视觉最上层。无修饰键的控件单击保留既有的「选前景」手感；
         * 只有超过拖拽阈值才改选控件归属，并继续编辑原 region。这样既不会让
         * A 的淡出线去拖 B，也不会把一次普通点击变成选中 A。
         *
         * header 控件（静音 / 链 / 共振峰 / 旋钮 / 徽标）仍由
         * resolveHeaderControl 单独识别，不进入重叠区解析。
         */
        const rawHit = h.hitAt(event.clientX, event.clientY);
        const pressModifiers = modifierView(event);
        const press = resolveOverlapPressTarget(rawHit, {
            altKey: pressModifiers.altKey,
            ctrlKey: pressModifiers.ctrlKey,
            metaKey: pressModifiers.metaKey === true,
            shiftKey: pressModifiers.shiftKey,
        });
        const hit = press.hit;
        const overlapClickClipId = press.plainControlClick
            ? (press.selectionClipId ?? undefined)
            : undefined;
        if (hit.kind === "clip" && interactions?.geometryReadOnly) {
            const intercepted = interactions.onClipPointerDownIntercept?.({
                clipId: hit.clip.id,
                clientX: event.clientX,
                clientY: event.clientY,
                pointerId: event.pointerId,
                modifiers: dragModifiersOf(event),
                container,
            });
            if (!intercepted) {
                // 修饰键走统一解析（可改绑 / 互斥 / 物理 Alt 旁路），与其它
                // onSelectClip 调用点同一契约；写死 Ctrl/Shift 会绕过用户的改绑。
                const selectionMods = resolveSelectionMods(event);
                interactions.onSelectClip?.(
                    overlapClickClipId ?? hit.clip.id,
                    selectionMods.multiSelectToggleActive,
                    selectionMods.rangeSelectActive,
                    event.clientX,
                );
            }
            return;
        }
        if (hit.kind === "clip") {
            // 面板可在此整体接管（例如 `Alt + Shift` 竖直拖 = 调音高，复用旧实现的
            // 状态机）。返回 true 时内核不启动任何自己的手势。
            //
            // 特殊说明：拦截判定放在 **header 控件解析之后**——旧实现里
            // `ClipHeader` 的按钮与 `ClipEdgeHandles` / 淡变控件 / SnapOffset 握把
            // 都在自己的 pointerdown 里 `stopPropagation`，事件根本到不了 clip 本体，
            // 因此 `Alt+Shift` 在**边缘**上仍是"拉伸"、在**徽标/旋钮**上仍是各自的动作。
            // 内核原先把拦截放在所有分区判定之前，导致 `Alt+Shift` 在边缘 / 徽标上
            // 都会变成调音高。
            if (
                h.resolveHeaderControl(hit) === null &&
                hit.region !== "left-edge" &&
                hit.region !== "right-edge" &&
                hit.region !== "fade-in-corner" &&
                hit.region !== "fade-out-corner" &&
                hit.region !== "snap-offset-handle" &&
                interactions?.onClipPointerDownIntercept?.({
                    clipId: hit.clip.id,
                    clientX: event.clientX,
                    clientY: event.clientY,
                    pointerId: event.pointerId,
                    modifiers: dragModifiersOf(event),
                    container,
                }) === true
            ) {
                return;
            }
            // 双击判定（参数与旧实现 `ClipItem` 一致）：命中后请求参数编辑器按
            // clip 起止范围创建选区，**不**进入选中 / 拖拽手势（旧实现同样在
            // 第二次按下时拦截并 return）。第一次按下只记待定，若随后发生拖拽，
            // 待定记录会在手势升级时失效（见 onGesturePointerMove）。
            const previousPress = state.lastClipPress;
            const isDoubleClick =
                previousPress != null &&
                previousPress.pointerId === event.pointerId &&
                Math.abs(previousPress.clientX - event.clientX) <= DOUBLE_CLICK_MOVE_PX &&
                Math.abs(previousPress.clientY - event.clientY) <= DOUBLE_CLICK_MOVE_PX &&
                performance.now() - previousPress.time <= DOUBLE_CLICK_INTERVAL_MS;
            state.lastClipPress = isDoubleClick
                ? null
                : {
                      pointerId: event.pointerId,
                      clientX: event.clientX,
                      clientY: event.clientY,
                      time: performance.now(),
                  };
            // ── 淡变包络线 / 交叉点抓手的双击 = 重置曲率 ──
            // 用旧实现同一套判定（时间窗 + 目标键，见 `fadeLineClickGesture`）：
            // 位置无关——包络线很细，用户两次点击很难落在同一像素上，按位置判双击
            // 会经常失效。循环修饰键按住时循环优先，双击让位（与旧实现一致）。
            const fadeCycleHeld = isFadeShapeCycleModifierHeld(
                data().keybindings.fadeShapeCycle,
                event,
            );
            if (
                hit.region === "fade-in-corner" ||
                hit.region === "fade-out-corner" ||
                hit.region === "crossfade-grip"
            ) {
                const isGrip = hit.region === "crossfade-grip";
                const pressKey = isGrip
                    ? `${hit.clip.id}:${hit.partnerClipId ?? ""}:grip`
                    : `${hit.clip.id}:${hit.region}`;
                if (!fadeCycleHeld && noteFadeLinePointerDown(pressKey) === "double") {
                    // 抓手 = 同时重置两侧；包络线**本体** = 只重置该侧；
                    // 区域边缘竖线不参与（旧实现的 `zone.line` 门槛）。
                    const sides = isGrip
                        ? hit.partnerClipId === undefined
                            ? null
                            : [
                                  { clipId: hit.partnerClipId, isOut: true },
                                  { clipId: hit.clip.id, isOut: false },
                              ]
                        : hit.fadeIsLine === true
                          ? [{ clipId: hit.clip.id, isOut: hit.region === "fade-out-corner" }]
                          : null;
                    if (sides !== null && !interactions?.fadeCurvatureReadOnly) {
                        event.preventDefault();
                        interactions?.onResetFadeCurvature?.(sides);
                        return;
                    }
                }
            }

            if (isDoubleClick) {
                // 名称区双击 → 重命名；旋钮双击 → 重置 0 dB；增益 / 速率徽标双击 →
                // 行内编辑。clip **主体**双击**不再**创建参数编辑器选区——它极易与
                // 「选中 clip」的多次点击误触混淆，且会顺带把复制/剪切的焦点切到参数
                // 编辑器侧，干扰 clip 自身的复制/剪切。因此主体双击降级为一次普通
                // 点击，继续往下走选中 / 拖拽逻辑（handled = false 时不在此返回）。
                // 「在参数编辑器内为 Clip 创建选区」统一改由按住 `modifier.clipRangeToParamSelection`
                // （默认 Alt）的右键单击手势承担（见右键手势 finalize 处）。
                //
                // 阻止默认动作：否则浏览器会把焦点移到被点击的容器上，而重命名输入框
                // 是在本次 pointerdown 内同步挂载的——刚聚焦就被夺走焦点，其 onBlur
                // 会把这次编辑当作"点开又点走"立刻取消。
                event.preventDefault();
                const anchor = screenAnchor(event.clientX, event.clientY);
                const control = h.resolveHeaderControl(hit);
                let handled = true;
                if (control === "name") {
                    interactions?.onRenameClipStart?.(hit.clip.id, anchor.x, anchor.y);
                } else if (control === "gain-knob") {
                    // 双击旋钮 = 恢复 0 dB（手册：「双击恢复为 0 dB」）。
                    interactions?.onGainReset?.(hit.clip.id);
                } else if (control === "identity") {
                    // 双击 chip 与单击同义（幂等）。
                    interactions?.onMidiChipActivate?.(hit.clip.id);
                } else if (control === "gain-label" || control === "rate-label") {
                    // 双击徽标 = 原地输入数值（手册：「双击徽标即可在原位置输入数值」）。
                    interactions?.onBadgeEditStart?.(
                        hit.clip.id,
                        control === "gain-label" ? "gain" : "rate",
                        anchor.x,
                        anchor.y,
                    );
                } else {
                    // clip 主体双击：先问面板（MIDI Clip 打开音符编辑器），
                    // 没有任何接管者时仍退回普通点击。
                    handled = interactions?.onClipDoubleClick?.({ clipId: hit.clip.id }) === true;
                }
                if (handled) return;
            }

            // ── header 控件级分派 ──
            // 位于双击判定之后：双击优先级更高（名称区双击进入重命名，而不是
            // 触发一次"开始编辑"再被双击覆盖）。
            const control = h.resolveHeaderControl(hit);
            if (control !== null) {
                // 阻止默认动作（焦点转移）：行内编辑输入框是在本次 pointerdown 内
                // 同步挂载并自动聚焦的，浏览器随后把焦点移到容器会让它立刻失焦，
                // 表现为"点了标签但输入框一闪即消"。`name` 不消费（要继续走选中 /
                // 拖拽），因此只对真正被消费的控件生效。
                if (control !== "name") event.preventDefault();
                if (control === "gain-knob") {
                    // 音量旋钮 = **拖动调值**（旧实现 3px 起手阈值），双击重置 0 dB。
                    // 单击不做任何事（手册：「音量旋钮依然可以直接上下拖动，双击恢复为
                    // 0 dB」；数值输入在**徽标**上）。
                    //
                    // 双击不需要在这里判定：旋钮属于 clip 命中，双击记录由上方
                    // `lastClipPress` 统一维护，双击分支（`isDoubleClick`）已按
                    // `control === "gain-knob"` 派发 `onGainReset`。这里若再判一次，
                    // 读到的会是**本次**按下（上方刚写过），永远判成双击。
                    state.gesture = beginGainGesture(hit.clip.id, event.clientX, event.clientY);
                    return;
                }
                // 增益 / 速率徽标：单击不进入编辑（手册：「双击徽标即可在原位置输入
                // 数值」），因此这里只放行——继续往下走选中 / 拖拽，双击在双击分支处理。
                if (
                    control === "mute" ||
                    control === "chain" ||
                    control === "formant" ||
                    control === "identity"
                ) {
                    // 消费型控件：按下**吃掉**事件（不选中、不拖拽），动作延后到松开
                    // 且指针仍在同一控件上时触发——旧实现是 `<button onClick>` 加法
                    // `onPointerDown` 里的 `stopPropagation`。见手势类型里
                    // `headerControl` 的说明。
                    state.gesture = {
                        kind: "pending-select",
                        startClientX: event.clientX,
                        startClientY: event.clientY,
                        clipId: hit.clip.id,
                        region: hit.region,
                        headerControl: control,
                        cycleHeld: false,
                        startPointerSec: 0,
                        startPxPerSec: scroll.get().pxPerSec,
                        startContentY: 0,
                        originStartSec: hit.clip.startSec,
                        originTrackId: hit.clip.trackId,
                        lengthSec: hit.clip.lengthSec,
                        originFadeSec: 0,
                        originSnapOffsetSec: 0,
                        inactiveTakeId: null,
                        pressSec: hit.sec,
                        selectionMods: resolveSelectionMods(event),
                    };
                    try {
                        container.setPointerCapture(event.pointerId);
                    } catch {
                        // 捕获失败不影响手势（window 上的 move 监听仍会收到事件）。
                    }
                    return;
                }
                // `name`：单击仍走选中 / 拖拽（只有双击才重命名），继续往下走。
            }

            const rect = container.getBoundingClientRect();
            const view = scroll.get();
            // 淡变角需要当前的淡变长度：命中索引只带几何字段，这里按 region
            // 决定取哪一侧，避免把手势升级时的分支判断散落到多处。
            const fadeSide: FadeSide | null =
                hit.region === "fade-in-corner"
                    ? "in"
                    : hit.region === "fade-out-corner"
                      ? "out"
                      : null;
            const clipInfo =
                fadeSide === null
                    ? undefined
                    : data().clips.find((item) => item.id === hit.clip.id);
            state.gesture = {
                kind: "pending-select",
                startClientX: event.clientX,
                startClientY: event.clientY,
                clipId: hit.clip.id,
                overlapClickClipId,
                region: hit.region,
                partnerClipId: hit.partnerClipId,
                fromOverlapRegion: hit.fromOverlapRegion === true,
                headerControl: null,
                // 循环修饰键只在淡变控件 / 抓手上起作用（其他分区的单击语义不变）。
                cycleHeld:
                    fadeCycleHeld &&
                    (hit.region === "fade-in-corner" ||
                        hit.region === "fade-out-corner" ||
                        hit.region === "crossfade-grip"),
                startPointerSec: pointerSecAt({
                    scrollLeftPx: view.scrollLeft,
                    pxPerSec: view.pxPerSec,
                    clientX: event.clientX,
                    rectLeft: rect.left,
                }),
                startContentY: view.scrollTop + (event.clientY - rect.top),
                startPxPerSec: view.pxPerSec,
                originStartSec: hit.clip.startSec,
                originTrackId: hit.clip.trackId,
                lengthSec: hit.clip.lengthSec,
                // 淡变角拖拽的**起点长度** = **生效**淡变（自动交叉淡化 > 0 时它赢），
                // 而不是手动值。旧实现 `useEditDrag` 的 `basefadeInSec` 同源：
                // 用户看到的是自动交叉淡化那条包络线，从它开始拖才不会"一跳到底"。
                originFadeSec:
                    fadeSide === "in"
                        ? effectiveFadeSec(clipInfo?.fadeInSec, clipInfo?.autoFadeInSec)
                        : fadeSide === "out"
                          ? effectiveFadeSec(clipInfo?.fadeOutSec, clipInfo?.autoFadeOutSec)
                          : 0,
                // 吸附偏移直接取命中索引里的值（与 hitTest 判定手柄位置用的是
                // 同一份数据，不另查一次 `data().clips`——两份来源迟早漂移）。
                originSnapOffsetSec:
                    hit.region === "snap-offset-handle"
                        ? Math.max(0, Number(hit.clip.snapOffsetSec) || 0)
                        : 0,
                inactiveTakeId: resolveInactiveTakeIdAtPress(hit, event),
                pressSec: hit.sec,
                selectionMods: resolveSelectionMods(event),
            };
            primeSelectionOnPress(
                overlapClickClipId ?? hit.clip.id,
                hit.region,
                state.gesture.kind === "pending-select" ? state.gesture.selectionMods : null,
                event.clientX,
                hit.fromOverlapRegion === true,
            );
        } else {
            // 空白按下 = seek。双击空白**不再**创建 MIDI 片段：本项目的工作流
            // 重心是人声编辑，新建片段走显式入口（工具栏 / 菜单 / 对话框）。
            state.gesture = {
                kind: "seek",
                startClientX: event.clientX,
                startClientY: event.clientY,
                dragging: false,
            };
            // 空白按下：连同**指针所在轨道**一起交给面板——「清空选中 + 按设置
            // 切换当前轨道」是旧实现 pointerdown 捕获分支的语义，不能在面板侧
            // 从 sec 反推（轨道要靠 clientY 换算）。
            //
            // 阶段是 `"press"`：播放中面板据此**不写播放头**（闪回防护），
            // 只执行选中语义；非播放态仍按下即跳转（既有行为）。
            interactions?.onSeek?.(hit.sec, "press", hit.trackId);
        }
        try {
            container.setPointerCapture(event.pointerId);
        } catch {
            // 捕获失败不影响手势（window 上的 move 监听仍会收到事件）。
        }
    }

    /**
     * Finish a pending press that never became a drag (a click).
     *
     * Runs only when not cancelled. A consumed header control (mute / chain / formant)
     * fires on release over the same control and ends the gesture itself.
     *
     * @param event Release event (synthetic zero coordinates on blur).
     * @param cancelled true = roll back; a cancelled click does nothing.
     * @param pointerId Pointer to release capture for (null on blur).
     * @param synthetic true = no real pointer event; skip coordinate-based seeks.
     * @returns true when the gesture was fully ended here (caller must stop).
     */
    function finalizePendingSelectGesture(
        event: GestureEndEvent,
        cancelled: boolean,
        pointerId: number | null,
        synthetic: boolean,
    ): boolean {
        if (state.gesture.kind !== "pending-select" || cancelled) return false;
        if (state.gesture.headerControl !== null) {
            // 消费型 header 控件：松开时指针仍在**同一控件**上才触发动作——
            // 旧实现是 `<button onClick>`，按下后移出按钮即取消（不选中、不
            // seek、不拖拽）。这里重算一次命中分区并比对控件身份。
            const pressedClipId = state.gesture.clipId;
            const pressedControl = state.gesture.headerControl;
            const release = h.hitAt(event.clientX, event.clientY);
            if (
                release.kind === "clip" &&
                release.clip.id === pressedClipId &&
                h.resolveHeaderControl(release) === pressedControl
            ) {
                const anchor = screenAnchor(event.clientX, event.clientY);
                if (pressedControl === "mute") {
                    const muted = data().clips.find((item) => item.id === pressedClipId)?.muted;
                    interactions?.onToggleClipMute?.(pressedClipId, muted !== true);
                } else if (pressedControl === "formant") {
                    interactions?.onOpenClipFormant?.(pressedClipId, anchor.x, anchor.y);
                } else if (pressedControl === "identity") {
                    // chip 左键 = 打开 MIDI 编辑器（报告 4）。
                    interactions?.onMidiChipActivate?.(pressedClipId);
                } else {
                    const groupId = data().clips.find((item) => item.id === pressedClipId)?.groupId;
                    if (groupId != null && groupId !== "") {
                        interactions?.onToggleGroupDisabled?.(groupId);
                    }
                }
            }
            state.gesture = { kind: "none" };
            try {
                if (pointerId !== null) container.releasePointerCapture(pointerId);
            } catch {
                // 已释放 / 未捕获：忽略。
            }
            return true;
        }
        if (state.gesture.region === "snap-offset-handle") {
            // 手柄上的单击**不改选中**：旧实现的握把在 pointerdown 里
            // `stopPropagation`，点击不会落到 clip 上——只有拖动才有意义。
        } else if (state.gesture.cycleHeld === true) {
            // 循环修饰键 + 未超过拖拽阈值（= 单击）→ 切换淡变形状。
            // 不派发选中：循环点击是编辑操作，不是选择操作（旧实现同样不选中）。
            if (state.gesture.region === "crossfade-grip") {
                if (state.gesture.partnerClipId !== undefined) {
                    interactions?.onCrossfadeCycle?.([
                        { clipId: state.gesture.partnerClipId, isOut: true },
                        { clipId: state.gesture.clipId, isOut: false },
                    ]);
                }
            } else {
                interactions?.onFadeShapeCycle?.(
                    state.gesture.clipId,
                    state.gesture.region === "fade-out-corner" ? "out" : "in",
                );
            }
        } else {
            // 修饰键取自**按下时**的快照（`selectionMods`）。
            //
            // 与旧实现同源：`useClipDrag` 也在 `startClipDrag` 里解析并存进
            // `drag.multiSelectToggleActive`，收尾时读该字段。按下时解析是必须
            // 的——选择修饰键支持用户改绑（`modifier.clipMultiSelectToggle` /
            // `clipRangeSelect`），且要与「物理 Alt 旁路 / 两键互斥」规则一致；
            // 现读 `event.ctrlKey || event.metaKey` 既绕过绑定，也绕过互斥。
            interactions?.onSelectClip?.(
                state.gesture.overlapClickClipId ?? state.gesture.clipId,
                state.gesture.selectionMods.multiSelectToggleActive,
                state.gesture.selectionMods.rangeSelectActive,
                state.gesture.startClientX,
            );
            // 单击 = 同时把播放头带到该控件对应的位置（旧实现每个交互层都这么做）。
            // 循环点击（`cycleHeld`）与 SnapOffset 手柄不进这个分支——它们的单击
            // 不是"移动播放头"的语义。
            // 失焦 / 页面隐藏收尾（`synthetic`）没有真实坐标：跳过 seek，否则
            // `secAt(0)` 会把播放头拖到视口起点；选中 / Take 语义照常。
            const seekSec = synthetic ? null : resolveClickSeekSec(state.gesture, event);
            if (seekSec !== null) {
                interactions?.onSeekTo?.(seekSec);
            }
        }
        // inactive take lane 上的单击：切换该 clip 的活跃 Take（旧实现还会在
        // 暂停 / 停止时把播放光标带到点击位置——由面板按播放状态决定）。
        if (state.gesture.inactiveTakeId !== null) {
            interactions?.onActivateTake?.(
                state.gesture.clipId,
                state.gesture.inactiveTakeId,
                state.gesture.pressSec,
            );
        }
        return false;
    }

    return {
        resolveSelectionMods,
        primeSelectionOnPress,
        resolveClickSeekSec,
        screenAnchor,
        resolveInactiveTakeIdAtPress,
        startPrimaryGesture,
        finalizePendingSelectGesture,
    };
}
