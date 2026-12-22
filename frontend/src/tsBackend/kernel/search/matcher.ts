/**
 * Port of `search/matcher.rs` (tiered matching of a query against a transliterated text) and
 * of `search/mod.rs` (the command options and `transliterate_batch`).
 */

import {
    compactsOf,
    DEFAULT_TRANSLIT_OPTIONS,
    foldText,
    hasCjk,
    translit,
    type Script,
    type Translit,
    type TranslitOptions,
} from "./translit.ts";

export const SCORE_LITERAL = 8;
export const SCORE_FULL_PREFIX = 7;
export const SCORE_FULL_SUBSTRING = 6;
export const SCORE_INITIALS_EXACT = 5;
export const SCORE_INITIALS_PREFIX = 4;
export const SCORE_INITIALS_SUBSEQ = 3;
export const SCORE_FUZZY = 2;

const MIN_TRANSLIT_LEN = 2;
const MIN_INITIALS_SUBSEQ_LEN = 2;
const MIN_FUZZY_LEN = 3;

export type SearchMode = "off" | "smart" | "fuzzy";
export type MatchKind = "literal" | "pinyin" | "romaji" | "choseong" | "fuzzy";

/** `MatchInfo`. */
export interface MatchInfo {
    kind: MatchKind;
    score: number;
    form: string;
}

export interface MatchOptions {
    mode: SearchMode;
    translit: TranslitOptions;
}

/** `Query`: the query's forms, computed once. */
export interface Query {
    literal: string;
    compact: string;
    initials: string;
    compacts: string[];
}

const len = (s: string) => [...s].length;

/** `Query::new`. */
export function makeQuery(raw: string, opts: MatchOptions): Query {
    const forms = translit(raw, opts.translit);
    return {
        literal: foldText(raw),
        compact: forms.compact,
        initials: hasCjk(forms) ? forms.initials : forms.compact,
        compacts: compactsOf(forms),
    };
}

function kindForFull(script: Script): MatchKind {
    return script === "latin" ? "literal" : script === "han" ? "pinyin" : "romaji";
}

function kindForInitials(script: Script): MatchKind {
    return script === "latin"
        ? "literal"
        : script === "han"
          ? "pinyin"
          : script === "kana"
            ? "romaji"
            : "choseong";
}

/** `is_subsequence`, by code point. */
function isSubsequence(hay: string, needle: string): boolean {
    const h = [...hay];
    let at = 0;
    for (const n of needle) {
        while (at < h.length && h[at] !== n) at += 1;
        if (at >= h.length) return false;
        at += 1;
    }
    return true;
}

/** `match_translit`: the highest-tier match, or `null`. */
export function matchTranslit(text: Translit, query: Query, mode: SearchMode): MatchInfo | null {
    if (query.literal === "") return null;
    if (text.latin.includes(query.literal)) {
        return { kind: "literal", score: SCORE_LITERAL, form: query.literal };
    }
    if (mode === "off") return null;

    const hays = compactsOf(text);
    if (len(query.compact) >= MIN_TRANSLIT_LEN) {
        for (const hay of hays)
            for (const needle of query.compacts)
                if (needle !== "" && hay.startsWith(needle))
                    return {
                        kind: kindForFull(text.script),
                        score: SCORE_FULL_PREFIX,
                        form: needle,
                    };
        for (const hay of hays)
            for (const needle of query.compacts)
                if (needle !== "" && hay.includes(needle))
                    return {
                        kind: kindForFull(text.script),
                        score: SCORE_FULL_SUBSTRING,
                        form: needle,
                    };
    }

    if (text.initials !== "" && len(query.initials) >= MIN_TRANSLIT_LEN) {
        const hay = text.initials;
        const needle = query.initials;
        const kind = kindForInitials(text.script);
        if (hay === needle) return { kind, score: SCORE_INITIALS_EXACT, form: needle };
        if (hay.startsWith(needle)) return { kind, score: SCORE_INITIALS_PREFIX, form: needle };
        if (len(needle) >= MIN_INITIALS_SUBSEQ_LEN && isSubsequence(hay, needle))
            return { kind, score: SCORE_INITIALS_SUBSEQ, form: needle };
    }

    if (
        mode === "fuzzy" &&
        len(query.compact) >= MIN_FUZZY_LEN &&
        isSubsequence(text.compact, query.compact)
    ) {
        return { kind: "fuzzy", score: SCORE_FUZZY, form: query.compact };
    }
    return null;
}

export const DEFAULT_MAX_RESULTS = 500;
export const MAX_MAX_RESULTS = 5000;
export const MAX_DIR_RESULTS = 50;

/** `SearchOptions` (camelCase on the wire, every field optional). */
export interface SearchOptions {
    mode?: SearchMode | null;
    heteronym?: boolean | null;
    japaneseLongVowel?: boolean | null;
    koreanChoseong?: boolean | null;
    maxResults?: number | null;
    includeDirs?: boolean | null;
    includeHidden?: boolean | null;
}

const MODES: readonly SearchMode[] = ["off", "smart", "fuzzy"];

function optBool(o: Record<string, unknown>, key: string): boolean | null {
    const v = o[key];
    if (v === undefined || v === null) return null;
    if (typeof v !== "boolean") throw new Error(`invalid type for ${key}: expected a boolean`);
    return v;
}

/** Deserialises `Option<SearchOptions>` from IPC args (serde's errors, roughly). */
export function parseSearchOptions(raw: unknown): SearchOptions {
    if (raw === undefined || raw === null) return {};
    if (typeof raw !== "object" || Array.isArray(raw))
        throw new Error("invalid type for options: expected struct SearchOptions");
    const o = raw as Record<string, unknown>;
    const mode = o.mode;
    if (mode !== undefined && mode !== null && !MODES.includes(mode as SearchMode))
        throw new Error(
            `unknown variant \`${String(mode)}\`, expected one of \`off\`, \`smart\`, \`fuzzy\``,
        );
    const max = o.maxResults;
    if (
        max !== undefined &&
        max !== null &&
        (typeof max !== "number" || !Number.isInteger(max) || max < 0)
    )
        throw new Error("invalid type for maxResults: expected usize");
    return {
        mode: (mode as SearchMode | undefined) ?? null,
        heteronym: optBool(o, "heteronym"),
        japaneseLongVowel: optBool(o, "japaneseLongVowel"),
        koreanChoseong: optBool(o, "koreanChoseong"),
        maxResults: (max as number | undefined) ?? null,
        includeDirs: optBool(o, "includeDirs"),
        includeHidden: optBool(o, "includeHidden"),
    };
}

/** `SearchOptions::match_options`. */
export function matchOptions(o: SearchOptions): MatchOptions {
    return {
        mode: o.mode ?? "smart",
        translit: {
            heteronym: o.heteronym ?? DEFAULT_TRANSLIT_OPTIONS.heteronym,
            japaneseLongVowel: o.japaneseLongVowel ?? DEFAULT_TRANSLIT_OPTIONS.japaneseLongVowel,
            koreanChoseong: o.koreanChoseong ?? DEFAULT_TRANSLIT_OPTIONS.koreanChoseong,
        },
    };
}

/** `SearchOptions::max_results`. */
export const maxResultsOf = (o: SearchOptions) =>
    Math.min(Math.max(o.maxResults ?? DEFAULT_MAX_RESULTS, 1), MAX_MAX_RESULTS);

/** `TranslitResult`. */
export interface TranslitResult {
    latin: string;
    compact: string;
    initials: string;
    variants: string[];
}

/** `transliterate_batch`. */
export function transliterateBatch(
    texts: readonly string[],
    options: SearchOptions,
): TranslitResult[] {
    const opts = matchOptions(options).translit;
    return texts.map((text) => {
        const t = translit(text, opts);
        return { latin: t.latin, compact: t.compact, initials: t.initials, variants: t.variants };
    });
}
