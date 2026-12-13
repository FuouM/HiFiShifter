/**
 * Backend `clip_pitch_data` → per-clip MIDI curve in the session store.
 */
import { useAppDispatch } from "../../app/hooks";
import { setClipPitchData } from "../../features/session/sessionActions";
import { useHostEvent } from "./useHostEvent";

/**
 * 后端 `clip_pitch_data` 事件的 payload 结构，
 * 与 Rust 侧 `ClipPitchDataPayload` 对应。
 */
interface ClipPitchDataPayload {
    clip_id: string;
    curve_start_sec: number;
    midi_curve: number[];
    frame_period_ms: number;
}

/**
 * 监听后端推送的 `clip_pitch_data` 事件，将 per-clip MIDI 曲线存入 Redux store。
 *
 * 应在应用顶层（App.tsx）挂载一次。
 */
export function useClipPitchDataEvents(): void {
    const dispatch = useAppDispatch();
    useHostEvent<ClipPitchDataPayload>("clip_pitch_data", (event) => {
        const p = event.payload;
        if (!p?.clip_id || !Array.isArray(p.midi_curve)) return;
        dispatch(
            setClipPitchData({
                clipId: p.clip_id,
                curveStartSec: Number(p.curve_start_sec ?? 0),
                midiCurve: p.midi_curve as number[],
                framePeriodMs: Number(p.frame_period_ms ?? 5),
            }),
        );
    });
}
