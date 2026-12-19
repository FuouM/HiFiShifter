/**
 * MCP (agent) bridge of the standalone app: `mcp_project_changed` reloads the
 * timeline through the ordinary backend reducer and parameter refresh path;
 * `mcp_view_request` applies a requested view and replies with the live GUI
 * state. Both wait while a human gesture holds the interaction lock.
 */
import { useEffect, useRef } from "react";
import { useAppDispatch, useAppStore } from "../../app/hooks";
import { fetchTimeline, seekPlayhead } from "../../features/session/thunks/transportThunks";
import { selectTrackRemote } from "../../features/session/thunks/timelineThunks";
import { setSelectedClip } from "../../features/session/sessionActions";
import { bumpParamsEpoch } from "../../features/session/slices/editPipelineSlice";
import {
    setEditParam,
    setToolMode,
    setVisibleReferenceRootTrackIds,
} from "../../features/session/slices/paramEditorPrefsSlice";
import { setPlayheadSec } from "../../features/session/slices/transportSlice";
import { selectInteractionLockCount } from "../../features/session/selectors/editPipeline";
import {
    selectEditParam,
    selectToolMode,
    selectVisibleReferenceRootTrackIds,
} from "../../features/session/selectors/editorPrefs";
import {
    selectSelectedClipId,
    selectSelectedTrackId,
} from "../../features/session/selectors/selection";
import { selectPlayheadSec } from "../../features/session/selectors/transport";
import type { EditParam, ToolMode } from "../../features/session/sessionTypes";
import { mcpApi } from "../../services/api/mcp";
import { isPluginMode } from "../../services/hostCapabilities";
import { useHostEvent } from "./useHostEvent";

type ViewCommand = {
    request_id: string;
    request: {
        selected_track_id?: string;
        selected_clip_id?: string;
        active_param?: string;
        reference_root_track_ids?: string[];
        tool_mode?: ToolMode;
        focus_start_sec?: number;
        focus_end_sec?: number;
        seek_playhead?: boolean;
    };
};

interface McpSync {
    refresh: () => void;
    handleView: (command: ViewCommand) => void;
}

/** MCP edits use the ordinary backend timeline reducer and parameter refresh path. */
export function useMcpProjectEvents(): void {
    const dispatch = useAppDispatch();
    const store = useAppStore();
    const enabled = !isPluginMode();
    const syncRef = useRef<McpSync | null>(null);

    useEffect(() => {
        if (!enabled) return;
        let disposed = false;
        let dirty = false;
        let running = false;
        let viewChain = Promise.resolve();
        const locked = () => selectInteractionLockCount(store.getState()) > 0;
        async function refresh() {
            dirty = true;
            if (running) return;
            running = true;
            try {
                while (dirty && !disposed) {
                    if (locked()) break;
                    dirty = false;
                    const view = await mcpApi.view();
                    if (disposed || !view.ok) break;
                    if (locked()) {
                        dirty = true;
                        break;
                    }
                    dispatch(fetchTimeline.fulfilled(view.timeline, "mcp-refresh", undefined));
                    dispatch(bumpParamsEpoch());
                    await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
                    if (!disposed) await mcpApi.acknowledgeView(view.revision);
                }
            } catch {
                // Browser/dev pages have no native MCP service. Do not disrupt normal editing.
            } finally {
                running = false;
            }
        }
        async function applyView({ request_id, request }: ViewCommand) {
            if (disposed) return;
            try {
                if (locked()) {
                    await mcpApi.replyView(request_id, { ok: false, code: "VIEW_BUSY" });
                    return;
                }
                if (request.selected_track_id)
                    await dispatch(selectTrackRemote(request.selected_track_id)).unwrap();
                if (request.selected_clip_id) dispatch(setSelectedClip(request.selected_clip_id));
                if (request.active_param) dispatch(setEditParam(request.active_param as EditParam));
                if (request.reference_root_track_ids)
                    dispatch(setVisibleReferenceRootTrackIds(request.reference_root_track_ids));
                if (request.tool_mode) dispatch(setToolMode(request.tool_mode));
                if (request.focus_start_sec !== undefined || request.focus_end_sec !== undefined) {
                    window.dispatchEvent(
                        new CustomEvent("hifi:focusTimelineRange", {
                            detail: {
                                startSec: request.focus_start_sec,
                                endSec: request.focus_end_sec,
                            },
                        }),
                    );
                }
                if (request.seek_playhead && request.focus_start_sec !== undefined) {
                    dispatch(setPlayheadSec(request.focus_start_sec));
                    await dispatch(seekPlayhead(request.focus_start_sec));
                }
                await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
                if (disposed) return;
                const state = store.getState();
                await mcpApi.replyView(request_id, {
                    ok: true,
                    selected_track_id: selectSelectedTrackId(state),
                    selected_clip_id: selectSelectedClipId(state),
                    active_param: selectEditParam(state),
                    reference_root_track_ids: selectVisibleReferenceRootTrackIds(state),
                    tool_mode: selectToolMode(state),
                    playhead_sec: selectPlayheadSec(state),
                    focus_start_sec: request.focus_start_sec ?? null,
                    focus_end_sec: request.focus_end_sec ?? null,
                });
            } catch (error) {
                await mcpApi.replyView(request_id, {
                    ok: false,
                    code: "VIEW_UPDATE_FAILED",
                    message: String(error),
                });
            }
        }
        syncRef.current = {
            refresh: () => void refresh(),
            // View requests run strictly in arrival order.
            handleView: (command) => {
                viewChain = viewChain.then(() => applyView(command)).catch(() => undefined);
            },
        };
        const unsubscribeStore = store.subscribe(() => {
            if (dirty && !running && !disposed && !locked()) void refresh();
        });
        // Initial sync: pick up edits made before this window subscribed.
        void refresh();
        return () => {
            disposed = true;
            syncRef.current = null;
            unsubscribeStore();
        };
    }, [dispatch, store, enabled]);

    useHostEvent("mcp_project_changed", () => syncRef.current?.refresh(), enabled);
    useHostEvent<ViewCommand>(
        "mcp_view_request",
        (event) => syncRef.current?.handleView(event.payload),
        enabled,
    );
}
