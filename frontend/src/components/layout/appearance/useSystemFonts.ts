/**
 * Hook: detects installed system fonts (Local Font Access API, else canvas probing).
 */

import { useCallback, useRef, useState } from "react";
import {
    COMMON_SYSTEM_FONT_CANDIDATES,
    detectInstalledFontsFromCandidates,
    uniqueSortedStrings,
} from "./systemFonts";

/* ═══════════════════════════════════════════════════════════
 * 系统字体检测 Hook
 * ═══════════════════════════════════════════════════════════ */

interface FontInfo {
    family: string;
    fullName: string;
    postscriptName: string;
    style: string;
}

export function useSystemFonts() {
    const [fonts, setFonts] = useState<string[]>([]);
    const [loading, setLoading] = useState(false);
    const [supported, setSupported] = useState(true);
    const [source, setSource] = useState<"native" | "fallback" | null>(null);
    const loadedRef = useRef(false);

    const detect = useCallback(async (force = false) => {
        if (loadedRef.current && !force) {
            return;
        }

        setLoading(true);
        setSupported(true);
        try {
            if ("queryLocalFonts" in window) {
                const fontData: FontInfo[] = await (
                    window as unknown as {
                        queryLocalFonts: () => Promise<FontInfo[]>;
                    }
                ).queryLocalFonts();
                const families = uniqueSortedStrings(fontData.map((f) => f.family));
                if (families.length > 0) {
                    setFonts(families);
                    setSource("native");
                    loadedRef.current = true;
                    return;
                }
            }

            const fallbackFamilies = detectInstalledFontsFromCandidates(
                COMMON_SYSTEM_FONT_CANDIDATES,
            );
            setFonts(fallbackFamilies);
            setSource("fallback");
            setSupported(fallbackFamilies.length > 0);
            loadedRef.current = true;
        } catch {
            const fallbackFamilies = detectInstalledFontsFromCandidates(
                COMMON_SYSTEM_FONT_CANDIDATES,
            );
            setFonts(fallbackFamilies);
            setSource("fallback");
            setSupported(fallbackFamilies.length > 0);
            loadedRef.current = true;
        } finally {
            setLoading(false);
        }
    }, []);

    return { fonts, loading, supported, source, detect };
}

export type SystemFontsState = ReturnType<typeof useSystemFonts>;
