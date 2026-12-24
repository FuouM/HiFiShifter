/** The DSP Worker: the wasm module off the main thread. See `dspProtocol.ts`. */

import wasmUrl from "../../../../backend/hifishifter-dsp-wasm/prebuilt/hifishifter_dsp_wasm.wasm?url";
import { DspModule } from "./dspModule.ts";
import { serveDsp, type DspPort } from "./dspProtocol.ts";

serveDsp(self as unknown as DspPort, async () => {
    const response = await fetch(wasmUrl);
    if (!response.ok) throw new Error(`the DSP module did not load (HTTP ${response.status})`);
    return DspModule.load(await response.arrayBuffer());
});
