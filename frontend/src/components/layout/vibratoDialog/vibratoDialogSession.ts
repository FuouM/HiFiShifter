import { createFieldBundleSelector } from "../../../features/session/selectors/sessionRoot";
import { selectPenInput } from "../../../features/session/selectors/editorPrefs";
import {
    selectActiveVibratoPresetId,
    selectBuiltinVibratoPresetOrder,
    selectDisabledVibratoPresetIds,
    selectVibratoBaseline,
    selectVibratoPresets,
} from "../../../features/session/selectors/presets";

/** The session fields the vibrato dialog reads. */
export const selectVibratoDialogSession = createFieldBundleSelector({
    activeVibratoPresetId: selectActiveVibratoPresetId,
    builtinVibratoPresetOrder: selectBuiltinVibratoPresetOrder,
    disabledVibratoPresetIds: selectDisabledVibratoPresetIds,
    penInput: selectPenInput,
    vibratoBaseline: selectVibratoBaseline,
    vibratoPresets: selectVibratoPresets,
});
