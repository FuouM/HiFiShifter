/**
 * The parts of the kernel's serde behaviour that are hand-written in Rust, hand-written here.
 *
 * The generator (`scripts/ts-port/gen_kernel_schema.py`) refuses to run unless every such
 * type is listed in its tables; each entry below names its Rust counterpart. Kernel tests
 * pin the results (`tests/ts_port_serde.rs` -> `tests/fixtures/ts-port/serde-samples.json`).
 */

import type {
    BlockGeometry,
    BlockGeometryWire,
    FlacEncodeOptions,
    MidiPreviewSettings,
    Mp3BitrateMode,
    ParamBlockEditSet,
    ParamBlockEditSetWire,
    PitchSourceOptions,
    PitchSourceState,
    SynthConfig,
    UserParamBlock,
    UserParamBlockWire,
} from "./kernelSchema.gen.ts";
import { SETTINGS_DEFAULTS } from "./settingsDefaults.ts";

/** `PitchSourceOptions::default()` (midi_take.rs). */
export function defaultPitchSourceOptions(): PitchSourceOptions {
    return { channels: 0xffff, flatten: "Highest", fill_gaps: false };
}

/** Hand-written `impl Default` values, by type name. */
export const MANUAL_DEFAULTS: Record<string, () => unknown> = {
    /** `MidiPreviewSettings::default()` (midi_take.rs). */
    MidiPreviewSettings: (): MidiPreviewSettings => ({
        enabled: true,
        gain_db: -12,
        timbre: "SoftSine",
        polyphony: 32,
        channels: 0xffff,
    }),
    /** `PitchSourceOptions::default()` (midi_take.rs). */
    PitchSourceOptions: (): PitchSourceOptions => defaultPitchSourceOptions(),
    /** `ParamBlockEditSet::default()` (param_blocks/types.rs). */
    ParamBlockEditSet: (): ParamBlockEditSet => ({ schema_version: 2, revision: 0, blocks: [] }),
    /** `FlacEncodeOptions::default()` (encode/mod.rs). */
    FlacEncodeOptions: (): FlacEncodeOptions => ({ bit_depth: "I24", compression_level: 5 }),
    /** `Mp3BitrateMode::default()` (encode/mod.rs). */
    Mp3BitrateMode: (): Mp3BitrateMode => ({ variant: "Vbr", quality_index: 2 }),
    ...SETTINGS_DEFAULTS,
};

function sameOptions(a: PitchSourceOptions, b: PitchSourceOptions): boolean {
    return a.channels === b.channels && a.flatten === b.flatten && a.fill_gaps === b.fill_gaps;
}

/** `skip_serializing_if` predicates, by the name the generator maps them to. */
export const SKIP_PREDICATES: Record<string, (value: never) => boolean> = {
    isNone: (v: unknown) => v === null || v === undefined,
    isEmptyArray: (v: unknown[]) => v.length === 0,
    isEmptyString: (v: string) => v.length === 0,
    isEmptyMap: (v: Record<string, unknown>) => Object.keys(v).length === 0,
    isEmptySet: (v: Set<unknown>) => v.size === 0,
    isFalse: (v: boolean) => !v,
    /** `is_default_frame_period` (state/model/defaults.rs). */
    isDefaultFramePeriod: (v: number) => v === 5,
    /** `SynthConfig::is_default` (project/format.rs). */
    isDefaultSynthConfig: (v: SynthConfig) =>
        v.default_pipeline === null &&
        v.stretch_algorithm_override === null &&
        v.hifigan_mel_stretch_override === null,
    /** `PitchSourceState::is_default` (midi_take.rs). */
    isDefaultPitchSourceState: (v: PitchSourceState) =>
        !v.enabled && sameOptions(v.options, defaultPitchSourceOptions()),
    /** `PitchSourceTarget::is_own` (midi_take.rs). */
    isOwnPitchTarget: (v: unknown) => v === "Own",
    /** `ParamBlockEditSet::is_empty` (param_blocks/types.rs). */
    isEmptyParamBlockEditSet: (v: ParamBlockEditSet) => v.blocks.length === 0,
};

/**
 * Hand-written `Deserialize` impls. Each receives the raw wire value and a `decode` callback
 * for the generated types it is built from.
 */
export const MANUAL_DECODERS: Record<
    string,
    (
        wire: unknown,
        decode: (type: string, wire: unknown, path: string) => unknown,
        path: string,
    ) => unknown
> = {
    /**
     * `impl Deserialize for PitchSourceState` (midi_take.rs): untagged, first
     * `{ enabled, options? }`, else the legacy form, plain `PitchSourceOptions`, which meant
     * "enabled".
     */
    PitchSourceState: (wire, decode, path): PitchSourceState => {
        if (typeof wire === "object" && wire !== null && !Array.isArray(wire)) {
            const obj = wire as Record<string, unknown>;
            if (typeof obj.enabled === "boolean") {
                return {
                    enabled: obj.enabled,
                    options:
                        obj.options === undefined
                            ? defaultPitchSourceOptions()
                            : (decode(
                                  "PitchSourceOptions",
                                  obj.options,
                                  `${path}.options`,
                              ) as PitchSourceOptions),
                };
            }
        }
        return {
            enabled: true,
            options: decode("PitchSourceOptions", wire, path) as PitchSourceOptions,
        };
    },
};

/** `From<Wire>` conversions of types deserialized `from = "Wire"`. */
export const FROM_WIRE: Record<string, (wire: never) => unknown> = {
    /** `From<ParamBlockEditSetWire> for ParamBlockEditSet`: versions 1 and 0 normalize to 2. */
    ParamBlockEditSet: (w: ParamBlockEditSetWire): ParamBlockEditSet => ({
        schema_version: 2,
        revision: w.revision,
        blocks: w.blocks.map(userParamBlockFromWire),
    }),
    UserParamBlock: (w: UserParamBlockWire): UserParamBlock => userParamBlockFromWire(w),
};

/** `From<UserParamBlockWire> for UserParamBlock`: `grouped_from` (2+) becomes a group. */
function userParamBlockFromWire(w: UserParamBlockWire): UserParamBlock {
    const geometry: BlockGeometry =
        w.grouped_from !== null && w.grouped_from.length >= 2
            ? { variant: "Group", children: w.grouped_from.map(userParamBlockFromWire) }
            : geometryFromWire(w.geometry);
    return {
        id: w.id,
        geometry,
        deleted: w.deleted,
        manual: w.manual,
        value: w.value,
        transition_out_sec: w.transition_out_sec,
        created_seq: w.created_seq,
        base_cover: w.base_cover,
    };
}

/** `From<BlockGeometryWire> for BlockGeometry`. */
function geometryFromWire(g: BlockGeometryWire): BlockGeometry {
    switch (g.variant) {
        case "Take":
            return { variant: "Take", members: g.members };
        case "Root":
            return { variant: "Root", span: g.span };
        case "Group":
            return { variant: "Group", children: g.children.map(userParamBlockFromWire) };
    }
}
