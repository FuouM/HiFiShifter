/**
 * Tracks the last pointer position and replays a pointermove when a modifier
 * key changes during a stroke or live drag.
 */

import { useEffect } from "react";
import type { PianoRollInteractionsArgs } from "./types";
import type { RefObject } from "react";

export function useModifierPointerSynthesis(
    args: PianoRollInteractionsArgs,
    locals: {
        readonly lastPointerPosRef: RefObject<{
            clientX: number;
            clientY: number;
            pointerId?: number;
            buttons?: number;
        }>;
        readonly lastPointerTypeRef: RefObject<string | null>;
    },
) {
    const { strokeRef, liveEditActiveRef, invalidate } = args;
    const { lastPointerPosRef, lastPointerTypeRef } = locals;
    // Track last pointer position and synthesize pointermove on key changes
    useEffect(() => {
        const updatePos = (ev: globalThis.PointerEvent) => {
            lastPointerPosRef.current = {
                clientX: ev.clientX,
                clientY: ev.clientY,
                pointerId: ev.pointerId,
                buttons: ev.buttons,
            };
            // 合成事件必须携带与真实设备一致的 pointerType：否则 pen 拖拽中
            // 改修饰键时，重放的 pointermove 会被 pen 判定逻辑当成 mouse。
            lastPointerTypeRef.current = ev.pointerType || null;
        };

        const onKeyMod = (e: globalThis.KeyboardEvent) => {
            const st = strokeRef.current;
            const hasActiveStroke = Boolean(st);
            const hasActiveLiveDrag = Boolean(liveEditActiveRef?.current);
            if (!hasActiveStroke && !hasActiveLiveDrag) return;

            const last = lastPointerPosRef.current;
            if (!last) {
                invalidate();
                return;
            }

            try {
                const pe = new PointerEvent("pointermove", {
                    clientX: last.clientX,
                    clientY: last.clientY,
                    pointerId: st?.pointerId ?? last.pointerId ?? 1,
                    pointerType: lastPointerTypeRef.current ?? "mouse",
                    buttons: last.buttons ?? 1,
                    bubbles: true,
                    cancelable: true,
                    composed: true,
                    ctrlKey: e.ctrlKey,
                    shiftKey: e.shiftKey,
                    altKey: e.altKey,
                    metaKey: e.metaKey,
                } as PointerEventInit);
                window.dispatchEvent(pe);
            } catch {
                // Fallback: force redraw
                invalidate();
            }
        };

        window.addEventListener("pointermove", updatePos, { passive: true });
        window.addEventListener("keydown", onKeyMod);
        window.addEventListener("keyup", onKeyMod);

        return () => {
            window.removeEventListener("pointermove", updatePos);
            window.removeEventListener("keydown", onKeyMod);
            window.removeEventListener("keyup", onKeyMod);
        };
    }, [strokeRef, liveEditActiveRef, invalidate, lastPointerPosRef, lastPointerTypeRef]);
}
