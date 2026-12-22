/**
 * Timeline kernel host · interaction callback contract (`TimelineKernelInteractions`):
 * everything the host reports back to the React panel.
 */
import type { ClipHeaderControl } from "../interaction/clipHeaderControls";
import type { ClipHitRegion } from "../interaction/hitTest";
import type { FadeContextSide } from "../../FadeContextMenu";
import type { FadeSide, TrimEdge } from "../interaction/dragGeometry";
import type { KernelDragModifiers } from "./hostTypes";
import type { SeekGesturePhase } from "../interaction/seekGesture";

/** 内核交互回调集合。 */
export interface TimelineKernelInteractions {
    /** 插件由宿主拥有几何，内核仍显示原clip并允许选择和参数手势。 */
    readonly geometryReadOnly?: boolean;
    /**
     * 形状/曲率不可写（宿主轴版本读不出来，或片段几何只读）。
     *
     * 【为什么与曲率分成两个】形状与曲率同门槛（都要宿主版本分得清轴语义），
     * 但语义上仍分开表达：长度永远可写（`D_FADE*LEN` 与轴版本无关），形状/曲率
     * 不可写时长度拖拽照常。
     */
    readonly fadeShapeReadOnly?: boolean;
    /**
     * 曲率不可写。双击重置曲率、Alt 拖拽曲率都以它为准。
     *
     * 【为什么不复用 `fadeShapeReadOnly`】两者当前同门槛，但分开命名让"哪件事被关掉"
     * 在调用点一目了然，也避免将来放开其中一个时漏改。
     */
    readonly fadeCurvatureReadOnly?: boolean;
    /**
     * 请求跳转播放头（点击或拖拽空白 / 标尺）。
     *
     * @param sec 目标时间（秒，已钳制到 >= 0）。
     * @param phase 手势阶段：`"press"` 按下 / `"move"` 拖拽中间帧 /
     *   `"release"` 松手收尾。**必须显式区分按下与松手**：播放状态下空白
     *   按下与拖拽都不得写播放头（否则与 30Hz 播放轮询争夺 `playheadSec`，
     *   表现为光标闪回），只有松手才提交落点并延续播放。调用方按阶段裁决
     *   （`planSeekGesture`，见 `interaction/seekGesture`）。
     * @param trackId 点击空白时指针所在轨道（拖拽预览帧与标尺来源不带）。
     *   供面板实现「空白点击」的完整语义：清空 clip 选中 + 按
     *   `允许时间轴点击切换轨道` 切换当前轨道（旧实现 `TimelinePanel` 的
     *   pointerdown 捕获分支）。**不参与 seek 本身**。
     */
    readonly onSeek?: (sec: number, phase: SeekGesturePhase, trackId?: string | null) => void;
    /**
     * **纯**播放头落点（只移动播放头）。
     *
     * 与 `onSeek` 的区别是**没有**"清空选中 / 切换当前轨道"的空白点击语义：
     * 旧实现的 clip / 边缘 / 淡变单击 seek（`seekFromClientX`）只移动播放头，
     * 走 `onSeek` 会把刚被点中的 clip 又取消选中。
     *
     * @param sec 目标秒（面板侧仍会做光标吸附）。
     */
    readonly onSeekTo?: (sec: number) => void;
    /**
     * 选中 clip。
     *
     * @param clipId 目标 clip；null 表示清空选择（点击空白走 `onSeek` 的
     *   `trackId` 参数，不经这里）。
     * @param additive true = 按住**多选切换**修饰键（`modifier.clipMultiSelectToggle`，
     *   默认 Ctrl / ⌘），应切换而非替换选择。
     * @param rangeSelect true = 按住**范围选择**修饰键（`modifier.clipRangeSelect`，
     *   默认 Shift），应从锚点 clip 到本 clip 做范围选择。与 `additive` 互斥
     *   （由 `resolveClipSelectionModifiers` 保证）。
     * @param clientX 按下时的指针视口坐标 x（范围选择按点击位置而非整个 clip 取
     *   时间范围，与旧实现 `selectClipRangeByRect` 的 `targetClientX` 同源）。
     */
    readonly onSelectClip?: (
        clipId: string,
        additive: boolean,
        rangeSelect?: boolean,
        clientX?: number,
    ) => void;
    /**
     * clip 左键按下拦截（在**任何**内核手势判定之前回调）。
     *
     * 【用途】把「修饰键 + 竖直拖 = 调音高」这类**由面板自持状态机**的手势整体
     * 交回面板——它复用旧实现的 `useClipPitchDrag`（自带 window 监听、参数帧预览、
     * undo group 与收尾），内核只负责识别「按在了 clip 上」并提供几何。
     *
     * 特殊说明：返回 true 表示已接管，内核**不得**再启动选中 / 拖拽 / 控件分派。
     *
     * @param args 命中 clip、指针几何、修饰键快照与内核容器（供接管方做 pointer
     *   capture 或坐标换算）。
     * @returns true = 面板已接管本次按下。
     */
    /** 双击 clip 主体：面板可接管（例如 MIDI Clip 打开音符编辑器）。 */
    readonly onClipDoubleClick?: (args: { readonly clipId: string }) => boolean;
    /**
     * MIDI 身份 chip 被左键激活：打开 MIDI 编辑器。
     *
     * 【为什么单列一条】chip 是「这条片段是什么」的控件化表达，与"双击主体"
     * 是两条独立入口：前者永远打开编辑器（不读 `doubleClickMidiClipOpensEditor`
     * 设置），后者是可选的手势。
     */
    readonly onMidiChipActivate?: (clipId: string) => void;
    readonly onClipPointerDownIntercept?: (args: {
        readonly clipId: string;
        readonly clientX: number;
        readonly clientY: number;
        readonly pointerId: number;
        readonly modifiers: KernelDragModifiers;
        readonly container: HTMLElement;
    }) => boolean;
    /**
     * 右键手势：把音频块范围写入参数编辑器选区（按住 `modifier.clipRangeToParamSelection`，
     * 默认 Alt，右键单击该块触发）。
     *
     * 左键双击 clip 主体**不再**走这条回调——双击极易与「选中 clip」的多次点击
     * 误触混淆，且会顺带把复制/剪切的焦点切到参数编辑器侧，干扰 clip 的
     * 复制/剪切。因此「在参数编辑器内为 Clip 创建选区」统一收敛为右键手势。
     * 内核只负责识别手势与修饰键，事件派发与焦点切换由面板完成。
     *
     * @param clipId 目标 clip。
     * @param mode 选区写入方式：`"replace"`（替换为本次范围）或 `"toggle"`
     *   （该块范围已被完整覆盖则挖掉，否则并入；按住修饰键右键单击时由
     *   `resolveClipParamSelectionMode` 解析得出）。
     */
    readonly onClipParamSelectionGesture?: (clipId: string, mode?: "replace" | "toggle") => void;
    /**
     * 切换 clip 静音（单击 header 的静音徽标）。
     *
     * @param clipId 目标 clip。
     * @param nextMuted 目标状态（取反后的值，与旧实现一致：旧实现传 `!clip.muted`）。
     */
    readonly onToggleClipMute?: (clipId: string, nextMuted: boolean) => void;
    /**
     * 打开共振峰工具窗口（单击 header 的 F 徽标）。
     *
     * @param clipId 目标 clip。
     * @param screenX 浮窗锚点的视口坐标 x（旧实现取按钮右缘 + 12）。
     * @param screenY 浮窗锚点的视口坐标 y（旧实现取按钮上缘）。
     */
    readonly onOpenClipFormant?: (clipId: string, screenX: number, screenY: number) => void;
    /**
     * 临时禁用 / 启用编组的联动编辑（单击 header 的锁链徽标）。
     *
     * 特殊说明：作用于**整个编组**（不是单个 clip）——面板复用既有的
     * `toggleGroupDisabled`，与旧实现同一份语义。
     *
     * @param groupId 目标编组。
     */
    readonly onToggleGroupDisabled?: (groupId: string) => void;
    /**
     * 开始行内编辑 clip 的增益 / 速率（单击对应标签或增益旋钮）。
     *
     * @param clipId 目标 clip。
     * @param field 编辑字段。
     * @param screenX 输入框锚点的视口坐标。
     * @param screenY 输入框锚点的视口坐标。
     */
    readonly onBadgeEditStart?: (
        clipId: string,
        field: "gain" | "rate",
        screenX: number,
        screenY: number,
    ) => void;
    /**
     * 音量旋钮拖拽预览（按住旋钮上下拖动时每帧回调，已按值去重）。
     *
     * 【为什么只给位移】dB 换算（`CLIP_GAIN_DRAG_DB_PER_PX`）、精细调整修饰键、
     * ±12dB 钳制与批量应用都在面板侧——与 `onDragPreview` 同一架构约定。
     *
     * @param args `deltaYPx` 是相对按下点的竖直位移（向下为正，未乘任何系数）。
     */
    readonly onGainDragPreview?: (args: {
        readonly clipId: string;
        readonly deltaYPx: number;
        readonly modifiers: KernelDragModifiers;
    }) => void;
    /**
     * 音量旋钮拖拽结束。
     *
     * @param args `changed = false` 表示未越起手阈值的单击——调用方**不应**写后端；
     *   `cancelled = true`（Esc / pointercancel）时应回滚到按下时的增益。
     */
    readonly onGainDragCommit?: (args: {
        readonly clipId: string;
        readonly changed: boolean;
        readonly cancelled: boolean;
    }) => void;
    /**
     * 双击音量旋钮 = 恢复 0 dB（手册：「双击恢复为 0 dB」）。
     *
     * @param clipId 目标 clip。
     */
    readonly onGainReset?: (clipId: string) => void;
    /**
     * 打开速率高级编辑（**右键**速率标签）。
     *
     * @param clipId 目标 clip。
     * @param screenX 菜单锚点的视口坐标。
     * @param screenY 菜单锚点的视口坐标。
     */
    readonly onRateBadgeMenu?: (clipId: string, screenX: number, screenY: number) => void;
    /**
     * 请求进入 clip 重命名（**双击名称区**）。
     *
     * 与 `onClipParamSelectionGesture`（右键单击其他区域 → 参数编辑器选区）互斥：
     * 名称区优先。旧实现里名称区的处理器会 `stopPropagation`，两者天然不会同时触发。
     *
     * @param clipId 目标 clip。
     * @param screenX 输入框锚点的视口坐标。
     * @param screenY 输入框锚点的视口坐标。
     */
    readonly onRenameClipStart?: (clipId: string, screenX: number, screenY: number) => void;
    /**
     * 交叉点抓手拖拽预览（拖拽期间每帧，**不经 React 渲染**）。
     *
     * 语义：同时把前一个 clip 的右缘与后一个 clip 的左缘按同一位移移动，重叠长度
     * 不变（旧实现 `crossfade_edges`）。调用方据此写入两个 clip 的乐观几何。
     *
     * @param args 两侧 clip、本次位移（秒）与修饰键快照。
     */
    readonly onCrossfadeGripPreview?: (args: {
        readonly earlierClipId: string;
        readonly laterClipId: string;
        readonly deltaSec: number;
        readonly modifiers: KernelDragModifiers;
        /**
         * 曲率拖拽（`modifier.fadeCurvatureDrag` 按住）所需的指针 / 行几何。
         *
         * 交叉点上的曲率要**同时**解两侧包络线（前块淡出 / 后块淡入），两个求解
         * 共用同一个指针点与同一行 body 几何——与单侧淡变（`onFadePreview` 的
         * `curveEnv`）取值方式相同。
         */
        readonly curveEnv: {
            /** 指针视口 y（CSS px）。 */
            readonly clientY: number;
            /** 该行 body 顶边的视口 y（已含 header 高度）。 */
            readonly envTopClientY: number;
            /** body 高度（CSS px）。 */
            readonly bodyHeightPx: number;
            /** 指针所在的工程时间（秒）。 */
            readonly pointerSec: number;
        };
    }) => void;
    /**
     * 交叉点抓手收尾。
     *
     * @param args 两侧 clip、最终位移与是否取消（Esc / pointercancel）。
     */
    readonly onCrossfadeGripCommit?: (args: {
        readonly earlierClipId: string;
        readonly laterClipId: string;
        readonly deltaSec: number;
        readonly cancelled: boolean;
    }) => void;
    /**
     * clip 上的悬停（**淡变控件除外**，那些走 `onFadeHover` 的富内容通道）。
     *
     * 旧实现把「名称 / 静音 / 锁链 / 速率 / 增益 / 共振峰 / SnapOffset 手柄」各自挂在
     * DOM 元素的 `data-tooltip` 上；内核把整个轨道区自绘之后这些元素不存在，必须由
     * 宿主把命中结果透出、面板拼装文案（与淡变浮标同一分工）。
     *
     * 特殊说明：**只在命中身份变化时回调**（与淡变通道同一去重口径）。指针沿 clip
     * 边缘移动会逐帧改变局部坐标，但身份不变——逐帧回调会让浮标内容重建、位置抖动。
     *
     * @param args 命中信息；指针不在任何 clip 上时为 null（浮标收起）。
     */
    readonly onClipHover?: (
        args: {
            readonly clipId: string;
            readonly region: ClipHitRegion;
            /** 命中的 header 控件（非 header 分区时为 null）。 */
            readonly headerControl: ClipHeaderControl | null;
        } | null,
    ) => void;
    /**
     * 淡变形状循环（循环修饰键 + 单击包络线，未拖动）。
     *
     * @param clipId 目标 clip。
     * @param side 淡入还是淡出。
     */
    readonly onFadeShapeCycle?: (clipId: string, side: "in" | "out") => void;
    /**
     * 交叉点抓手上的循环点击：同时切换两侧的形状。
     *
     * @param sides 两侧（前一个 clip 的淡出 + 后一个 clip 的淡入）。
     */
    readonly onCrossfadeCycle?: (sides: Array<{ clipId: string; isOut: boolean }>) => void;
    /**
     * 重置淡变曲率（双击包络线本体 / 交叉点抓手）。
     *
     * @param sides 需要重置的侧。
     */
    readonly onResetFadeCurvature?: (sides: Array<{ clipId: string; isOut: boolean }>) => void;
    /**
     * 拖拽预览（拖拽期间每帧回调，**不经 React 渲染**）。
     *
     * 语义：调用方据此写入**乐观位置**（Redux）。移动语义下内核不做独立的 ghost
     * 图层——乐观更新会改变 `clips` 引用，内核在下一帧重建几何时把 clip 画在新位置，
     * 视觉上即"跟着指针走"。这样只有一份位置真值，不会出现 ghost 与实体分叉。
     *
     * **copy 模式例外**：原 clip 不动，因此没有"乐观位置"可依赖，必须由调用方给出
     * ghost（见 `TimelineKernelView` 的 `ghost` prop）。判定归调用方（键位绑定在
     * 面板侧），内核只透传 `modifiers` 快照。
     *
     * @param args 目标位置（已含边界钳制）；`targetTrackId` 为落点轨道。
     */
    readonly onDragPreview?: (args: {
        readonly clipId: string;
        readonly deltaSec: number;
        /**
         * **未钳制**的指针位移（秒，右为正）。
         *
         * 【为什么与 `deltaSec` 并存】`deltaSec` 是**位置**位移（下界 0：clip 不能
         * 从负时间开始），移动手势用它。而 Slip 改的是 clip 内部的源窗口偏移，
         * 其合法域是**任意符号、任意大小**（向左滑出媒体起点 = 前导静音）。用被钳的
         * `deltaSec` 会让 Slip 单向卡死（`startSec = 0` 的 clip 完全无法向左滑）。
         * 两个值都由内核一次算出，选哪个由面板按手势语义决定 —— 内核不解释修饰键。
         */
        readonly rawDeltaSec: number;
        readonly targetTrackId: string;
        /**
         * 修饰键快照。
         *
         * 【为什么由内核给、而不是面板自己读事件】拖拽期间没有 DOM 事件穿过面板，
         * 面板拿不到当前修饰键。内核只做**快照透传**——「哪个键是复制」由键位绑定
         * 决定（`resolveClipDragCopyMode`），那是面板侧的配置，内核不解释。
         */
        readonly modifiers: KernelDragModifiers;
    }) => void;
    /**
     * 拖拽结束。
     *
     * @param args 最终位置；`cancelled = true`（Esc / pointercancel / 卸载）
     *   表示调用方应回滚到按下时的位置，而不是提交。
     */
    readonly onDragCommit?: (args: {
        readonly clipId: string;
        readonly deltaSec: number;
        readonly targetTrackId: string;
        readonly cancelled: boolean;
        /** 收尾时的修饰键快照（见 `onDragPreview`）。 */
        readonly modifiers: KernelDragModifiers;
    }) => void;
    /**
     * trim 预览（拖拽左右边缘时每帧回调，已按值去重）。
     *
     * @param args 新的起始时间与长度（已钳制）；`deltaSec` 是实际生效的变化量
     *   （左边缘 = `startSec` 的变化、右边缘 = `lengthSec` 的变化）；
     *   `modifiers` 是当帧修饰键快照（供面板做「免吸附」这类按键语义——内核
     *   不解释按键含义，见 `onDragPreview` 的同款约定）。
     */
    readonly onTrimPreview?: (args: {
        readonly clipId: string;
        readonly edge: TrimEdge;
        readonly startSec: number;
        readonly lengthSec: number;
        readonly deltaSec: number;
        readonly modifiers: KernelDragModifiers;
    }) => void;
    /**
     * trim 结束。
     *
     * @param args 最终几何；`cancelled = true` 时调用方应回滚。
     */
    readonly onTrimCommit?: (args: {
        readonly clipId: string;
        readonly edge: TrimEdge;
        readonly startSec: number;
        readonly lengthSec: number;
        readonly cancelled: boolean;
    }) => void;
    /**
     * 吸附偏移拖拽预览（拖拽期间每次位移回调，已按值去重）。
     *
     * 【为什么只给几何】吸附规则（网格 / 其他 clip 边缘与偏移 / 播放光标）与
     * 高亮发布都在面板侧（`snapTimelineDetailed`）。内核不复制这套规则——与
     * `onDragPreview` 同一架构约定：内核只做手势，语义交回面板。
     *
     * @param args `rawOffsetSec` 是**未吸附**的目标偏移，可能为负或超过 clip
     *             长度；调用方负责吸附与钳制后再写入。`modifiers` 为当帧修饰键
     *             快照（免吸附判定用）。
     */
    readonly onSnapOffsetPreview?: (args: {
        readonly clipId: string;
        readonly rawOffsetSec: number;
        readonly modifiers: KernelDragModifiers;
    }) => void;
    /**
     * 吸附偏移拖拽结束。
     *
     * @param args `cancelled = true` 时调用方应回滚；`changed = false` 表示
     *             零位移单击——调用方**不应**写后端（与旧实现同一语义：单击不
     *             产生 undo 步）。最终值由调用方从自身状态读取（拖拽期间已乐观
     *             收敛），内核不代传，避免两份"最终值"。
     */
    readonly onSnapOffsetCommit?: (args: {
        readonly clipId: string;
        readonly cancelled: boolean;
        readonly changed: boolean;
    }) => void;
    /**
     * 指针悬停到淡变控件上（包络线本体 / 区域边缘竖线 / 交叉点抓手）。
     *
     * 【为什么需要】手册：「鼠标悬停在包络线、边缘竖线、交叉点抓手等淡化控件上时，
     * 会显示浮动提示，内容为淡入 / 淡出类型（曲线图标）、长度与曲率」。旧实现靠
     * `FadeHitLayer` / `OverlapEditLayer` 的 DOM 命中块挂 `data-tooltip` 实现；
     * 内核模式下那些层不挂载，必须由宿主在悬停时回调面板，由面板发布浮标内容。
     *
     * 特殊说明：内核只负责**命中与几何**，提示文案的拼装（长度格式化、形状名 i18n、
     * 曲线图标）留在面板——那是渲染无关的领域知识，且与旧实现共用同一套拼装函数。
     *
     * @param args 命中的淡变控件；`null` 表示指针已离开所有淡变控件（应收起浮标）。
     *   `clientX/clientY` 是浮标定位用的视口坐标。
     */
    readonly onFadeHover?: (
        args: {
            readonly clipId: string;
            readonly side: FadeSide;
            /** 是否为包络线本体（false = 区域边缘竖线）。 */
            readonly isLine: boolean;
            /**
             * 交叉点抓手：另一侧（前一个 clip 的淡出）的 clip id。
             *
             * 有值时这是一次**双侧**悬停（抓手同时属于两条淡化曲线），面板应发布
             * 两列内容（前块淡出在前、后块淡入在后），与右键菜单的列序一致。
             */
            readonly partnerClipId?: string;
        } | null,
        clientX: number,
        clientY: number,
    ) => void;
    /**
     * 淡变角预览（拖拽角部时每帧回调，已按值去重）。
     *
     * @param args 新的淡变长度（已钳制到 `[0, clip 长度]`）；`modifiers` 为当帧
     *   修饰键快照（免吸附判定用）。
     */
    readonly onFadePreview?: (args: {
        readonly clipId: string;
        readonly side: FadeSide;
        readonly fadeSec: number;
        readonly deltaSec: number;
        readonly modifiers: KernelDragModifiers;
        /**
         * 曲率拖拽（`modifier.fadeCurvatureDrag` 按住）所需的指针 / 行几何。
         *
         * 曲率要解的是「指针落在包络线上的哪一点」，因此需要指针的**视口 y** 与
         * 该行 body 的顶边 / 高度——两者都在内核的坐标域里（面板拿不到 `rowHeight`
         * 与行偏移）。不传时面板退化为「只按长度拖拽」。
         */
        readonly curveEnv: {
            /** 指针视口 y（CSS px）。 */
            readonly clientY: number;
            /** 该行 body 顶边的视口 y（已含 header 高度）。 */
            readonly envTopClientY: number;
            /** body 高度（CSS px）。 */
            readonly bodyHeightPx: number;
            /** 指针所在的工程时间（秒）——曲率求解需要 x 方向的位置。 */
            readonly pointerSec: number;
        };
    }) => void;
    /**
     * 淡变角结束。
     *
     * @param args 最终长度；`cancelled = true` 时调用方应回滚。
     */
    readonly onFadeCommit?: (args: {
        readonly clipId: string;
        readonly side: FadeSide;
        readonly fadeSec: number;
        readonly cancelled: boolean;
    }) => void;
    /**
     * 框选预览（右键拖拽期间，命中集合变化时才回调）。
     *
     * @param args 框内的 clip id 列表与多选修饰键状态；合并语义（是否保留原选择）
     *   由调用方复用既有 `computeTimelineRectSelection` 决定。
     */
    readonly onBoxSelectPreview?: (args: {
        readonly clipIds: readonly string[];
        readonly additive: boolean;
    }) => void;
    /** 框选结束（`cancelled = true` 时调用方应恢复拖动前的选择）。 */
    readonly onBoxSelectCommit?: (args: {
        readonly clipIds: readonly string[];
        readonly additive: boolean;
        readonly cancelled: boolean;
    }) => void;
    /**
     * 按住 `modifier.clipRangeToParamSelection`（默认 Alt）的右键框选结束：
     * 被框选的 clip 范围**并入**参数编辑器选区。
     *
     * 这是**额外**效果，不替代 clip 多选：同一次手势头还会照常派发
     * `onBoxSelectPreview` / `onBoxSelectCommit`，因此框内 clip 同时也被纳入
     * clip 选择（与未按住该修饰键的普通框选完全一致）。
     *
     * 与单个块的右键单击（`onClipParamSelectionGesture` 的 toggle 语义）同一修饰键：
     * 单击 = 该块并入 / 挖掉（不改 clip 选择），拖框 = 框内全部并入 + 纳入
     * clip 多选。`cancelled`（Esc / 失焦）时调用方不写任何选区。
     */
    readonly onBoxSelectToParamSelection?: (args: {
        readonly clipIds: readonly string[];
        readonly cancelled: boolean;
    }) => void;
    /**
     * 右键菜单请求（未发生框选拖拽的右键单击）。
     *
     * 内核模式下旧的滚动容器不渲染，其 `onContextMenu` 完全不触发——菜单需要由
     * 内核提供**命中信息**，调用方复用既有分支（clip 菜单 / 轨道区菜单）。
     *
     * @param args 指针位置与命中结果；`clipIds` 是指针处该轨道上的**全部** clip
     *   （按 startSec 升序，可能重叠），调用方据此决定是否提供"重叠选择"入口。
     */
    readonly onContextMenu?: (args: {
        readonly clientX: number;
        readonly clientY: number;
        readonly clipIds: readonly string[];
        readonly trackId: string | null;
        /** 指针处的工程时间（秒）：轨道区菜单的"在此处新建"等操作需要它。 */
        readonly sec: number;
    }) => void;
    /**
     * 淡变包络 / 交叉点抓手的**专属右键菜单**请求。
     *
     * 【为什么单独一条通道】旧实现里淡变菜单由三层 DOM 命中块
     * （`ClipItem` 角部、`FadeHitLayer`、`OverlapEditLayer`）各自发起，它们在内核
     * 模式下都不挂载；而菜单宿主（`FadeContextMenuHost`）挂在面板上、经全局总线
     * 接收请求——因此内核只负责命中解析与载荷构造，不直接弹菜单。
     *
     * @param request `primary` 是右键命中的那一侧包络；交叉点抓手时
     *   `primary` = 前一个 clip 的淡出、`secondary` = 后一个 clip 的淡入
     *   （与旧实现 `crossfadeSides.out / .in` 的列序一致）。
     */
    readonly onFadeContextMenu?: (request: {
        readonly clientX: number;
        readonly clientY: number;
        readonly primary: FadeContextSide;
        readonly secondary: FadeContextSide | null;
    }) => void;
    /**
     * 单击 inactive take lane → 切换该 clip 的活跃 Take。
     *
     * 触发条件与旧实现同源：无修饰键、且**未超过拖拽阈值**（拖动仍是移动 clip）。
     *
     * @param clipId 目标 clip。@param takeId 目标 Take。
     * @param sec 按下位置对应的工程时间（暂停时把播放光标带到这里，播放中忽略）。
     */
    readonly onActivateTake?: (clipId: string, takeId: string, sec: number) => void;
}
