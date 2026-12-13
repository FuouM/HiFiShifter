import { test } from "vitest";

import { bumpParamsEpoch } from "./slices/editPipelineSlice";
import { reduceSession } from "../../test/sessionFixture";

test("features/session/sessionSlice.paramsEpoch.test.ts scripted checks", async () => {
    function assertEqual(actual: unknown, expected: unknown, label: string): void {
        const actualJson = JSON.stringify(actual);
        const expectedJson = JSON.stringify(expected);
        if (actualJson !== expectedJson) {
            throw new Error(`${label}: expected ${expectedJson}, received ${actualJson}`);
        }
    }

    const base = reduceSession(undefined, { type: "@@INIT" });
    const next = reduceSession(base, bumpParamsEpoch());

    assertEqual(
        next.paramsEpoch,
        Number(base.paramsEpoch) + 1,
        "bumpParamsEpoch increments the parameter refresh epoch",
    );
});
