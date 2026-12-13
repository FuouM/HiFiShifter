/**
 * Transport, timeline-zoom, host-keyboard and recording commands of the app
 * command table (`appCommands.ts`).
 */
import { handKeyboardToHost } from "../../services/hostKeyRelay";
import {
    cancelRecordingCountdown,
    startRecordingFlow,
    stopRecordingFlow,
} from "../recording/recordingSlice";
import {
    playOriginal,
    stopAudioPlayback,
    updateMetronome,
} from "../session/thunks/transportThunks";
import {
    resolveTransportShortcutCommand,
    type TransportShortcutActionId,
} from "../session/transportShortcuts";
import type { ActionId } from "../keybindings/types";
import { emitWindowCommand, type AppCommand, type AppCommandContext } from "./commandContext";
import { selectMetronomeEnabled } from "../session/selectors/editorPrefs";
import { selectIsPlaying } from "../session/selectors/transport";

function transportToggleOrStop(ctx: AppCommandContext, actionId: TransportShortcutActionId): void {
    // 以 store 实时状态判定播放态：runtimeRef 在 effect 提交后才
    // 刷新，快速连续按键（播放/停止连打）时会基于过期值对同一
    // 状态双重派发（连按两次 Space 派发两次 play/两次 stop），
    // 第二次会把刚建立的播放重新拉回起点（光标小跳）。
    //
    // 语义（与 DAW 惯例严格对齐，裁决表见 transportShortcuts）：
    // - toggle（Space）= 播放 / **暂停**：播放中暂停，光标留在当前
    //   播放位置；空闲时从光标起播。
    // - stop（Enter）= 播放 / **停止**：播放中停止，光标回到本次
    //   起播位置（restoreAnchor）；空闲时同样从光标起播。
    //
    // 空闲时的起播分支必须保留：`playOriginal` 已幂等（播放中调用
    // 为完全 no-op，见 transportThunks），所以这里不会再产生 77553e61
    // 要修的那种"重复触发把传输层拽回起点"——但缺了它，默认 Enter
    // 在空闲时什么都不做，与标签「播放 / 停止」和手册相矛盾。
    const isPlayingNow = Boolean(selectIsPlaying(ctx.getState()));
    const command = resolveTransportShortcutCommand(actionId, isPlayingNow);
    if (command === "play") {
        void ctx.dispatch(playOriginal());
    } else if (command === "stop") {
        void ctx.dispatch(stopAudioPlayback({ restoreAnchor: true }));
    } else {
        void ctx.dispatch(stopAudioPlayback());
    }
}

export const PLAYBACK_COMMANDS: Partial<Record<ActionId, AppCommand>> = {
    "playback.toggle": (ctx) => transportToggleOrStop(ctx, "playback.toggle"),
    "playback.stop": (ctx) => transportToggleOrStop(ctx, "playback.stop"),
    "playback.metronome": (ctx) => {
        void ctx.dispatch(
            updateMetronome({
                metronomeEnabled: !selectMetronomeEnabled(ctx.getState()),
            }),
        );
    },
    "playback.focusCursor": () => emitWindowCommand("hifi:focusCursor"),
    "playback.seekLeft": () => emitWindowCommand("hifi:nudgePlayhead", { direction: -1 }),
    "playback.seekRight": () => emitWindowCommand("hifi:nudgePlayhead", { direction: 1 }),
    "host.handKeyboardToHost": (ctx) => {
        /*
         * 把键盘交还宿主：一次性、低频、破坏性（焦点走了要再点回来）。
         *
         * 【为什么成功不说话】焦点已经肉眼可见地移到了宿主窗口；再加一条
         * 绿色状态片只是噪声。失败才说一句 —— 三种失败原因（找不到窗口 /
         * 系统拒绝 / 本平台没有接口）对用户意味着同一个下一步：点一下宿主。
         */
        void handKeyboardToHost().then((outcome) => {
            if (!outcome.ok) ctx.ui.showNotice(ctx.ui.t("host_key_focus_failed"), 4000, "warning");
        });
    },
    "timeline.zoomIn": () => emitWindowCommand("hifi:zoomTimelineFocus", { factor: 1.1 }),
    "timeline.zoomOut": () => emitWindowCommand("hifi:zoomTimelineFocus", { factor: 0.9 }),
    "recording.toggle": (ctx) => {
        const rec = ctx.getState().recording;
        if (rec.active) {
            void ctx.dispatch(stopRecordingFlow());
        } else if (rec.countdownRemaining > 0) {
            void ctx.dispatch(cancelRecordingCountdown());
        } else {
            void ctx.dispatch(startRecordingFlow());
        }
    },
};
