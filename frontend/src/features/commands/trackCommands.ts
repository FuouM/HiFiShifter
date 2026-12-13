/**
 * Track commands of the app command table (`appCommands.ts`): add / clone /
 * delete, adjacent selection, mute and solo of the selected track.
 */
import type { ActionId } from "../keybindings/types";
import {
    addTrackRemote,
    duplicateTrackRemote,
    removeTrackRemote,
} from "../session/thunks/timelineThunks";
import { setTrackStateRemote } from "../session/thunks/trackThunks";
import { computeInsertBelowPlacement } from "../session/trackUtils";
import { emitWindowCommand, fireWithHoldRepeat, type AppCommand } from "./commandContext";
import { selectSelectedTrackId } from "../session/selectors/selection";
import { selectTracks } from "../session/selectors/document";

export const TRACK_COMMANDS: Partial<Record<ActionId, AppCommand>> = {
    "track.add": (ctx) => {
        // 新建轨道继承当前选中轨道的轨道层级（同 parentId），
        // 并紧跟在选中轨道下方插入（同级列表紧后一位）。
        // 长按 Ctrl+T = 连续添加（每拍读取最新选区，轨道依次向下排）。
        fireWithHoldRepeat(ctx, "track.add", () => {
            const state = ctx.getState();
            const placement = computeInsertBelowPlacement(
                selectTracks(state),
                selectSelectedTrackId(state),
            );
            void ctx.dispatch(
                addTrackRemote({
                    parentTrackId: placement.parentTrackId,
                    index: placement.index,
                }),
            );
            return true;
        });
    },
    "track.clone": (ctx) => {
        // 长按 Ctrl+D = 连续克隆（每拍克隆当前选中轨道；克隆后后端
        // 会选中新克隆，因此连续克隆依次向下堆叠）。
        fireWithHoldRepeat(ctx, "track.clone", () => {
            const selectedId = selectSelectedTrackId(ctx.getState());
            if (!selectedId) return false;
            void ctx.dispatch(duplicateTrackRemote(selectedId));
            return true;
        });
    },
    "track.delete": (ctx) => {
        const state = ctx.getState();
        const selectedId = selectSelectedTrackId(state);
        if (!selectedId) return;
        const selected = selectTracks(state).find((t) => t.id === selectedId);
        // 与菜单一致：只剩下最后一个根轨道时禁止删除根轨道。
        if (!selected) return;
        if (!selected.parentId && selectTracks(state).filter((t) => !t.parentId).length <= 1) {
            return;
        }
        void ctx.dispatch(removeTrackRemote(selectedId));
    },
    "track.selectUp": () => emitWindowCommand("hifi:selectAdjacentTrack", { direction: -1 }),
    "track.selectDown": () => emitWindowCommand("hifi:selectAdjacentTrack", { direction: 1 }),
    "track.toggleMute": (ctx) => {
        // 默认无键位：由用户在快捷键设置中自行绑定。作用于当前
        // 选中轨道（与轨道头 M 按钮同一后端命令）。
        const state = ctx.getState();
        const trackId = selectSelectedTrackId(state);
        const track = trackId ? selectTracks(state).find((t) => t.id === trackId) : null;
        if (!track) return;
        void ctx.dispatch(setTrackStateRemote({ trackId: track.id, muted: !track.muted }));
    },
    "track.toggleSolo": (ctx) => {
        const state = ctx.getState();
        const trackId = selectSelectedTrackId(state);
        const track = trackId ? selectTracks(state).find((t) => t.id === trackId) : null;
        if (!track) return;
        void ctx.dispatch(setTrackStateRemote({ trackId: track.id, solo: !track.solo }));
    },
};
