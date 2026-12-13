/** User presets: custom scales and vibrato presets. Every read of these session fields goes through here. */
import type { SessionRoot } from "./sessionRoot";

export const selectCustomScalePresets = (state: SessionRoot) => state.session.customScalePresets;
export const selectVibratoPresets = (state: SessionRoot) => state.session.vibratoPresets;
export const selectActiveVibratoPresetId = (state: SessionRoot) =>
    state.session.activeVibratoPresetId;
export const selectDisabledVibratoPresetIds = (state: SessionRoot) =>
    state.session.disabledVibratoPresetIds;
export const selectBuiltinVibratoPresetOrder = (state: SessionRoot) =>
    state.session.builtinVibratoPresetOrder;
export const selectVibratoBaseline = (state: SessionRoot) => state.session.vibratoBaseline;
