/**
 * MCP (agent) bridge: `mcp_project_changed` reloads the
 * timeline through the ordinary backend reducer and parameter refresh path;
 * `mcp_view_request` applies a requested view and replies with the live GUI
 * state. Both wait while a human gesture holds the interaction lock. The plug-in
 * only serves view requests: its host event path already refreshes the timeline.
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
import { selectProject } from "../../features/session/selectors/document";
import {
    selectInteractionLockCount,
    selectTimelineRevision,
} from "../../features/session/selectors/editPipeline";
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

/** Total time one view request may take before the backend gets a timeout reply. */
const VIEW_REPLY_TIMEOUT_MS = 2500;

/** Wait one animation frame, but never hang in a hidden window or test env. */
function nextFrame(): Promise<void> {
    return new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, 200);
        requestAnimationFrame(() => {
            clearTimeout(timer);
            resolve();
        });
    });
}

/** MCP edits use the ordinary backend timeline reducer and parameter refresh path. */
export function useMcpProjectEvents(): void {
    const dispatch = useAppDispatch();
    const store = useAppStore();
    const pluginMode = isPluginMode();
    const syncRef = useRef<McpSync | null>(null);

    useEffect(() => {
        let disposed = false;
        let dirty = false;
        let running = false;
        let viewChain = Promise.resolve();
        const locked = () => selectInteractionLockCount(store.getState()) > 0;
        const projectSignature = () => {
            const project = selectProject(store.getState());
            return `${project?.path ?? ""}\u0000${project?.name ?? ""}`;
        };
        let observedProject = projectSignature();
        let observedTimelineRevision = selectTimelineRevision(store.getState());
        async function refresh() {
            // The App-only view/acknowledge path refreshes a backend-owned timeline; in the
            // plug-in the ordinary host event path already does that.
            if (pluginMode) return;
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
                    await nextFrame();
                    if (!disposed) await mcpApi.acknowledgeView(view.revision);
                }
            } catch {
                // Browser/dev pages have no native MCP service. Do not disrupt normal editing.
            } finally {
                running = false;
            }
        }
        async function applyView(
            request: ViewCommand["request"],
            reply: (result: Record<string, unknown>) => Promise<void>,
        ) {
            if (disposed) return;
            try {
                if (locked()) {
                    await reply({ ok: false, code: "VIEW_BUSY" });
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
                await nextFrame();
                if (disposed) return;
                const state = store.getState();
                await reply({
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
                await reply({
                    ok: false,
                    code: "VIEW_UPDATE_FAILED",
                    message: String(error),
                });
            }
        }
        /** Every request gets exactly one reply, so a stuck one cannot block the queue. */
        async function serveView({ request_id, request }: ViewCommand) {
            if (disposed) return;
            let replied = false;
            const reply = async (result: Record<string, unknown>) => {
                if (replied) return;
                replied = true;
                try {
                    await mcpApi.replyView(request_id, result);
                } catch {
                    // The request may already be gone; nothing else to do.
                }
            };
            let timer: ReturnType<typeof setTimeout> | undefined;
            const timedOut = await Promise.race([
                applyView(request, reply).then(() => false),
                new Promise<boolean>((resolve) => {
                    timer = setTimeout(() => resolve(true), VIEW_REPLY_TIMEOUT_MS);
                }),
            ]);
            clearTimeout(timer);
            if (timedOut) {
                await reply({
                    ok: false,
                    code: "VIEW_TIMEOUT",
                    message: "The editor did not acknowledge the request in time",
                });
            }
        }
        syncRef.current = {
            refresh: () => void refresh(),
            // View requests run strictly in arrival order.
            handleView: (command) => {
                viewChain = viewChain.then(() => serveView(command)).catch(() => undefined);
            },
        };
        const unsubscribeStore = store.subscribe(() => {
            // Project load and background timeline refreshes (e.g. the channel scan folding
            // takes) change the timeline without an MCP event. Re-acknowledge so
            // hfs_wait_ready(gui_view) does not stay pending.
            const nextProject = projectSignature();
            const nextTimelineRevision = selectTimelineRevision(store.getState());
            if (
                nextProject !== observedProject ||
                nextTimelineRevision !== observedTimelineRevision
            ) {
                observedProject = nextProject;
                observedTimelineRevision = nextTimelineRevision;
                dirty = true;
            }
            if (dirty && !running && !disposed && !locked()) void refresh();
        });
        // Initial sync: pick up edits made before this window subscribed.
        void refresh();
        return () => {
            disposed = true;
            syncRef.current = null;
            unsubscribeStore();
        };
    }, [dispatch, store, pluginMode]);

    useHostEvent("mcp_project_changed", () => syncRef.current?.refresh());
    useHostEvent<ViewCommand>("mcp_view_request", (event) =>
        syncRef.current?.handleView(event.payload),
    );
}
