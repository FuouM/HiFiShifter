/**
 * Backend `clip_formant_status` → per-clip formant rebuild status in the store.
 */
import { useAppDispatch } from "../../app/hooks";
import { setClipFormantStatus } from "../../features/session/slices/documentSlice";
import { useHostEvent } from "./useHostEvent";

interface ClipFormantStatusPayload {
    clip_id?: string;
    clipId?: string;
    status?: "ready" | "rebuilding" | "failed";
}

export function useClipFormantStatusEvents(): void {
    const dispatch = useAppDispatch();
    useHostEvent<ClipFormantStatusPayload>("clip_formant_status", (event) => {
        const payload = event.payload ?? {};
        const clipId =
            typeof payload.clipId === "string"
                ? payload.clipId
                : typeof payload.clip_id === "string"
                  ? payload.clip_id
                  : "";
        const status = payload.status;
        if (!clipId || !status) return;
        dispatch(setClipFormantStatus({ clipId, status }));
    });
}
