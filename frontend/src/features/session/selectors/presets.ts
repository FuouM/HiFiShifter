/** User presets: custom scales and vibrato presets. Every read of these session fields goes through here. */
import type { SessionRoot } from "./sessionRoot";

export const selectCustomScalePresets = (state: SessionRoot) => state.presets.customScalePresets;
export const selectVibratoPresets = (state: SessionRoot) => state.presets.vibratoPresets;
export const selectActiveVibratoPresetId = (state: SessionRoot) =>
    state.presets.activeVibratoPresetId;
export const selectDisabledVibratoPresetIds = (state: SessionRoot) =>
    state.presets.disabledVibratoPresetIds;
export const selectBuiltinVibratoPresetOrder = (state: SessionRoot) =>
    state.presets.builtinVibratoPresetOrder;
export const selectVibratoBaseline = (state: SessionRoot) => state.presets.vibratoBaseline;
