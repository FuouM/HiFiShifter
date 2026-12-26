/**
 * The neural models of the DSP module. The module prepares their inputs and uses their outputs;
 * the host runs them (`onnxClient.ts`).
 */

/** FCPE finds the pitch, NSF-HiFiGAN sings. The names are those of the kernel's `host_inference`. */
export type ModelName = "fcpe" | "nsf_hifigan";

export const MODEL_NAMES: readonly ModelName[] = ["fcpe", "nsf_hifigan"];

/** What the DSP module knows about a model. */
export interface HostModel {
    name: ModelName;
    /** Tells two versions of the model apart. */
    identity: string;
    /** Its `config.json`; empty for FCPE. */
    config: string;
}

export interface ModelTensor {
    dims: number[];
    data: Float32Array;
}
export type ModelOutput = ModelTensor;

/** One run of a model, wanted by the DSP module. */
export interface ModelRequest {
    model: ModelName;
    inputs: (ModelTensor & { name: string })[];
}

/** Runs models for a `DspClient`. */
export interface ModelRunner {
    /** The models there are. */
    available(): Promise<HostModel[]>;
    run(request: ModelRequest): Promise<ModelOutput>;
}
