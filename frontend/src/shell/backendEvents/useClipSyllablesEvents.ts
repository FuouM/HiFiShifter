/**
 * Backend `clip_syllables_updated` → per-clip syllable analysis in the store.
 * Mounted once in the main App/plugin shell; detached windows receive the
 * resulting session action through detachBridge (avoiding duplicate dispatch).
 */
import { useAppDispatch } from "../../app/hooks";
import { applyClipSyllableAnalysis } from "../../features/session/sessionActions";
import { useHostEvent } from "./useHostEvent";

export function useClipSyllablesEvents(): void {
    const dispatch = useAppDispatch();
    useHostEvent<Parameters<typeof applyClipSyllableAnalysis>[0]>(
        "clip_syllables_updated",
        (event) => {
            dispatch(applyClipSyllableAnalysis(event.payload));
        },
    );
}
