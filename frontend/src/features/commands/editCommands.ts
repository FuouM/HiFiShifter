/**
 * Edit commands of the app command table (`appCommands.ts`): undo / redo,
 * the timeline-only paste variants, and routing of the shared edit ops
 * (copy / cut / paste / select …) to the one panel that executes them.
 */
import { announce } from "../../a11y/announcerStore";
import { webApi } from "../../services/webviewApi";
import { pluginAllowsEditChannel } from "../../services/hostCapabilities";
import { beginHoldRepeat } from "../keybindings/holdRepeat";
import { selectMergedKeybindings } from "../keybindings/keybindingsSlice";
import {
    ACTION_TO_EDIT_OP,
    resolveCopyCutRoute,
    resolveEditOpRoute,
    resolvePasteRoute,
    type EditOpChannel,
} from "../keybindings/focusRouting";
import type { ActionId } from "../keybindings/types";
import { redoRemote, undoRemote } from "../session/thunks/projectThunks";
import {
    emitWindowCommand,
    fireWithHoldRepeat,
    type AppCommand,
    type AppCommandContext,
} from "./commandContext";
import { selectHistoryRedoDepth, selectHistoryUndoDepth } from "../session/selectors/editPipeline";
import { selectToolMode } from "../session/selectors/editorPrefs";
import {
    selectMultiSelectedClipIds,
    selectParamSelectionActive,
    selectSelectedClipId,
    selectSelectionContext,
} from "../session/selectors/selection";

type EditOp = NonNullable<(typeof ACTION_TO_EDIT_OP)[ActionId]>;

function routePaste(ctx: AppCommandContext): void {
    // 内容路由（last-copy-wins）：探测剪贴板载荷类型后定向派发。
    // 键盘事件已在 useKeybindings 同步消费，此处异步探测不影响
    // 焦点语义；探测失败按外来源/空处理，回退表面裁决。
    //
    // 长按重复在这里布防，且**必须与 keydown 同步**（所以在探测
    // 之前）：holdRepeat 只靠 keyup / blur 终止，若等异步探测返回
    // 再布防，用户"快速点按"（keyup 早于探测返回）就会留下一个
    // 永远等不到松键的计时器 —— 一次点按变成无限粘贴。合成派发方
    // （菜单项、记事本暂存块）不经过这里，因此不会被误装长按。
    // 重复的每一拍只在通道确认为时间轴时派发，保持"参数编辑器
    // 粘贴不重复"的既有语义。
    let channel: EditOpChannel | null = null;
    const pasteKb = selectMergedKeybindings(ctx.getState())["clip.paste"];
    if (pasteKb) {
        if (ctx.allowHoldRepeat)
            beginHoldRepeat(pasteKb, () => {
                if (
                    channel === "hifi:timelineEditOp" &&
                    pluginAllowsEditChannel(channel, "paste")
                ) {
                    emitWindowCommand(channel, { op: "paste" });
                }
            });
    }
    void (async () => {
        let kind: string | null = null;
        try {
            kind = (await webApi.clipboardKind()).kind ?? null;
        } catch {
            // 探测失败不阻塞粘贴。
        }
        channel = resolvePasteRoute(kind, ctx.activeSurface);
        if (pluginAllowsEditChannel(channel, "paste")) {
            emitWindowCommand(channel, { op: "paste" });
        }
    })();
}

/**
 * ── 编辑操作统一路由 ──
 * clip.* 与 pianoRoll.* 的同义绑定（Ctrl+C/X/V）归一为同一编辑 op
 * 后定向派发到唯一执行者 —— 事件名即契约：hifi:editOp 只属于
 * 参数编辑器，hifi:timelineEditOp 只属于时间轴，消费者不再自行
 * 判断焦点。裁决规则见 focusRouting：复制/剪切按活动编辑表面
 * （focusSurface，由最后一次 pointerdown 落点驱动）；粘贴按剪贴板
 * 载荷类型（last-copy-wins，内容路由见 resolvePasteRoute），槽位
 * 为空/外来数据时才按活动表面兜底。
 */
export function routeEditOp(ctx: AppCommandContext, editOp: EditOp): void {
    if (editOp === "paste") {
        routePaste(ctx);
        return;
    }
    if (editOp === "copy" || editOp === "cut") {
        // 选择路由（复制时内容尚不存在，看"当前选中了什么"）：仅
        // 参数线选区 → 参数复制；仅 Clip 选区 → Clip 复制；两者并存
        // 按 selectionContext（最近被触碰的选区上下文，换轨计入参数
        // 侧）仲裁；皆空 → 无操作。
        const state = ctx.getState();
        const channel = resolveCopyCutRoute({
            surface: ctx.activeSurface,
            clipSelectionActive:
                selectMultiSelectedClipIds(state).length > 0 || !!selectSelectedClipId(state),
            paramSelectionActive: selectParamSelectionActive(state),
            selectionContext: selectSelectionContext(state),
        });
        if (pluginAllowsEditChannel(channel, editOp)) {
            emitWindowCommand(channel, { op: editOp });
        }
        return;
    }
    if (editOp === "addClipsToParamSelection" || editOp === "removeClipsFromParamSelection") {
        // 音频块范围 → 参数编辑器选区：消费端**只有**参数编辑器，
        // 因此不按活动表面裁决 —— 焦点在时间轴上时按快捷键同样生效。
        // 选中了哪些音频块由消费端从 session 读取（选区是权威来源），
        // 与右键菜单传 clipIds 的路径共用同一实现。
        emitWindowCommand("hifi:editOp", { op: editOp });
        return;
    }
    const channel = resolveEditOpRoute(ctx.activeSurface, editOp, selectToolMode(ctx.getState()));
    if (pluginAllowsEditChannel(channel, editOp)) {
        emitWindowCommand(channel, { op: editOp });
    }
}

export const EDIT_COMMANDS: Partial<Record<ActionId, AppCommand>> = {
    "edit.undo": (ctx) => {
        // 空栈时静默失败：后端回 ok=false，前端不套用任何快照 ——
        // 界面零刷新零变更、无任何提示（见 sessionSlice 的
        // undoRemote.fulfilled 空栈分支）。这里仍照常派发，绝不
        // 用前端镜像把撤销「挡」在门外：镜像万一滞后，被吞掉的
        // 是用户真实的撤销意图，而多一次空往返没有代价。
        // 长按 Ctrl+Z = 连续撤销（每拍撤销一步；后端按消息队列
        // 串行处理，无需忙守卫）；深度镜像（history_state 事件）
        // 仅用于撤到空栈后停止长按重复。
        fireWithHoldRepeat(ctx, "edit.undo", () => {
            const hasUndoableStep = selectHistoryUndoDepth(ctx.getState()) > 0;
            // 【只有一条撤销命令】`parametersOnly` 已经删除：键盘与工具栏
            // 现在发的是**同一条** `history_step`，"这一下该由插件撤还是宿主撤"
            // 由后端按事实判断（当前位置是不是一次参数手势）。此前键盘在钢琴
            // 卷帘下发 `undo_parameter_edit`、其余发 `undo_timeline`，于是同一个
            // "撤销"在不同入口做不同的事 —— 而按钮那条路根本撤不动参数线。
            void ctx.dispatch(undoRemote()).then(() => announce(ctx.ui.t("a11y_undo_done")));
            return hasUndoableStep;
        });
    },
    "edit.redo": (ctx) => {
        // 空栈时同样静默失败；长按 Ctrl+Y = 连续重做（同上）。
        fireWithHoldRepeat(ctx, "edit.redo", () => {
            const hasRedoableStep = selectHistoryRedoDepth(ctx.getState()) > 0;
            void ctx.dispatch(redoRemote()).then(() => announce(ctx.ui.t("a11y_redo_done")));
            return hasRedoableStep;
        });
    },
    // 注：edit.pasteVocalShifter（文件型剪贴板）未启用长按重复 ——
    // 其接收端（钢琴卷帘）无粘贴链守卫，50ms 节奏下重复导入同一
    // 剪贴板文件可能并发；且该操作边际收益低。
    "edit.pasteVocalShifter": () => emitWindowCommand("hifi:editOp", { op: "pasteVocalShifter" }),
    "edit.pasteTracks": (ctx) => {
        // 长按 = 连续作为新轨道组粘贴。接收端 pasteClipsAtPlayhead
        // 自带粘贴链守卫（busy/queued），重复事件排队处理、不会并发。
        // pasteTracks 是时间轴专有操作，固定路由到时间轴通道。
        fireWithHoldRepeat(ctx, "edit.pasteTracks", () => {
            emitWindowCommand("hifi:timelineEditOp", { op: "pasteTracks" });
            return true;
        });
    },
    // edit.selectAll / edit.deselect 由「编辑操作统一路由」（routeEditOp）按
    // 活动编辑表面定向派发（select 工具下的参数编辑器全选走
    // hifi:editOp，其余走 hifi:timelineEditOp），此处不再重复派发。
};
