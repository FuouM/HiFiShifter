/**
 * Timeline kernel host · input handlers bound to the container / window / document:
 * pointer down routing, hover cursor and tooltips, context menus, pointer leave,
 * window blur / page hide finalize, keyboard scrolling and window resize.
 */
import { isModifierActive } from "../../../../../features/keybindings/keybindingsSlice";
import { isPrimaryModifierDown } from "../../../../../utils/platform";
import { isStylusLike } from "../../../../../utils/penInput";
// 竖向键盘翻页与参数编辑器内核**共用**同一份解析（见 onKeyDown 说明）。
import { resolveKeyboardScrollTarget } from "../../../renderKernel/keyboardScroll";
import { pointerSecAt } from "../../runtime/dragAnchor.js";
import type { ClipHeaderControl } from "../interaction/clipHeaderControls";
import { beginBoxSelectGesture } from "./gestures/boxSelect";
import { dragModifiersOf } from "./gestures/dragModifiers";
import type { KernelHit } from "./hitIndex";
import type { TimelineHostContext } from "./hostContext";
import { KEYBOARD_STEP_PX } from "./hostShared";

/**
 * "签名已过期"哨兵：与任何真实键、以及空串都不相等。
 *
 * 【为什么不用空串】空串是"指针不在任何 clip 上"（`lastClipHoverKey`）/
 * "无淡变浮标"（`lastFadeHoverKey`）的**合法**签名。手势结束后若把签名置空，
 * 而指针恰好停在空白处（算出来的键也是空串），去重会认为"没变化"而不再回调
 * —— 浮标清不掉。用一个不可能碰撞的哨兵，两种情形都能重发。
 */
const HOVER_KEY_STALE = "\u0000stale";

/** Input handler operations. */
export interface InputOps {
    isEditableTarget(target: EventTarget | null): boolean;
    onPointerDown(event: PointerEvent): void;
    updateHoverCursor(event: PointerEvent): void;
    publishFadeHover(
        hit: KernelHit,
        clientX: number,
        clientY: number,
        headerControl: ClipHeaderControl,
    ): void;
    onAuxClick(event: MouseEvent): void;
    onContextMenu(event: MouseEvent): void;
    dispatchContextMenuAt(clientX: number, clientY: number): void;
    onPointerLeave(): void;
    onWindowBlur(): void;
    onVisibilityChange(): void;
    onKeyDown(event: KeyboardEvent): void;
    onWindowResize(): void;
}

/**
 * Create the input handlers bound to one host instance.
 *
 * @param h Host context.
 * @returns The bound handlers (stable references for add/removeEventListener).
 */
export function createInputOps(h: TimelineHostContext): InputOps {
    const { container, data, interactions, loop, scroll, state } = h;

    /** 判断事件目标是否为可编辑元素（输入框内的中键不应触发平移）。 */
    function isEditableTarget(target: EventTarget | null): boolean {
        const element = target as HTMLElement | null;
        if (element == null) return false;
        const tag = element.tagName;
        return (
            tag === "INPUT" ||
            tag === "TEXTAREA" ||
            tag === "SELECT" ||
            element.isContentEditable === true
        );
    }

    /**
     * 语义层 / 普通控件上的按下不启动时间轴手势。
     *
     * UIA 的 Invoke 会给按钮派发一套完整的 pointerdown → click 序列；它冒泡到
     * 轨道区容器后，旧代码只放行输入框，于是按钮的 pointerdown 被当成空白区
     * 点击（改播放头、清选区），真正的 onClick 反而在错误的播放头位置执行。
     * 这里按「是否属于语义层或交互控件」整体放行，按钮自己的动作照常发生。
     */
    function isControlTarget(target: EventTarget | null): boolean {
        const element = target instanceof Element ? target : null;
        if (element === null) return false;
        return (
            element.closest("[data-hs-a11y]") !== null ||
            element.closest(
                "button, a[href], [role='button'], [role='treeitem'], [role='option'], [role='listbox']",
            ) !== null
        );
    }

    /**
     * 指针按下总入口：按按钮分派到中键平移 / 左键手势。
     *
     * 特殊说明：可编辑元素（输入框等）内的按下必须放行——重命名输入框的文本
     * 光标与选区操作不能被时间轴手势吞掉。
     */
    function onPointerDown(event: PointerEvent): void {
        // 新的指针交互开始：上一次右键交互遗留的「吞掉下一次 contextmenu」标记
        // 必须失效，否则会误吞这一次交互真正需要的菜单。
        state.suppressNextContextMenu = false;
        if (isEditableTarget(event.target) || isControlTarget(event.target)) return;
        // 数位笔 / 触摸：不启动空白区 seek、框选与 clip 拖拽手势。
        // pen 在感应高度即产生 pointermove，起笔压力与笔尖接触难以和"刻意
        // 按下"区分，误拖播放头 / 误移 clip 的代价远高于收益；时间轴编辑
        // 保留给鼠标（与中键平移仅鼠标的既有门控一致）。
        if (isStylusLike(event)) return;
        if (event.button === 1) {
            if (event.pointerType !== "mouse") return;
            h.startMiddlePan(event);
            return;
        }
        if (event.button === 2) {
            // 右键按下进入「待框选」：未超过阈值时让 contextmenu 正常弹菜单，
            // 超过阈值才真正开始框选（与旧实现一致）。
            const rect = container.getBoundingClientRect();
            const view = scroll.get();
            // 按住 `modifier.clipRangeToParamSelection`（默认 Alt）= 本次右键
            // 手势**额外**把被框选的 clip 范围并入参数编辑器选区（见手势类型里
            // `toParamSelection` 的说明）。按下时冻结。框选在多选框反馈与 clip
            // 多选上仍与普通框选完全一致，两条效果互相独立、同时成立。
            const paramRangeKb = data().keybindings.clipRangeToParamSelection;
            const toParamSelection = paramRangeKb != null && isModifierActive(paramRangeKb, event);
            state.gesture = beginBoxSelectGesture({
                startClientX: event.clientX,
                startClientY: event.clientY,
                startPointerSec: pointerSecAt({
                    scrollLeftPx: view.scrollLeft,
                    pxPerSec: view.pxPerSec,
                    clientX: event.clientX,
                    rectLeft: rect.left,
                }),
                startContentY: view.scrollTop + (event.clientY - rect.top),
                // 叠加选择用**平台主修饰键**（macOS ⌘ / 其他平台 Ctrl），与旧实现
                // `useTimelineSelectionRect` 的 `isPrimaryModifierDown` 同源——
                // 接受「任一」会在非 mac 平台把 Win 键也当作叠加选择。
                additive: isPrimaryModifierDown(event),
                toParamSelection,
            });
            return;
        }
        if (event.button !== 0) return;
        h.startPrimaryGesture(event);
    }

    /**
     * 悬停光标与淡变浮标：按命中分区设置（光标取值与旧实现一致）。
     *
     * 特殊说明：只在**无手势**时更新——手势期间的光标由 `onGesturePointerMove`
     * 按手势类型设置，否则普通移动会把手势光标覆盖掉（表现为"拖拽时又变回箭头"）。
     * 浮标同理：拖拽中由 AppTooltip 的 pin 语义接管，这里只在空闲悬停时发布。
     *
     * @param event 指针事件。
     * @returns 无返回值。
     */
    function updateHoverCursor(event: PointerEvent): void {
        if (state.gesture.kind !== "none" || state.middlePanDispose !== null) {
            // 手势期间的移动不进悬停链；顺手清空指针签名，让手势结束后的第一次
            // 移动必然重算（手势已改变场景，旧签名对应的悬停结果是过期的）。
            // 内容签名同理失效：手势期间发布的浮标是**拖动变体**（增益 / 吸附偏移 /
            // 淡变带 `[增量]`），手势结束后必须重发一次悬停变体，否则增量会一直留在
            // 气泡上。**两条通道都要失效**：淡变分支只在键变化时才发布，若不失效它
            // 会先被"清淡变以外浮标"清空、又因键相同而不再重发 —— 表现为"松手后淡变
            // ToolTip 直接消失"。用哨兵而不是空串 —— 理由见 `HOVER_KEY_STALE`。
            state.lastHoverPointerKey = "";
            state.lastClipHoverKey = HOVER_KEY_STALE;
            state.lastFadeHoverKey = HOVER_KEY_STALE;
            return;
        }
        const pointerKey = `${event.clientX},${event.clientY},${event.buttons},${event.altKey},${event.ctrlKey},${event.metaKey},${event.shiftKey}`;
        if (pointerKey === state.lastHoverPointerKey) return;
        state.lastHoverPointerKey = pointerKey;
        // 【滚动条区域不是内容】轨道 / thumb 是容器子元素，指针事件会冒泡到这里；
        // 按坐标命中测试会把滚动条底下的 clip / 淡变控件当成命中对象 —— 光标变
        // 手势、浮标跟着弹出，而这块区域此刻只该与滚动条交互。指针落在滚动条
        // 元素上时按"空白"处理：清悬停环与浮标、光标 default（thumb 的抓取光标
        // 由其自身 CSS 提供）。`data-hs-scrollbar` 见 TimelineKernelView 的 JSX。
        const eventTarget = event.target;
        if (eventTarget instanceof Element && eventTarget.closest("[data-hs-scrollbar]")) {
            publishFadeHover(
                { kind: "empty", sec: 0, trackId: null, trackIndex: -1 },
                event.clientX,
                event.clientY,
                null,
            );
            if (container.style.cursor !== "default") container.style.cursor = "default";
            return;
        }
        const hit = h.hitAt(event.clientX, event.clientY);
        // header 控件只解析一次：`resolveHeaderControl` 内部要构建 clip 头部样式
        //（含 `measureText`），光标判定与浮标发布共用同一结果，不重复算。
        const headerControl = hit.kind === "clip" ? h.resolveHeaderControl(hit) : null;
        // 默认分区（body / header）**不设抓取光标**。
        //
        // 旧实现的 clip 本体（`ClipItem` 根元素）与 header（名称 / 徽标）都没有
        // cursor 类，只有边缘与淡变手柄设了 resize —— 继承下来就是 default。
        // 给整块 clip 挂 `grab` 会让「可拖拽」这一个提示盖过其它更具体的语义
        // （header 上的静音 / 共振峰按钮、名称、增益速率标签各有自己的交互），
        // 既与旧实现不一致，也让用户看不出哪些位置是可点的控件。
        let cursor = "default";
        if (hit.kind === "clip") {
            const kb = data().keybindings;
            switch (hit.region) {
                case "left-edge":
                case "right-edge":
                    // 按住拉伸修饰键 = 这条边拖出去是**拉伸**（改速率），光标因此
                    // 换成 `col-resize`；否则是裁短 / 延长（`ew-resize`）。与旧实现
                    // `ClipEdgeHandles` 同一取值。
                    cursor =
                        kb.clipStretch !== null && isModifierActive(kb.clipStretch, event)
                            ? "col-resize"
                            : "ew-resize";
                    break;
                case "fade-in-corner":
                    cursor =
                        kb.fadeCurvatureDrag !== null &&
                        isModifierActive(kb.fadeCurvatureDrag, event)
                            ? "move"
                            : "nwse-resize";
                    break;
                case "fade-out-corner":
                    cursor =
                        kb.fadeCurvatureDrag !== null &&
                        isModifierActive(kb.fadeCurvatureDrag, event)
                            ? "move"
                            : "nesw-resize";
                    break;
                case "snap-offset-handle":
                    // 与旧实现的握把一致（`ClipItem` 的 SnapOffset 命中区）。
                    cursor = "ew-resize";
                    break;
                default:
                    // header 控件：旋钮可竖直拖动、徽标可双击改数值——两者都有
                    // 自己的光标（旧实现 `ClipHeader` 同源）。其余仍是 default。
                    if (headerControl === "gain-knob") {
                        cursor = "ns-resize";
                    } else if (headerControl === "gain-label" || headerControl === "rate-label") {
                        cursor = "text";
                    }
                    break;
            }
        }
        if (container.style.cursor !== cursor) container.style.cursor = cursor;
        publishFadeHover(hit, event.clientX, event.clientY, headerControl);
    }

    /**
     * 淡变浮标的悬停发布（内容由面板拼装）。
     *
     * 流程：命中分区为淡变控件 → 回调面板发布内容到内核容器（AppTooltip 载体）；
     * 否则回调 `null` 让面板清空内容（浮标随之消失）。
     *
     * 特殊说明：**只在命中身份变化时回调**（`lastFadeHoverKey` 去重）。指针沿包络线
     * 移动会命中相邻的不同采样块，身份不变却逐帧回调会让面板每帧重建浮标内容、
     * 位置抖动；AppTooltip 自己按指针位置跟随（既有 hover 语义）。
     *
     * @param hit 命中结果。
     * @param clientX 指针视口坐标 x。@param clientY 指针视口坐标 y。
     * @param headerControl 调用方已解析的 header 控件（`updateHoverCursor` 里
     *   光标判定已经算过一次，避免 `resolveHeaderControl` 的样式构建重复执行；
     *   命中不是 clip 时传 null）。
     * @returns 无返回值。
     */
    function publishFadeHover(
        hit: KernelHit,
        clientX: number,
        clientY: number,
        headerControl: ClipHeaderControl,
    ): void {
        const isFadeTarget =
            hit.kind === "clip" &&
            (hit.region === "fade-in-corner" ||
                hit.region === "fade-out-corner" ||
                hit.region === "crossfade-grip");

        // ── 非淡变：按需发布 clip 浮标内容 ──
        // 分区 + header 控件 + clip 三者共同决定文案，任一变化才重发（理由见
        // `onClipHover` 的说明：逐帧重发会让浮标重建、位置抖动）。
        const hoverControl = hit.kind === "clip" ? headerControl : null;
        const clipKey =
            hit.kind !== "clip" ? "" : `${hit.clip.id}:${hit.region}:${hoverControl ?? ""}`;
        if (!isFadeTarget) {
            if (state.lastFadeHoverKey !== "") {
                state.lastFadeHoverKey = "";
                interactions?.onFadeHover?.(null, clientX, clientY);
            }
            if (clipKey !== state.lastClipHoverKey) {
                state.lastClipHoverKey = clipKey;
                // 悬停提示环：身份变化才重绘（细节层要重画那一圈描边）。
                const nextHovered = hit.kind === "clip" ? hit.clip.id : null;
                if (nextHovered !== state.hoveredClipId) {
                    state.hoveredClipId = nextHovered;
                    state.sceneDirty = true;
                    loop.invalidate();
                }
                interactions?.onClipHover?.(
                    hit.kind === "clip"
                        ? {
                              clipId: hit.clip.id,
                              region: hit.region,
                              headerControl: hoverControl,
                          }
                        : null,
                );
            }
            return;
        }

        // 淡变控件：清淡变以外的浮标，再发布淡变富内容。
        if (state.lastClipHoverKey !== "") {
            state.lastClipHoverKey = "";
            interactions?.onClipHover?.(null);
        }
        if (interactions?.onFadeHover === undefined) return;
        const isGrip = hit.kind === "clip" && hit.region === "crossfade-grip";
        const key =
            hit.kind !== "clip"
                ? ""
                : isGrip
                  ? `${hit.partnerClipId ?? ""}:${hit.clip.id}:grip`
                  : `${hit.clip.id}:${hit.region}`;
        if (key === state.lastFadeHoverKey) return;
        state.lastFadeHoverKey = key;
        if (hit.kind !== "clip") return;
        interactions.onFadeHover(
            {
                clipId: hit.clip.id,
                side: hit.region === "fade-out-corner" ? "out" : "in",
                isLine: hit.fadeIsLine !== false,
                partnerClipId: isGrip ? hit.partnerClipId : undefined,
            },
            clientX,
            clientY,
        );
    }

    /** 中键的 auxclick（抬起）与浏览器"自动滚动"：内核自绘滚动，必须全部吞掉。 */
    function onAuxClick(event: MouseEvent): void {
        if (event.button === 1) event.preventDefault();
    }

    /**
     * 框选拖拽结束后抑制一次右键菜单。
     *
     * 右键按下即进入「待框选」，若不做抑制，框选松手时浏览器补发的 contextmenu
     * 会弹出右键菜单（与刚完成的框选操作冲突）。
     */
    function onContextMenu(event: MouseEvent): void {
        // 右键交互（待框选）尚未结束：菜单要等**松手**才决定是否弹出。
        //
        // 【为什么不能在这里直接弹】macOS / 部分 Chromium 平台在右键**按下**时就
        // 触发 contextmenu，而框选是否成立要等指针移动超过阈值才知道。按下即弹的
        // 后果是：框选确实完成了，但菜单也已经挂在画面上（且它的 backdrop 会吞掉
        // 下一次左键——表现为"框选之后拖不动 clip"）。旧实现同样把右键单击的菜单
        // 延迟到松手重放（见 `useTimelineSelectionRect`）。
        if (state.gesture.kind === "box-select") {
            event.preventDefault();
            event.stopPropagation();
            state.pendingContextMenu = { clientX: event.clientX, clientY: event.clientY };
            return;
        }
        if (state.suppressNextContextMenu) {
            event.preventDefault();
            event.stopPropagation();
            state.suppressNextContextMenu = false;
            return;
        }
        event.preventDefault();
        dispatchContextMenuAt(event.clientX, event.clientY);
    }

    /**
     * 在指定屏幕位置派发通用右键菜单（命中解析 + 速率标签优先）。
     *
     * 流程：命中测试 → 速率角标优先（旧实现同样在速率角标上拦截右键）→
     * 收集指针处的 clip 列表 → 交给面板的 `onContextMenu`。
     *
     * 特殊说明：被「待框选」手势抑制的 contextmenu 会在松手且**未发生框选**时
     * 由本函数补发（位置取按下时的指针位置），语义与右键单击一致。
     *
     * @param clientX 指针视口坐标 X。@param clientY 指针视口坐标 Y。
     */
    function dispatchContextMenuAt(clientX: number, clientY: number): void {
        const hit = h.hitAt(clientX, clientY);
        // 右键点 clip = **先选中它**（旧实现 `ClipItem.onContextMenu` 同源）：
        // 多选集合里已有多个 clip 时保留整套选择，否则把右键的那个设为选中。
        // 不这么做的话菜单里"删除 / 编组 / 复制"的作用对象会与用户的右键目标不一致
        // ——右键的直觉就是"我要操作这个东西"。
        if (hit.kind === "clip" && data().selectedClipIds.length <= 1) {
            interactions?.onSelectClip?.(hit.clip.id, false, false, clientX);
        }
        // 淡变包络 / 交叉点抓手右键 → **淡变专属菜单**（曲率、形状、长度、重置…），
        // 优先于 clip 通用菜单。旧实现由 `FadeHitLayer` / `OverlapEditLayer`
        // 这两层 DOM 命中块拦截，内核模式下它们不挂载——必须在这里补。
        if (
            hit.kind === "clip" &&
            interactions?.onFadeContextMenu !== undefined &&
            (hit.region === "fade-in-corner" ||
                hit.region === "fade-out-corner" ||
                hit.region === "crossfade-grip")
        ) {
            const isGrip = hit.region === "crossfade-grip";
            // 抓手 = 双侧：primary 是**前一个** clip 的淡出、secondary 是后一个的淡入
            //（与旧实现 `crossfadeSides.out / .in` 的列序一致）。
            const primary = isGrip
                ? hit.partnerClipId === undefined
                    ? null
                    : h.fadeSideAt(hit.partnerClipId, true)
                : h.fadeSideAt(hit.clip.id, hit.region === "fade-out-corner");
            const secondary = isGrip ? h.fadeSideAt(hit.clip.id, false) : null;
            if (primary !== null) {
                interactions.onFadeContextMenu({ clientX, clientY, primary, secondary });
                return;
            }
        }
        // 速率标签右键 → 速率高级编辑（BPM 换算对话框），优先于通用右键菜单
        // （旧实现同样在速率角标上拦截右键）。其余位置仍走通用菜单。
        if (
            hit.kind === "clip" &&
            interactions?.onRateBadgeMenu !== undefined &&
            h.resolveHeaderControl(hit) === "rate-label"
        ) {
            interactions.onRateBadgeMenu(hit.clip.id, clientX, clientY);
            return;
        }
        if (interactions?.onContextMenu === undefined) return;
        const trackId = hit.kind === "clip" ? hit.clip.trackId : hit.trackId;
        interactions.onContextMenu({
            clientX,
            clientY,
            clipIds: trackId === null ? [] : h.clipsAtPointer(trackId, hit.sec),
            trackId,
            sec: hit.sec,
        });
    }

    /** 指针离开轨道区：清掉自定义光标与所有悬停态。 */
    function onPointerLeave(): void {
        if (state.gesture.kind === "none") container.style.cursor = "";
        // 指针离开轨道区：淡变浮标必须收起，否则它会因为没有后续 move 事件而
        // 永久停在画面上。
        if (state.lastFadeHoverKey !== "") {
            state.lastFadeHoverKey = "";
            interactions?.onFadeHover?.(null, 0, 0);
        }
        // **clip 悬停通道同理**：离开容器后不再有 pointermove，而悬停提示环与浮标
        // 内容都只在"命中身份变化"时才更新 —— 不在这里收尾，环会一直亮在画面上
        //（用户报告的那类"高亮没清掉"）。清掉去重键还能让**再次进入**同一个 clip
        // 时重新发布一次，读数不会停在离开前的旧值上（淡变通道已是这个口径）。
        if (state.lastClipHoverKey !== "") {
            state.lastClipHoverKey = "";
            interactions?.onClipHover?.(null);
        }
        if (state.hoveredClipId !== null) {
            state.hoveredClipId = null;
            state.sceneDirty = true;
            loop.invalidate();
        }
    }

    /**
     * 窗口失焦 / 页面隐藏 → **提交式收尾**进行中的手势（旧 `registerDragAbort`
     * 的等价物）。
     *
     * 【语义必须与旧实现一致：失焦 = 提交，不是取消】旧实现的每个 DOM 手势把
     * "事件无关的 end()"（与 pointerup 完全相同的收尾路径）注册进
     * `gestureFocusGuard`，失焦时统一调用——用户 Alt+Tab 切走并在窗口外松手时，
     * 已拖出的位移**被保留**（提交当前值、关闭 undo group、归还交互锁）。
     * 内核曾把失焦接到取消路径上：同样的操作会**回滚**用户已完成的拖动——
     * 与旧实现相反，属于回归。
     *
     * 【为什么必须收尾而不能什么都不做】在别的窗口松手不会把 pointerup 送回本
     * 窗口，手势会永久停在拖拽态：乐观值悬置、交互锁与后端 undo group 泄漏、
     * 后续所有远程快照被交互锁挡掉（旧 `gestureFocusGuard` 文件头记录的同一问题）。
     *
     * 失焦没有 PointerEvent 可读：提交路径只在 copy/slip 等按下时定死语义、
     * 收尾不读修饰键，传全 false 即可；clientX/Y 只被 seek 分支使用，但失焦时
     * 挂起的手势**可能**正是 seek / pending-select（按下空白或 clip 后 Alt+Tab、
     * 最小化）—— 合成坐标 0 不能当作用户意图，因此传 `synthetic = true` 让
     * `finalizeActiveGesture` 跳过 seek 提交（见该参数说明）。
     */
    function onWindowBlur(): void {
        // 自绘滚动条的 thumb 拖拽同样收不到失焦后的 pointerup：不在这里清掉,
        // 重新聚焦后无按键的悬停移动会继续滚动画布。
        h.endThumbDrag();
        // 中键平移也必须收尾：window 失焦后 pointerup 不会派发到本窗口，
        // 悬挂的中键平移会在重新聚焦后继续吃 move（没有按键
        // 却在滚动），grabbing 光标 / 禁选中也会一直挂着 —— 与其他手势统一
        // 走失焦收尾（dispose 自身幂等，无平移时是空操作）。
        state.middlePanDispose?.();
        state.middlePanDispose = null;
        h.finalizeActiveGesture(
            {
                clientX: 0,
                clientY: 0,
                ctrlKey: false,
                shiftKey: false,
                altKey: false,
                metaKey: false,
            },
            false,
            null,
            true,
        );
    }

    /** 页面切到后台（切换标签 / 最小化）按失焦处理。 */
    function onVisibilityChange(): void {
        if (document.visibilityState === "hidden") onWindowBlur();
    }

    // ── 输入：键盘滚动 ───────────────────────────────────────────────
    /**
     * 键盘滚动。
     *
     * 流程：竖向四键（PageUp / PageDown / Home / End）经共享解析器
     * `resolveKeyboardScrollTarget` 求目标 → `scroll.setScrollTop`（内核钳制）；
     * 横向两键（方向键）按固定步长走 `setScrollLeft`。
     *
     * 【为什么竖向四键走"纵向"而不是横向——与既有实现对齐】
     * 内核模式下原生 scroller 是**被动镜像**，其原生滚动被回声判据忽略；而旧实现
     * 下这四个键的纵向位移**正是浏览器原生滚动**提供的（实测 legacy：PageDown
     * top 0 → 132、End top → 361，left 恒为 0）。内核早先的处理器把同样四个键
     * 用于**横向**翻页（实测 left 0 → 1497.6、top 恒为 0），等于在用户无感的情况下
     * 把纵向翻页**替换**掉了——这不是"新功能"，是输入回归。改为纵向后与旧实现一致。
     *
     * 【为什么复用 `renderKernel/keyboardScroll` 而不是再写一份】
     * 参数编辑器内核已有同一语义的实现（同一批按键、同样"不钳制、交给内核"的约定），
     * 且它按"视口高 − 20"计算整页位移。两份实现会各自漂移；共享一份后两个面板的
     * 翻页行为天然一致。该解析器对不处理的键返回 null。
     *
     * 特殊说明 1：解析器**不钳制**，目标可能越界（PageUp 在顶部会得到负值）——这是
     * 刻意的，内核（`ScrollKernel`）是唯一钳制点，此处再夹一次会产生第二份上限来源。
     *
     * 特殊说明 2：只有解析器认得的键才 `preventDefault`，其余按键继续走既有的
     * 编辑 / 快捷键路径（与"不处理则放行"的约定一致）。
     *
     * 特殊说明 3：方向键的横向步进保留（不与竖向四键冲突）；但需注意方向键在
     * 当前应用里会被上层焦点路由消费，本函数通常收不到——保留分支是为了在焦点
     * 直达容器时仍有横向键盘滚动可用。
     *
     * @param event 容器的 keydown 事件。
     */
    function onKeyDown(event: KeyboardEvent): void {
        const view = scroll.get();
        // 竖向四键：与旧实现的浏览器原生纵向翻页语义对齐（见上方说明）。
        const verticalTarget = resolveKeyboardScrollTarget({
            key: event.key,
            scrollTopPx: view.scrollTop,
            viewportHeightPx: state.viewportHeightPx,
            maxScrollTopPx: scroll.maxScrollTop(),
        });
        if (verticalTarget !== null) {
            event.preventDefault();
            scroll.setScrollTop(verticalTarget);
            return;
        }
        switch (event.key) {
            case "ArrowLeft":
                event.preventDefault();
                scroll.setScrollLeft(view.scrollLeft - KEYBOARD_STEP_PX);
                break;
            case "ArrowRight":
                event.preventDefault();
                scroll.setScrollLeft(view.scrollLeft + KEYBOARD_STEP_PX);
                break;
            case "Escape": {
                // 拖拽 / trim 中按 Esc = 取消：回调 cancelled 让调用方回滚乐观值。
                // 取消路径与「窗口失焦 / 页面隐藏」共用（见 `cancelActiveGesture`）。
                if (h.cancelActiveGesture(dragModifiersOf(event))) {
                    event.preventDefault();
                }
                break;
            }
            default:
                break;
        }
    }

    function onWindowResize(): void {
        state.sceneDirty = true;
        loop.invalidate();
    }

    return {
        isEditableTarget,
        onPointerDown,
        updateHoverCursor,
        publishFadeHover,
        onAuxClick,
        onContextMenu,
        dispatchContextMenuAt,
        onPointerLeave,
        onWindowBlur,
        onVisibilityChange,
        onKeyDown,
        onWindowResize,
    };
}
