/**
 * Morph modifier tracking: show / hide the amplitude-morph control lines while
 * the morph modifier is held in the range tool.
 */

import { useEffect } from "react";
import type { ParamMorphOverlay } from "../types";
import { isModifierActive } from "../../../../features/keybindings/keybindingsSlice";
import type { MorphDragState, PianoRollInteractionsArgs } from "./types";
import type { RefObject } from "react";

export function useMorphModifierEffects(
    args: PianoRollInteractionsArgs,
    locals: {
        readonly morphModifierDownRef: RefObject<boolean>;
        readonly morphDragRef: RefObject<MorphDragState | null>;
        readonly setMorphOverlay: (next: ParamMorphOverlay[] | null) => void;
        readonly morphOverlayRef: RefObject<ParamMorphOverlay[] | null>;
        readonly buildMorphOverlaysFromSelection: () => ParamMorphOverlay[] | null;
    },
) {
    const {
        rangeToolActive,
        panRef,
        strokeRef,
        paramMorphKb,
        liveEditActiveRef,
        liveEditOverrideRef,
        selectionUi,
    } = args;
    const {
        morphModifierDownRef,
        morphDragRef,
        setMorphOverlay,
        morphOverlayRef,
        buildMorphOverlaysFromSelection,
    } = locals;
    useEffect(() => {
        if (!rangeToolActive) {
            morphModifierDownRef.current = false;
            if (!morphDragRef.current) {
                setMorphOverlay(null);
            }
        }

        const updateMorphActivation = (
            e:
                | globalThis.KeyboardEvent
                | { ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey?: boolean },
        ) => {
            const active =
                rangeToolActive &&
                !panRef.current &&
                !strokeRef.current &&
                !morphDragRef.current &&
                isModifierActive(paramMorphKb, e);
            morphModifierDownRef.current = active;

            if (!active) {
                if (!morphDragRef.current) {
                    setMorphOverlay(null);
                    if (!strokeRef.current && !panRef.current && !liveEditActiveRef?.current) {
                        liveEditOverrideRef.current = null;
                        if (liveEditActiveRef) liveEditActiveRef.current = false;
                    }
                }
                return;
            }

            if (!morphOverlayRef.current) {
                setMorphOverlay(buildMorphOverlaysFromSelection());
            }
        };

        const onKey = (e: globalThis.KeyboardEvent) => {
            updateMorphActivation(e);
        };
        const onBlur = () => {
            morphModifierDownRef.current = false;
            if (!morphDragRef.current) {
                setMorphOverlay(null);
                if (!strokeRef.current && !panRef.current && !liveEditActiveRef?.current) {
                    liveEditOverrideRef.current = null;
                    if (liveEditActiveRef) liveEditActiveRef.current = false;
                }
            }
        };

        window.addEventListener("keydown", onKey);
        window.addEventListener("keyup", onKey);
        window.addEventListener("blur", onBlur);

        return () => {
            window.removeEventListener("keydown", onKey);
            window.removeEventListener("keyup", onKey);
            window.removeEventListener("blur", onBlur);
        };
    }, [
        buildMorphOverlaysFromSelection,
        liveEditActiveRef,
        liveEditOverrideRef,
        morphDragRef,
        morphModifierDownRef,
        morphOverlayRef,
        panRef,
        paramMorphKb,
        rangeToolActive,
        setMorphOverlay,
        strokeRef,
    ]);

    useEffect(() => {
        if (!selectionUi) return;
        if (!rangeToolActive) return;
        if (!morphModifierDownRef.current || morphDragRef.current) return;
        setMorphOverlay(buildMorphOverlaysFromSelection());
    }, [
        buildMorphOverlaysFromSelection,
        morphDragRef,
        morphModifierDownRef,
        rangeToolActive,
        selectionUi,
        setMorphOverlay,
    ]);
}
