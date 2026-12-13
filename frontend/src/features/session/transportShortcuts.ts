/**
 * Semantic verdict for transport shortcuts (play / pause / stop).
 * `playback.toggle` pauses in place; `playback.stop` returns to the start position.
 * Design notes: docs/frontend/features/session/transportShortcuts.md
 */

/** 传输快捷键触发的动作（由 App 的快捷键处理器翻译为对应的 Redux thunk）。 */
export type TransportShortcutCommand = "play" | "pause" | "stop";

/** 参与语义裁决的传输快捷键。 */
export type TransportShortcutActionId = "playback.toggle" | "playback.stop";

/**
 * 解析传输快捷键在当前播放态下应执行的动作。
 *
 * @param actionId 命中的快捷键动作。
 * @param isPlaying 当前是否处于播放中（调用方应传 store 的**实时**值，
 *   而不是 effect 提交后才刷新的镜像——连打时镜像会滞后一拍）。
 * @returns `"play"` = 从当前播放头起播；`"pause"` = 停止但留在当前位置；
 *   `"stop"` = 停止并回到本次起播位置。
 */
export function resolveTransportShortcutCommand(
    actionId: TransportShortcutActionId,
    isPlaying: boolean,
): TransportShortcutCommand {
    if (isPlaying) {
        return actionId === "playback.stop" ? "stop" : "pause";
    }
    return "play";
}
