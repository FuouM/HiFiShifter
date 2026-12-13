/**
 * Backend `stretch_progress` → status-bar "stretching <clip>" chip
 * (via `appStatusProgressBus`).
 */
import { appStatusProgressBus } from "../../utils/appStatusProgressBus";
import { useHostEvent } from "./useHostEvent";

export function useStretchProgressEvents(): void {
    useHostEvent<{ active?: boolean; clipName?: string | null }>("stretch_progress", (event) => {
        const payload = event?.payload ?? {};
        const active = Boolean(payload?.active);
        const clipName = typeof payload?.clipName === "string" ? payload.clipName : null;
        appStatusProgressBus.setStretching({ active, clipName });
    });
}
