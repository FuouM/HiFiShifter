/**
 * Timeline kernel host · pointer gesture state machine type (`Gesture`), its variants,
 * and the event shape gesture finalizers read. Exactly one gesture is active at a
 * time; it lives in `TimelineHostState.gesture`.
 */
import type { resolveClipSelectionModifiers } from "../../../../../../features/keybindings/clipSelectionModifiers";
import type { ClipHitRegion } from "../../interaction/hitTest";
import type { FadeSide, TrimEdge } from "../../interaction/dragGeometry";
import type { MarqueeMode } from "../../../../../../features/selection/marqueeMode";

/**
 * 手势状态（同一时刻只有一个）。
 *
 * - `pending-select`：按下时命中 clip，等待「抬起（选中）」或「超过位移阈值
 *   （拖拽）」二选一——用阈值区分点击与拖拽是 DAW 的通用手感，避免手抖把
 *   一次点击判成拖拽。
 * - `seek`：按下时命中空白，立即 seek 并在拖拽中持续 seek。
 */
export type Gesture =
    | { kind: "none" }
    | {
          kind: "pending-select";
          startClientX: number;
          startClientY: number;
          clipId: string;
          /** 单击的前景选中目标；拖拽仍使用 clipId 与原命中分区。 */
          overlapClickClipId?: string;
          /** 命中分区：决定超过阈值后升级为拖拽（body/header）还是 trim（边缘）。 */
          region: ClipHitRegion;
          /** 按下时的内容坐标（用于换算拖拽位移）。 */
          startPointerSec: number;
          /**
           * 按下时的水平缩放。
           *
           * 【为什么必须快照】抓取偏移（"按下时指针 − 对象锚点"）要按**屏幕像素**
           * 恒定，而它只有在**按下时**的缩放下才是一个有意义的像素量；之后每次
           * 折算都用当前缩放（见 `anchoredDeltaSec`）。缺了它就只能退回"抓取偏移
           * 按时间恒定"，缩放中拖拽会让对象与光标越离越远。
           */
          startPxPerSec: number;
          startContentY: number;
          /** 按下时 clip 的几何（换算 delta 与跨轨的基准）。 */
          originStartSec: number;
          originTrackId: string;
          lengthSec: number;
          /** 按下时的淡变长度（按 region 取对应侧；非淡变角为 0）。 */
          originFadeSec: number;
          /** 按下时的吸附偏移（秒；非 snap 手柄为 0）。 */
          originSnapOffsetSec: number;
          /**
           * 交叉点抓手的前一个 clip id。
           *
           * 仅 `region === "crossfade-grip"` 时有值：命中结果只给出后一个
           * clip（重叠区里二分的自然结果），而抓手需要同时操作两侧。
           */
          partnerClipId?: string;
          /**
           * 按下时循环修饰键是否按住（仅淡变控件与交叉点抓手会置位）。
           *
           * 收尾时若仍未升级（= 未超过拖拽阈值）→ 视为「循环点击」而不是选中，
           * 与旧实现的「延后判定用户意图」一致：拖动 = 改长度，未拖动 = 循环。
           */
          cycleHeld?: boolean;
          /**
           * 按下时命中的 inactive take lane（多 Take 平铺）。
           *
           * 与旧实现同源：命中只在「无修饰键、无拖动的单击」下生效——拖拽仍走
           * 正常移动流程（`onDragPreview`），编辑修饰键（Alt / Shift / Ctrl）
           * 优先。收尾时若仍未超过阈值 → 切换该 clip 的活跃 Take。
           */
          inactiveTakeId: string | null;
          /** 按下时指针的工程时间（切换 Take 时把播放光标带到这里）。 */
          pressSec: number;
          /**
           * 按下时解析好的选择修饰键。
           *
           * **必须在按下时快照**：收尾（pointerup）时事件已不带修饰键状态。
           * 解析走与旧实现共用的 `resolveClipSelectionModifiers`（含互斥与
           * Alt 旁路规则），不在这里重写一套。
           */
          selectionMods: ReturnType<typeof resolveClipSelectionModifiers>;
          /**
           * 本次命中的分区是否由**重叠区解析**改写而来。
           *
           * 旧实现在重叠区里用的是另一套（更大的）拖拽阈值——见
           * `OVERLAP_DRAG_THRESHOLD_PX` 的说明。分区名本身不足以区分
           * （重叠区里的边缘 / 淡变会映射成与普通情形相同的 region），
           * 因此必须显式带一个来源标记。
           */
          fromOverlapRegion?: boolean;
          /**
           * 按下时命中的 **header 消费型控件**（静音 / 锁链 / 共振峰）。
           *
           * 旧实现这三个是 `<button onClick>` 且 `onPointerDown` 里
           * `stopPropagation`：按下即**吃掉**事件（不选中、不进入拖拽），动作在
           * **松开**时才触发（按下后移出按钮即取消）。内核原先在 pointerdown 直接
           * 派发，于是"按一下静音键再拖走"也会切换静音，且双击静音会落到参数
           * 编辑器选区。这里改成延后到松开、并复用同一套阈值/收尾。
           */
          headerControl: "mute" | "chain" | "formant" | "identity" | null;
      }
    | {
          kind: "clip-fade";
          clipId: string;
          side: FadeSide;
          startPointerSec: number;
          originFadeSec: number;
          lengthSec: number;
          lastDeltaSec: number;
          lastFadeSec: number;
          /**
           * 上一次预览的指针 Y（视口坐标）。
           *
           * 【为什么必须参与去重】按住 `modifier.fadeCurvatureDrag`（默认 Alt）时
           * 曲率由**指针 Y** 决定、X 完全不参与；只按 X 去重会让纵向拖动**只在 X
           * 恰好变化的那几帧**才派发预览，手感就是"一顿一顿"（与
           * `crossfade-grip` 的同款修复一致）。
           */
          lastClientY: number;
      }
    | {
          kind: "crossfade-grip";
          /** 前一个 clip：右缘随拖拽移动。 */
          earlierClipId: string;
          /** 后一个 clip：左缘随拖拽移动。 */
          laterClipId: string;
          startPointerSec: number;
          /** 上一次预览的位移（去重：相同位移不重复派发）。 */
          lastDeltaSec: number;
          /**
           * 上一次预览的指针 Y（视口坐标）。
           *
           * 【为什么必须参与去重】按住 `modifier.fadeCurvatureDrag`（默认 Alt）时
           * 曲率由**指针 Y** 决定、X 完全不参与；只按 X 去重会让纵向拖动**只在 X
           * 恰好变化的那几帧**才派发预览，手感就是"一顿一顿"。
           */
          lastClientY: number;
      }
    | {
          kind: "snap-offset-drag";
          clipId: string;
          startPointerSec: number;
          /**
           * 按下时的指针视口 x（CSS px）。
           *
           * 起手阈值按**水平**位移判定（旧实现 `useSnapOffsetDrag` 判
           * `|ΔclientX| >= 2`）：手柄只沿时间轴移动，纯纵向抖动不应被当成拖拽
           * 而去写后端、留撤销步。
           */
          startClientX: number;
          /** 按下时的吸附偏移（秒）。 */
          originOffsetSec: number;
          /** clip 长度（面板用它钳制；内核只给几何）。 */
          lengthSec: number;
          /**
           * 最近一次派发的**未吸附**偏移（去重）。
           *
           * 初值 `NaN`：收尾时据此判断是否发生过真实位移——零位移单击
           * 不应写后端（与旧实现 `checkpointed` 标志同一语义）。
           */
          lastOffsetSec: number;
      }
    | {
          kind: "box-select";
          startClientX: number;
          startClientY: number;
          startPointerSec: number;
          startContentY: number;
          additive: boolean;
          /** 是否已超过阈值（未超过时不显示框，避免右键单击闪一下）。 */
          active: boolean;
          /** 最近一次命中的 clip 集合（去重：同集合不重复回调）。 */
          lastClipIds: readonly string[];
          /** 临时框选模式：每次手势从 normal 开始，结束即丢弃。 */
          mode: MarqueeMode;
          /**
           * 按下时是否按住了 `modifier.clipRangeToParamSelection`（默认 Alt）。
           *
           * 按住时这条右键手势**不再是 clip 多选框选**：松开（未拖动）= 把该
           * 块范围并入 / 挖掉参数编辑器选区（取代旧的双击手势，见
           * `clipParamSelectionMode` 的说明）；拖动 = 被框选的 clip 全部**并入**
           * 参数选区（`onBoxSelectToParamSelection`）。按下时冻结（快照），
           * 拖拽中途松开修饰键不改变本次手势的语义。
           */
          toParamSelection: boolean;
      }
    | {
          kind: "clip-trim";
          clipId: string;
          edge: TrimEdge;
          startPointerSec: number;
          /** 见 `pending-select.startPxPerSec`。 */
          startPxPerSec: number;
          originStartSec: number;
          originLengthSec: number;
          /** 最近一次派发的实际变化量（去重）。 */
          lastDeltaSec: number;
          /** 最近一次派发的新几何（收尾时直接提交，避免重算）。 */
          lastStartSec: number;
          lastLengthSec: number;
      }
    | {
          kind: "clip-drag";
          clipId: string;
          startPointerSec: number;
          /** 见 `pending-select.startPxPerSec`。 */
          startPxPerSec: number;
          startContentY: number;
          startClientX: number;
          originStartSec: number;
          originTrackId: string;
          lengthSec: number;
          /** 最近一次派发的预览值（去重：同值不重复回调，避免空重建）。 */
          lastDeltaSec: number;
          /**
           * 最近一次派发的**未钳制**位移（见 `onDragPreview.rawDeltaSec`）。
           *
           * 【为什么去重必须同时看它】Slip 消费的是未钳制位移：clip 在
           * `startSec = 0` 时向左拖，`deltaSec` 恒为 0 而 `rawDeltaSec` 持续变化。
           * 只看 `deltaSec` 会把整段手势的预览全部去重掉 —— 现场表现就是
           * "向左 slip 完全拖不动"。
           */
          lastRawDeltaSec: number;
          lastTargetTrackId: string;
      }
    | {
          kind: "gain-drag";
          clipId: string;
          startClientX: number;
          startClientY: number;
          /** 最近一次派发的竖直位移（CSS px，向下为正）。 */
          lastDeltaY: number;
          /**
           * 是否已越过起手阈值。
           *
           * 旧实现的音量旋钮有 3px 起手阈值：阈值内的按下/抬起是**单击**，
           * 不产生任何编辑（只有拖动才改增益）。收尾据此决定是否提交。
           */
          started: boolean;
      }
    | {
          kind: "seek";
          startClientX: number;
          startClientY: number;
          /**
           * 是否已越过拖拽阈值（纯左键点击不是拖拽，不启动边缘自动滚屏）。
           *
           * 按下空白即进入 seek 以保留既有「按下即跳转」语义，但只有指针真实移动
           * 超过阈值、开始拖动播放光标后才允许水平边缘滚屏；否则在边缘单击也会
           * 把视口滚走。
           */
          dragging: boolean;
      };

/** A press on a clip that has not yet become a click or a drag. */
export type PendingSelectGesture = Extract<Gesture, { kind: "pending-select" }>;
/** Fade corner / envelope drag. */
export type ClipFadeGesture = Extract<Gesture, { kind: "clip-fade" }>;
/** Crossfade grip drag (moves two clip edges together). */
export type CrossfadeGripGesture = Extract<Gesture, { kind: "crossfade-grip" }>;
/** Snap offset handle drag. */
export type SnapOffsetGesture = Extract<Gesture, { kind: "snap-offset-drag" }>;
/** Right-button box selection. */
export type BoxSelectGesture = Extract<Gesture, { kind: "box-select" }>;
/** Clip edge trim. */
export type ClipTrimGesture = Extract<Gesture, { kind: "clip-trim" }>;
/** Clip move. */
export type ClipDragGesture = Extract<Gesture, { kind: "clip-drag" }>;
/** Gain knob drag. */
export type GainDragGesture = Extract<Gesture, { kind: "gain-drag" }>;

/**
 * Event shape read when a gesture ends: a real pointer event, or the synthetic
 * all-false / zero-coordinate object used by window blur.
 */
export interface GestureEndEvent {
    readonly clientX: number;
    readonly clientY: number;
    readonly ctrlKey: boolean;
    readonly shiftKey: boolean;
    readonly altKey: boolean;
    readonly metaKey: boolean;
}
