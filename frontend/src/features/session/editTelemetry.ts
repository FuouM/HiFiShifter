// Structured telemetry for the edit pipeline: low-frequency, bounded, droppable.
// One array push on the hot path; a low-frequency UI flush is the single exit.
// Design notes: docs/frontend/features/session/editTelemetry.md

export type EditTelemetryLevel = "debug" | "warn";

export interface EditTelemetryEvent {
    /** 单调递增序号（跨 flush 连续，便于在日志里排序）。 */
    seq: number;
    at: number;
    level: EditTelemetryLevel;
    kind: string;
    fields: Record<string, unknown>;
}

const MAX_BUFFER = 96;

let nextSeq = 1;
let buffer: EditTelemetryEvent[] = [];
let droppedSinceFlush = 0;

/** 记录一条埋点。缓冲区满时丢最旧的（并记一次丢弃计数）。 */
export function emitEditTelemetry(
    level: EditTelemetryLevel,
    kind: string,
    fields: Record<string, unknown> = {},
): void {
    if (buffer.length >= MAX_BUFFER) {
        buffer.shift();
        droppedSinceFlush += 1;
    }
    buffer.push({ seq: nextSeq++, at: Date.now(), level, kind, fields });
}

/** 取出并清空缓冲区（flush 侧调用）。 */
export function drainEditTelemetry(): { events: EditTelemetryEvent[]; dropped: number } {
    const events = buffer;
    const dropped = droppedSinceFlush;
    buffer = [];
    droppedSinceFlush = 0;
    return { events, dropped };
}

/** 仅测试用。 */
export function resetEditTelemetryForTests(): void {
    buffer = [];
    droppedSinceFlush = 0;
    nextSeq = 1;
}

/** 把一条事件压成单行文本（与 `frontendLog` 的单行化口径一致）。 */
export function formatEditTelemetryEvent(event: EditTelemetryEvent): string {
    const parts: string[] = [`#${event.seq}`, event.kind];
    for (const [key, value] of Object.entries(event.fields)) {
        if (value === undefined) continue;
        if (typeof value === "number") {
            parts.push(`${key}=${Number.isInteger(value) ? value : value.toFixed(2)}`);
        } else if (typeof value === "boolean") {
            parts.push(`${key}=${value ? 1 : 0}`);
        } else if (Array.isArray(value)) {
            parts.push(`${key}=[${value.length}]`);
        } else {
            const text = String(value);
            parts.push(`${key}=${text.length > 48 ? `${text.slice(0, 45)}...` : text}`);
        }
    }
    return parts.join(" ");
}
