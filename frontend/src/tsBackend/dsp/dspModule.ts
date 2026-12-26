/**
 * The kernel's DSP compiled to WebAssembly (`backend/hifishifter-dsp-wasm`), with typed calls
 * in place of its C ABI. Calls are synchronous and can take seconds: run an instance in a
 * Worker. One instance holds one set of stored sources.
 */

import type { OutputSpec, TimelineState } from "../serde/kernelSchema.gen.ts";
import { encode } from "../serde/codec.ts";
import { ser, toJsonText } from "../serde/ser.ts";
import type { HostModel, ModelName, ModelOutput, ModelRequest } from "./models.ts";
import { createWasiShim, MEDIA_DIR } from "./wasiShim.ts";

/** `ABI_VERSION` of the module this file is written for. */
const ABI_VERSION = 3;

interface DspExports {
    memory: WebAssembly.Memory;
    hfs_abi_version(): number;
    hfs_alloc_f32(len: number): number;
    hfs_free_f32(ptr: number, len: number): void;
    hfs_alloc_u8(len: number): number;
    hfs_free_u8(ptr: number, len: number): void;
    hfs_result_len(): number;
    hfs_error_ptr(): number;
    hfs_error_len(): number;
    hfs_world_f0(samples: number, len: number, sampleRate: number, framePeriodMs: number): number;
    hfs_world_shift(
        samples: number,
        len: number,
        sampleRate: number,
        framePeriodMs: number,
        sourceMidi: number,
        targetMidi: number,
        frames: number,
    ): number;
    hfs_stretch_offline(
        samples: number,
        len: number,
        channels: number,
        sampleRate: number,
        timeRatio: number,
    ): number;
    hfs_source_set(
        id: number,
        idLen: number,
        sampleRate: number,
        channels: number,
        samples: number,
        len: number,
    ): number;
    hfs_source_decode(id: number, idLen: number, path: number, pathLen: number): number;
    hfs_source_remove(id: number, idLen: number): number;
    hfs_mixdown(request: number, len: number): number;
    hfs_mixdown_unpitched_clips(): number;
    hfs_export(
        request: number,
        requestLen: number,
        output: number,
        outputLen: number,
        path: number,
        pathLen: number,
    ): number;
    hfs_analyze(id: number, idLen: number, framePeriodMs: number): number;
    hfs_analyze_level_frames(): number;
    hfs_model_enable(
        name: number,
        nameLen: number,
        identity: number,
        identityLen: number,
        config: number,
        configLen: number,
    ): number;
    hfs_model_requests(): number;
    hfs_model_request(index: number): number;
    hfs_text_ptr(): number;
    hfs_text_len(): number;
    hfs_model_output(dims: number, dimsLen: number, data: number, len: number): number;
    hfs_model_reset(): void;
}

/** Decoded audio: interleaved, one or two channels. */
export interface Pcm {
    sampleRate: number;
    channels: number;
    samples: Float32Array;
}

export interface MixdownOptions {
    sampleRate: number;
    /** Default 0. */
    startSec?: number;
    /** Default: the end of the project. */
    endSec?: number;
    /** Default true. */
    applyPitchEdit?: boolean;
    /**
     * Default `signalsmith`. The module has no SoundTouch: a project set to it needs the
     * caller's decision, so asking for it is an error.
     */
    stretch?: "signalsmith" | "linear" | "soundtouch";
    /** Default true: NSF-HiFiGAN stretches the clips it sings itself. */
    hifiganMelStretch?: boolean;
    /** Adds the audition of MIDI takes, for playback. Default false. */
    midiPreview?: boolean;
}

export interface Mixdown {
    /** Interleaved stereo at `MixdownOptions.sampleRate`. */
    samples: Float32Array;
    /**
     * Clips whose pitch edit is not in the mix, because their root has no analysed pitch
     * (`pitch_orig`) yet.
     */
    unpitchedClips: number;
}

/** The analysis of a whole source, one value per frame. */
export interface Analysis {
    /** Linear, 1 = full scale. */
    level: Float32Array;
    /** MIDI pitch, 0 = unvoiced. Empty without the FCPE model. */
    midi: Float32Array;
}

/** A failed DSP call, with the kernel's message. */
export class DspError extends Error {
    constructor(message: string) {
        super(message);
        this.name = "DspError";
    }
}

/** What the module calls while it works. */
interface HostCalls {
    progress(fraction: number): void;
}

export class DspModule {
    private readonly dsp: DspExports;
    private readonly files: Map<string, Uint8Array>;
    private readonly host: HostCalls;

    private constructor(
        instance: WebAssembly.Instance,
        files: Map<string, Uint8Array>,
        host: HostCalls,
    ) {
        this.files = files;
        this.host = host;
        this.dsp = instance.exports as unknown as DspExports;
        const abi = this.dsp.hfs_abi_version();
        if (abi !== ABI_VERSION)
            throw new DspError(`the DSP module has ABI ${abi}, expected ${ABI_VERSION}`);
    }

    /** `source`: the bytes of the module, or the compiled module (one for several Workers). */
    static async load(
        source: BufferSource | WebAssembly.Module,
        log?: (line: string) => void,
    ): Promise<DspModule> {
        const module =
            source instanceof WebAssembly.Module ? source : await WebAssembly.compile(source);
        const wasi = createWasiShim(log);
        const host: HostCalls = { progress: () => {} };
        const instance = await WebAssembly.instantiate(module, {
            ...wasi.imports,
            hifishifter: { progress: (fraction: number) => host.progress(fraction) },
        });
        wasi.start(instance);
        return new DspModule(instance, wasi.files, host);
    }

    /** WORLD Harvest f0 of mono audio, in Hz per frame (0 = unvoiced). */
    worldF0(samples: Float32Array, sampleRate: number, framePeriodMs: number): Float32Array {
        return this.withF32([samples], ([ptr]) =>
            this.take(this.dsp.hfs_world_f0(ptr, samples.length, sampleRate, framePeriodMs)),
        );
    }

    /**
     * WORLD pitch shift of mono audio. The curves are absolute MIDI pitches per frame: a source
     * of 0 leaves the audio as it is, a target of 0 keeps the source pitch.
     */
    worldShift(
        samples: Float32Array,
        sampleRate: number,
        framePeriodMs: number,
        sourceMidi: Float32Array,
        targetMidi: Float32Array,
    ): Float32Array {
        if (sourceMidi.length !== targetMidi.length)
            throw new DspError("the source and target curves differ in length");
        return this.withF32([samples, sourceMidi, targetMidi], ([ptr, source, target]) =>
            this.take(
                this.dsp.hfs_world_shift(
                    ptr,
                    samples.length,
                    sampleRate,
                    framePeriodMs,
                    source,
                    target,
                    sourceMidi.length,
                ),
            ),
        );
    }

    /** Offline Signalsmith stretch: `timeRatio` times as long, at the same pitch. */
    stretch(pcm: Pcm, timeRatio: number): Float32Array {
        const { samples, channels, sampleRate } = pcm;
        return this.withF32([samples], ([ptr]) =>
            this.take(
                this.dsp.hfs_stretch_offline(ptr, samples.length, channels, sampleRate, timeRatio),
            ),
        );
    }

    /** Stores the decoded audio of a source (`source_path`) for `mixdown`; replaces an old one. */
    setSource(id: string, pcm: Pcm): void {
        this.withText(id, (idPtr, idLen) =>
            this.withF32([pcm.samples], ([ptr]) => {
                const stored = this.dsp.hfs_source_set(
                    idPtr,
                    idLen,
                    pcm.sampleRate,
                    pcm.channels,
                    ptr,
                    pcm.samples.length,
                );
                if (stored === 0) throw this.error();
            }),
        );
    }

    /**
     * Decodes a media file as the kernel does and stores its audio for `mixdown`. `extension`
     * (`wav`, `flac`, ...) is a hint for the format. AAC and Opus are not in the module: decode
     * those with the browser and use `setSource`.
     */
    setSourceFile(id: string, bytes: Uint8Array, extension: string): void {
        const name = extension === "" ? "source" : `source.${extension}`;
        this.files.set(name, bytes);
        try {
            this.withText(id, (idPtr, idLen) =>
                this.withText(`${MEDIA_DIR}/${name}`, (path, pathLen) => {
                    if (this.dsp.hfs_source_decode(idPtr, idLen, path, pathLen) === 0)
                        throw this.error();
                }),
            );
        } finally {
            this.files.delete(name);
        }
    }

    /** Drops a stored source; `false` when there was none. */
    removeSource(id: string): boolean {
        return this.withText(id, (ptr, len) => this.dsp.hfs_source_remove(ptr, len) !== 0);
    }

    /**
     * `render_mixdown_with_pcm`: the offline mix of the timeline. Every source of an audible
     * clip must be stored first.
     */
    mixdown(tl: TimelineState, options: MixdownOptions): Mixdown {
        return this.mixdownJson(mixdownRequest(tl, options));
    }

    /** `mixdown` with the request as JSON text (`MixdownRequest` of the wasm crate). */
    mixdownJson(request: string): Mixdown {
        return this.withText(request, (ptr, len) => {
            const samples = this.take(this.dsp.hfs_mixdown(ptr, len));
            return { samples, unpitchedClips: this.dsp.hfs_mixdown_unpitched_clips() };
        });
    }

    /**
     * `render_mixdown_to_file`: the mix as an audio file in the format of `output` (`OutputSpec`
     * as JSON). `onProgress` gets the done fraction while the call runs.
     */
    exportJson(
        request: string,
        output: string,
        onProgress: (fraction: number) => void = () => {},
    ): Uint8Array {
        const name = "export";
        this.host.progress = onProgress;
        try {
            this.withText(request, (requestPtr, requestLen) =>
                this.withText(output, (outputPtr, outputLen) =>
                    this.withText(`${MEDIA_DIR}/${name}`, (path, pathLen) => {
                        const written = this.dsp.hfs_export(
                            requestPtr,
                            requestLen,
                            outputPtr,
                            outputLen,
                            path,
                            pathLen,
                        );
                        if (written === 0) throw this.error();
                    }),
                ),
            );
            return this.files.get(name)!;
        } finally {
            this.host.progress = () => {};
            this.files.delete(name);
        }
    }

    /** Pitch and level of a stored source, as the app analyses a media file. */
    analyze(id: string, framePeriodMs: number): Analysis {
        return this.withText(id, (ptr, len) => {
            const values = this.take(this.dsp.hfs_analyze(ptr, len, framePeriodMs));
            const frames = this.dsp.hfs_analyze_level_frames();
            return { level: values.slice(0, frames), midi: values.slice(frames) };
        });
    }

    // ── Models the host runs ─────────────────────────────────────────────────────────────
    //
    // The module can't wait for a model. A call that needs one ends with `modelRequests()`, and
    // its result is worthless: run them, hand in the outputs and repeat the call until it
    // leaves no request. Then `resetModels()`.

    /** From now on calls ask for runs of this model instead of doing without it. */
    enableModel({ name, identity, config }: HostModel): void {
        this.withText(name, (...nameArgs) =>
            this.withText(identity, (...identityArgs) =>
                this.withText(config, (...configArgs) => {
                    const done = this.dsp.hfs_model_enable(
                        ...nameArgs,
                        ...identityArgs,
                        ...configArgs,
                    );
                    if (done === 0) throw this.error();
                }),
            ),
        );
    }

    /** The runs the last call waits for. */
    modelRequests(): ModelRequest[] {
        return Array.from({ length: this.dsp.hfs_model_requests() }, (_, index) => {
            const values = this.take(this.dsp.hfs_model_request(index));
            const { memory, hfs_text_ptr, hfs_text_len } = this.dsp;
            const text = new Uint8Array(memory.buffer, hfs_text_ptr(), hfs_text_len());
            const { model, inputs } = JSON.parse(new TextDecoder().decode(text)) as {
                model: ModelName;
                inputs: { name: string; dims: number[] }[];
            };
            let at = 0;
            return {
                model,
                inputs: inputs.map(({ name, dims }) => {
                    const len = dims.reduce((a, b) => a * b, 1);
                    return { name, dims, data: values.slice(at, (at += len)) };
                }),
            };
        });
    }

    /** Hands in the outputs of all `modelRequests()`, in their order. */
    supplyModelOutputs(outputs: readonly ModelOutput[]): void {
        for (const { dims, data } of outputs)
            this.withText(JSON.stringify(dims), (dimsPtr, dimsLen) =>
                this.withF32([data], ([ptr]) => {
                    const taken = this.dsp.hfs_model_output(dimsPtr, dimsLen, ptr, data.length);
                    if (taken === 0) throw this.error();
                }),
            );
    }

    /** Forgets open requests and outputs: the call is done, or given up. */
    resetModels(): void {
        this.dsp.hfs_model_reset();
    }

    private error(): DspError {
        const { memory, hfs_error_ptr, hfs_error_len } = this.dsp;
        const bytes = new Uint8Array(memory.buffer, hfs_error_ptr(), hfs_error_len());
        return new DspError(new TextDecoder().decode(bytes));
    }

    /** Copies a result out of the module's memory and frees it. */
    private take(ptr: number): Float32Array {
        if (ptr === 0) throw this.error();
        const len = this.dsp.hfs_result_len();
        const result = new Float32Array(this.dsp.memory.buffer, ptr, len).slice();
        this.dsp.hfs_free_f32(ptr, len);
        return result;
    }

    private withF32<T>(inputs: Float32Array[], run: (ptrs: number[]) => T): T {
        const ptrs: number[] = [];
        try {
            for (const input of inputs) {
                const ptr = this.dsp.hfs_alloc_f32(input.length);
                ptrs.push(ptr);
                // The view comes after the allocation: growing the memory detaches older ones.
                new Float32Array(this.dsp.memory.buffer, ptr, input.length).set(input);
            }
            return run(ptrs);
        } finally {
            ptrs.forEach((ptr, i) => this.dsp.hfs_free_f32(ptr, inputs[i].length));
        }
    }

    private withText<T>(text: string, run: (ptr: number, len: number) => T): T {
        const bytes = new TextEncoder().encode(text);
        const ptr = this.dsp.hfs_alloc_u8(bytes.length);
        try {
            new Uint8Array(this.dsp.memory.buffer, ptr, bytes.length).set(bytes);
            return run(ptr, bytes.length);
        } finally {
            this.dsp.hfs_free_u8(ptr, bytes.length);
        }
    }
}

/** `MixdownRequest` of the wasm crate as JSON. */
export function mixdownRequest(tl: TimelineState, options: MixdownOptions): string {
    // Runtime state that serde skips: the module gets it beside the timeline.
    const adjusted = Object.entries(tl.params_by_root_track)
        .filter(([, params]) => params.has_pitch_adjustment_active)
        .map(([root]) => root);
    return toJsonText(
        ser.map([
            ["timeline", encode("TimelineState", tl)],
            ["sampleRate", ser.int(options.sampleRate)],
            ["startSec", ser.f64(options.startSec ?? 0)],
            ["endSec", options.endSec === undefined ? null : ser.f64(options.endSec)],
            ["applyPitchEdit", options.applyPitchEdit ?? true],
            ["stretch", options.stretch ?? "signalsmith"],
            ["hifiganMelStretch", options.hifiganMelStretch ?? true],
            ["pitchAdjustedRoots", adjusted],
            ["midiPreview", options.midiPreview ?? false],
        ]),
    );
}

/** The kernel's `OutputSpec` as JSON. */
export function outputJson(output: OutputSpec): string {
    return toJsonText(encode("OutputSpec", output));
}
