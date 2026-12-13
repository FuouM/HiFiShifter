/**
 * Unified entry for "history position was changed wholesale".
 * Covers undo / redo / history jump and open / new project.
 * Design notes: docs/frontend/features/session/historyJump.md
 */

import { cancelActiveImportsAndDrain } from "./thunks/importCancellation";
import { drainParamBlockCommits } from "../../components/layout/pianoRoll/paramBlockCommitCoordinator";

/** 历史位置被整体改变时广播的事件名。 */
export const HISTORY_JUMP_EVENT = "hifi:history-jump";

/**
 * 否决在途导入（**等它们收尾**）+ 通知 UI 复位旧时间线的瞬时状态。
 *
 * 调用方必须 `await` 之后再执行真正的历史跳转：导入的每条后端命令都是独立 IPC，
 * 不等它收尾就跳转，那条命令会在跳转**之后**才落地（轨道组重新出现 / clip 写进
 * 已消失的轨道），撤销看起来就"没撤干净"。
 */
export async function notifyHistoryJump(): Promise<void> {
    await cancelActiveImportsAndDrain();
    /*
     * A block commit is an independent backend command. Drain it before the
     * undo/redo command so a delayed pointer-up write cannot land afterwards
     * and resurrect the state the user just undid.
     */
    await drainParamBlockCommits();
    window.dispatchEvent(new CustomEvent(HISTORY_JUMP_EVENT));
}
