// Smoke test of the wasm DSP module against the native reference.
//
// Loads backend/target/wasm32-wasip1/<profile>/hifishifter_dsp_wasm.wasm under Node's WASI,
// runs the inputs pinned in backend/hifishifter-dsp-wasm/tests/fixtures/dsp-reference.json
// and compares: WORLD f0 bit for bit, the WORLD pitch shift within
// a tolerance, the Signalsmith stretch by length and RMS.
//
// Usage: node scripts/wasm/smoke-dsp-wasm.mjs [path/to/module.wasm]
// (for the committed module: backend/hifishifter-dsp-wasm/prebuilt/hifishifter_dsp_wasm.wasm)
// Build the module first with scripts/wasm/build-dsp-wasm.sh.

import { readFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { WASI } from "node:wasi";

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
const wasmPath =
    process.argv[2] ??
    resolve(repoRoot, "backend/target/wasm32-wasip1/release/hifishifter_dsp_wasm.wasm");
const reference = JSON.parse(
    await readFile(
        resolve(repoRoot, "backend/hifishifter-dsp-wasm/tests/fixtures/dsp-reference.json"),
        "utf8",
    ),
);

const wasi = new WASI({ version: "preview1", args: [], env: {} });
const module = await WebAssembly.compile(await readFile(wasmPath));
const instance = await WebAssembly.instantiate(module, {
    ...wasi.getImportObject(),
    hifishifter: { progress() {} },
});
wasi.initialize(instance);
const dsp = instance.exports;

const EXPECTED_ABI = 2;
if (dsp.hfs_abi_version() !== EXPECTED_ABI) {
    throw new Error(`ABI ${dsp.hfs_abi_version()}, expected ${EXPECTED_ABI}`);
}

function callF32(input, run) {
    const ptr = dsp.hfs_alloc_f32(input.length);
    new Float32Array(dsp.memory.buffer, ptr, input.length).set(input);
    const out = run(ptr, input.length);
    dsp.hfs_free_f32(ptr, input.length);
    if (out === 0) {
        const msg = new TextDecoder().decode(
            new Uint8Array(dsp.memory.buffer, dsp.hfs_error_ptr(), dsp.hfs_error_len()),
        );
        throw new Error(msg);
    }
    const len = dsp.hfs_result_len();
    const result = new Float32Array(dsp.memory.buffer, out, len).slice();
    dsp.hfs_free_f32(out, len);
    return result;
}

// Same construction as `sine()` in tests/reference.rs, in f32 arithmetic.
const { sampleRate, freqHz, amplitude, frames } = reference.input;
const f = Math.fround;
const input = new Float32Array(frames);
for (let i = 0; i < frames; i++) {
    const phase = f(f(f(f(2 * f(Math.PI)) * f(freqHz)) * f(i)) / f(sampleRate));
    input[i] = f(f(Math.sin(phase)) * f(amplitude));
}

let failures = 0;
const check = (ok, label) => {
    console.log(`${ok ? "ok  " : "FAIL"} ${label}`);
    if (!ok) failures++;
};

const t0 = performance.now();
const f0 = callF32(input, (p, n) =>
    dsp.hfs_world_f0(p, n, sampleRate, reference.worldF0.framePeriodMs),
);
const t1 = performance.now();
const expectedF0 = reference.worldF0.f0;
const mismatch = expectedF0.findIndex((v, i) => f(v) !== f0[i]);
check(
    f0.length === expectedF0.length && mismatch === -1,
    `WORLD f0: ${f0.length} frames, bit-identical to native` +
        (mismatch >= 0 ? ` (first difference at frame ${mismatch})` : "") +
        ` (${(t1 - t0).toFixed(0)} ms)`,
);

const shift = reference.worldShift;
const shifted = callF32(input, (p, n) => {
    const curves = [shift.sourceMidi, shift.targetMidi].map((values) => {
        const ptr = dsp.hfs_alloc_f32(values.length);
        new Float32Array(dsp.memory.buffer, ptr, values.length).set(values);
        return ptr;
    });
    const frames = shift.sourceMidi.length;
    const out = dsp.hfs_world_shift(p, n, sampleRate, shift.framePeriodMs, ...curves, frames);
    for (const ptr of curves) dsp.hfs_free_f32(ptr, frames);
    return out;
});
const tShift = performance.now();
const shiftError = Math.max(
    ...shift.samples.map((v, i) => Math.abs(v - shifted[i * shift.sampleStep])),
);
check(
    shifted.length === shift.outputLen && shiftError <= shift.sampleTolerance,
    `WORLD shift: ${shifted.length} samples, largest difference ${shiftError.toExponential(1)} ` +
        `over ${shift.samples.length} compared` +
        ` (${(tShift - t1).toFixed(0)} ms)`,
);

const stretched = callF32(input, (p, n) =>
    dsp.hfs_stretch_offline(p, n, 1, sampleRate, reference.stretch.timeRatio),
);
const t2 = performance.now();
const rms = Math.sqrt(stretched.reduce((s, v) => s + v * v, 0) / Math.max(1, stretched.length));
check(
    stretched.length === reference.stretch.outputLen &&
        Math.abs(rms - reference.stretch.rms) <= reference.stretch.rmsTolerance,
    `Signalsmith stretch: ${stretched.length} samples, RMS ${rms.toFixed(6)} ` +
        `(native ${reference.stretch.rms.toFixed(6)}) (${(t2 - tShift).toFixed(0)} ms)`,
);

process.exit(failures === 0 ? 0 : 1);
