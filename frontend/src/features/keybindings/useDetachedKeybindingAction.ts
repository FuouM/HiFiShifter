/**
 * Shortcut executor for detached windows.
 * Only maximize is meaningful in a satellite window; other layout-changing actions are rejected.
 * Design notes: docs/frontend/features/keybindings/useDetachedKeybindingAction.md
 */

import { useCallback } from "react";

import { useAppDispatch, useAppStore } from "../../app/hooks";
import { webApi } from "../../services/webviewApi";
import { getActiveSurface } from "../uiFocus/focusSurface";
import { maximizeActive } from "../dock/dockApi";
import { emitWindowEvent, KEYBINDING_ACTION_EVENT } from "../dock/windowEventBridge";
import { resolveWindowLabel } from "../dock/detachBridge";
import {
    ACTION_TO_EDIT_OP,
    PARAM_BLOCK_ACTION_TO_OP,
    resolveCopyCutRoute,
    resolveEditOpRoute,
    resolveParamBlockEditChannel,
    resolvePasteRoute,
} from "./focusRouting";
import type { ActionId } from "./types";
import type { HostKeyStroke } from "../../services/hostKeyRelay";
import {
    selectMultiSelectedClipIds,
    selectParamSelectionActive,
    selectSelectedClipId,
    selectSelectionContext,
} from "../session/selectors/selection";
import { selectToolMode, selectToolModes } from "../session/selectors/editorPrefs";

function dispatchLocal(name: string, detail: unknown): void {
    window.dispatchEvent(new CustomEvent(name, { detail }));
}

export function useDetachedKeybindingAction(args: {
    onUnavailable: () => void;
}): (actionId: ActionId, stroke: HostKeyStroke) => void {
    const { onUnavailable } = args;
    const dispatch = useAppDispatch();
    const appStore = useAppStore();

    return useCallback(
        (actionId: ActionId, stroke: HostKeyStroke) => {
            const blockOp = PARAM_BLOCK_ACTION_TO_OP[actionId];
            if (blockOp) {
                const channel = resolveParamBlockEditChannel(
                    getActiveSurface(),
                    selectToolModes(appStore.getState()),
                );
                if (channel) dispatchLocal(channel, { op: blockOp, stroke });
                return;
            }

            const editOp = ACTION_TO_EDIT_OP[actionId];
            if (editOp) {
                const state = appStore.getState();
                const surface = getActiveSurface();
                if (editOp === "paste") {
                    void (async () => {
                        let kind: string | null = null;
                        try {
                            kind = (await webApi.clipboardKind()).kind ?? null;
                        } catch {
                            // 探测失败按外来源/空处理，与主窗口一致。
                        }
                        const channel = resolvePasteRoute(kind, surface);
                        if (channel === "hifi:timelineEditOp") {
                            emitWindowEvent("main", channel, { op: "paste" });
                        } else if (channel) {
                            dispatchLocal(channel, { op: "paste" });
                        }
                    })();
                    return;
                }
                if (editOp === "copy" || editOp === "cut") {
                    const channel = resolveCopyCutRoute({
                        surface,
                        clipSelectionActive:
                            selectMultiSelectedClipIds(state).length > 0 ||
                            !!selectSelectedClipId(state),
                        paramSelectionActive: selectParamSelectionActive(state),
                        selectionContext: selectSelectionContext(state),
                    });
                    if (channel === "hifi:timelineEditOp") {
                        emitWindowEvent("main", channel, { op: editOp });
                    } else if (channel) {
                        dispatchLocal(channel, { op: editOp });
                    }
                    return;
                }
                if (
                    editOp === "addClipsToParamSelection" ||
                    editOp === "removeClipsFromParamSelection"
                ) {
                    dispatchLocal("hifi:editOp", { op: editOp });
                    return;
                }
                const channel = resolveEditOpRoute(surface, editOp, selectToolMode(state));
                if (channel === "hifi:timelineEditOp") {
                    emitWindowEvent("main", channel, { op: editOp });
                } else if (channel) {
                    dispatchLocal(channel, { op: editOp });
                }
                return;
            }

            if (actionId === "edit.pasteVocalShifter") {
                dispatchLocal("hifi:editOp", { op: "pasteVocalShifter" });
                return;
            }

            switch (actionId) {
                case "layout.maximize":
                    maximizeActive(dispatch);
                    return;
                case "layout.toggleFloat":
                case "layout.focusNext":
                case "layout.focusPrev":
                case "layout.newPanel":
                case "layout.dissolvePanel":
                    onUnavailable();
                    return;
                default:
                    break;
            }

            // 其余动作统一回主窗口执行。sourceSurface 让参数编辑器相关命令
            // 仍按卫星窗口的实际焦点裁决，而不是主窗口时间轴。
            emitWindowEvent("main", KEYBINDING_ACTION_EVENT, {
                actionId,
                stroke,
                surface: getActiveSurface(),
                sourceWindow: resolveWindowLabel(),
            });
        },
        [appStore, dispatch, onUnavailable],
    );
}
