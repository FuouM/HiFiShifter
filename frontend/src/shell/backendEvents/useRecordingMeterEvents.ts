/**
 * Backend `recording-meter` → recording level / elapsed time in the store.
 */
import { useAppDispatch } from "../../app/hooks";
import { updateMeter } from "../../features/recording/recordingSlice";
import type { RecordingMeterPayload } from "../../services/api/recording";
import { useHostEvent } from "./useHostEvent";

/**
 * 监听后端录音电平/计时事件，并同步到 Redux。
 */
export function useRecordingMeterEvents(): void {
    const dispatch = useAppDispatch();
    useHostEvent<RecordingMeterPayload>("recording-meter", (event) => {
        const payload = event.payload;
        if (!payload || typeof payload.elapsedSec !== "number") return;
        dispatch(updateMeter(payload));
    });
}
