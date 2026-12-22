/**
 * The TS backend as the frontend's transport sees it (`services/ipc/transport.tsBackend.ts`):
 * a session plus the command table.
 */

import { COMMAND_HANDLERS } from "./commands.ts";
import { Session, type SessionHost, type SessionSettings } from "./session.ts";

export interface TsBackendHandle {
    readonly session: Session;
    handles(command: string): boolean;
    invoke(command: string, args: Record<string, unknown> | undefined): Promise<unknown>;
    listen(event: string, handler: (payload: unknown) => void): () => void;
}

/** Wraps `session` for the transport. */
export function backendForSession(session: Session): TsBackendHandle {
    return {
        session,
        handles: (command) => Object.hasOwn(COMMAND_HANDLERS, command),
        invoke: async (command, args) => COMMAND_HANDLERS[command](session, args),
        listen: (event, handler) => session.listen(event, handler),
    };
}

/** A new session on `host`, wrapped for the transport. */
export function createTsBackend(
    host: SessionHost,
    settings: Partial<SessionSettings> = {},
): TsBackendHandle {
    return backendForSession(new Session(host, settings));
}
