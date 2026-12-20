/**
 * The `{ok, ...}` reply envelope of IPC commands (frontend side of `hifishifter_kernel::envelope`).
 *
 * - success: `{ ok: true, ...fields }`;
 * - failure: `{ ok: false, error: "<code>" }`, `<code>` being a backend error code
 *   (`backend/hifishifter-kernel/tests/fixtures/error-codes.txt`).
 *
 * Both shapes are pinned by `backend/hifishifter-kernel/tests/fixtures/ipc/envelopes.json`
 * (`payloadFixtures.contract.test.ts`). Some older replies put other fields beside `ok: false`
 * (`reason`, `canceled`, `code`); those keep their own types.
 */

/** A successful reply: `ok: true` plus the command's fields. */
export type OkEnvelope<T extends object = Record<never, never>> = { ok: true } & T;

/** A failed reply carrying a backend error code. */
export interface FailureEnvelope {
    ok: false;
    error: string;
}

/** Reply of a command that answers with the `{ok, ...}` envelope. */
export type Envelope<T extends object = Record<never, never>> = OkEnvelope<T> | FailureEnvelope;

/** Narrows an envelope to its success shape. */
export function isOk<T extends object>(reply: Envelope<T>): reply is OkEnvelope<T> {
    return reply.ok === true;
}

/** The error code of a failure envelope; `null` for anything else. */
export function failureCode(reply: unknown): string | null {
    if (!reply || typeof reply !== "object") return null;
    const { ok, error } = reply as { ok?: unknown; error?: unknown };
    return ok === false && typeof error === "string" ? error : null;
}
