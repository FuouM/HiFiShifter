/**
 * Port of `search/translit.rs`: CJK to Latin transliteration (Han to pinyin, kana to romaji,
 * hangul to decomposed jamo) for the file search and the frontend's search index.
 *
 * Unicode: Rust's `char::to_lowercase` is per character (no final-sigma rule), so lowering goes
 * one code point at a time; `is_alphanumeric` is Alphabetic or a number category; the combining
 * marks are General_Category M. Normalisation is the JS engine's, so its Unicode version may lag
 * or lead the `unicode-normalization` crate for newly assigned characters.
 */

import { toRomaji } from "./kana.ts";
import { pinyinFirst, pinyinReadings } from "./pinyin.ts";

/** `MAX_VARIANTS`. */
export const MAX_VARIANTS = 8;

export interface TranslitOptions {
    heteronym: boolean;
    japaneseLongVowel: boolean;
    koreanChoseong: boolean;
}

export const DEFAULT_TRANSLIT_OPTIONS: TranslitOptions = {
    heteronym: true,
    japaneseLongVowel: true,
    koreanChoseong: true,
};

export type Script = "latin" | "han" | "kana" | "hangul";

/** `Translit`. */
export interface Translit {
    latin: string;
    compact: string;
    initials: string;
    variants: string[];
    script: Script;
}

export const hasCjk = (t: Translit) => t.script !== "latin";

/** `Translit::compacts`: the main form first, then the variants. */
export const compactsOf = (t: Translit): string[] => [t.compact, ...t.variants];

const inRange = (code: number, lo: number, hi: number) => code >= lo && code <= hi;

function isHan(ch: string): boolean {
    const c = ch.codePointAt(0) ?? 0;
    return (
        inRange(c, 0x3400, 0x4dbf) ||
        inRange(c, 0x4e00, 0x9fff) ||
        inRange(c, 0xf900, 0xfaff) ||
        inRange(c, 0x20000, 0x2fa1f)
    );
}

function isKana(ch: string): boolean {
    const c = ch.codePointAt(0) ?? 0;
    return (
        inRange(c, 0x3040, 0x309f) ||
        inRange(c, 0x30a0, 0x30ff) ||
        inRange(c, 0x31f0, 0x31ff) ||
        inRange(c, 0xff66, 0xff9d)
    );
}

function isHangul(ch: string): boolean {
    return inRange(ch.codePointAt(0) ?? 0, 0xac00, 0xd7a3);
}

const HANGUL_LEAD = [
    "g",
    "kk",
    "n",
    "d",
    "tt",
    "r",
    "m",
    "b",
    "pp",
    "s",
    "ss",
    "",
    "j",
    "jj",
    "c",
    "k",
    "t",
    "p",
    "h",
];
const HANGUL_VOWEL = [
    "a",
    "ae",
    "ya",
    "yae",
    "eo",
    "e",
    "yeo",
    "ye",
    "o",
    "wa",
    "wae",
    "oe",
    "yo",
    "u",
    "weo",
    "we",
    "wi",
    "yu",
    "eu",
    "yi",
    "i",
];
const HANGUL_TAIL = [
    "",
    "k",
    "kk",
    "ks",
    "n",
    "nj",
    "nh",
    "d",
    "l",
    "lg",
    "lm",
    "lb",
    "ls",
    "lt",
    "lp",
    "lh",
    "m",
    "b",
    "bs",
    "s",
    "ss",
    "ng",
    "j",
    "c",
    "k",
    "t",
    "p",
    "h",
];

function hangulFull(ch: string): string {
    const base = (ch.codePointAt(0) ?? 0) - 0xac00;
    const lead = Math.floor(base / (21 * 28));
    const vowel = Math.floor((base % (21 * 28)) / 28);
    return HANGUL_LEAD[lead] + HANGUL_VOWEL[vowel] + HANGUL_TAIL[base % 28];
}

function hangulLead(ch: string): string {
    return HANGUL_LEAD[Math.floor(((ch.codePointAt(0) ?? 0) - 0xac00) / (21 * 28))];
}

type UmlautStyle = "v" | "u";

const ALNUM = /^[\p{Alphabetic}\p{N}]$/u;
const MARK = /^\p{M}$/u;
/** Rust `char::is_alphanumeric`. */
export const isAlphanumeric = (c: string) => ALNUM.test(c);
const isAscii = (s: string) => [...s].every((c) => c.charCodeAt(0) < 0x80);

/** Per-code-point `char::to_lowercase` (context-free, unlike `String.toLowerCase`). */
function lowerChars(s: string): string {
    let out = "";
    for (const c of s) out += c.toLowerCase();
    return out;
}

/** `fold_text`: NFKC, lower case, NFD, combining marks removed. */
export function foldText(s: string): string {
    let out = "";
    for (const c of lowerChars(s.normalize("NFKC")).normalize("NFD")) if (!MARK.test(c)) out += c;
    return out;
}

const alnumOnly = (text: string) => {
    let out = "";
    for (const c of text) if (isAlphanumeric(c)) out += c;
    return out;
};

/** `push_syllable`: returns the appended text and whether it held `ü`. */
function syllableText(syllable: string, umlaut: UmlautStyle): [string, boolean] {
    if (!syllable.includes("ü")) return [alnumOnly(syllable), false];
    let out = "";
    for (const c of syllable) {
        if (c === "ü") out += umlaut;
        else if (isAlphanumeric(c)) out += c;
    }
    return [out, true];
}

/** `push_consonant_skeleton`. */
function consonantSkeleton(romaji: string): string {
    let out = "";
    for (const c of romaji) if (/^[A-Za-z]$/.test(c) && !"aeiou".includes(c)) out += c;
    return out;
}

interface Romanized {
    compact: string;
    initials: string;
    script: Script;
    hasUmlaut: boolean;
}

/** `romanize`. */
function romanize(source: string, opts: TranslitOptions, umlaut: UmlautStyle): Romanized {
    const chars = [...source];
    let compact = "";
    let initials = "";
    let hasUmlaut = false;
    let hasHan = false;
    let hasKana = false;
    let hasHangul = false;
    let i = 0;
    while (i < chars.length) {
        const ch = chars[i];
        if (isHan(ch)) {
            hasHan = true;
            const syllable = pinyinFirst(ch);
            if (syllable !== null) {
                const [text, umlauted] = syllableText(syllable, umlaut);
                compact += text;
                hasUmlaut ||= umlauted;
                const first = [...syllable][0];
                if (first !== undefined) initials += first;
            }
            i += 1;
        } else if (isKana(ch)) {
            hasKana = true;
            let run = "";
            while (i < chars.length && isKana(chars[i])) {
                run += chars[i];
                i += 1;
            }
            const romaji = toRomaji(run.normalize("NFKC"));
            compact += alnumOnly(romaji);
            initials += consonantSkeleton(romaji);
        } else if (isHangul(ch)) {
            hasHangul = true;
            const [text, umlauted] = syllableText(hangulFull(ch), umlaut);
            compact += text;
            hasUmlaut ||= umlauted;
            if (opts.koreanChoseong) initials += hangulLead(ch);
            i += 1;
        } else {
            compact += alnumOnly(foldText(ch));
            i += 1;
        }
    }
    const script: Script = hasKana ? "kana" : hasHan ? "han" : hasHangul ? "hangul" : "latin";
    return { compact, initials, script, hasUmlaut };
}

/** `roman_alternatives`: the candidate compact forms of one character. */
function romanAlternatives(ch: string): string[] {
    if (isHan(ch)) {
        const out: string[] = [];
        for (const plain of pinyinReadings(ch)) {
            if (plain.includes("ü")) {
                for (const style of ["v", "u"] as const) {
                    const [s] = syllableText(plain, style);
                    if (!out.includes(s)) out.push(s);
                }
            } else if (!out.includes(plain)) out.push(plain);
        }
        if (out.length === 0) out.push(ch);
        return out.slice(0, 3);
    }
    if (isKana(ch)) return [alnumOnly(toRomaji(ch.normalize("NFKC")))];
    if (isHangul(ch)) return [hangulFull(ch)];
    return [alnumOnly(foldText(ch))];
}

/** `heteronym_variants`. */
function heteronymVariants(source: string): string[] {
    let out = [""];
    for (const ch of source) {
        const alts = romanAlternatives(ch);
        if (alts.length === 1) {
            out = out.map((s) => s + alts[0]);
            continue;
        }
        const next: string[] = [];
        outer: for (const prefix of out) {
            for (const alt of alts) {
                next.push(prefix + alt);
                if (next.length >= MAX_VARIANTS) break outer;
            }
        }
        out = next;
    }
    return out;
}

/** `translit`. */
export function translit(source: string, opts: TranslitOptions): Translit {
    if (isAscii(source)) {
        const latin = source.toLowerCase();
        return {
            latin,
            compact: latin.replace(/[^a-z0-9]/g, ""),
            initials: "",
            variants: [],
            script: "latin",
        };
    }
    const primary = romanize(source, opts, "v");
    const variants: string[] = [];
    const push = (candidate: string) => {
        if (
            candidate !== primary.compact &&
            candidate !== "" &&
            !variants.includes(candidate) &&
            variants.length < MAX_VARIANTS
        )
            variants.push(candidate);
    };
    if (primary.hasUmlaut) push(romanize(source, opts, "u").compact);
    if (opts.japaneseLongVowel && source.includes("ー")) {
        push(romanize(source.replaceAll("ー", ""), opts, "v").compact);
    }
    if (opts.heteronym) for (const candidate of heteronymVariants(source)) push(candidate);
    return {
        latin: foldText(source),
        compact: primary.compact,
        initials: primary.initials,
        variants,
        script: primary.script,
    };
}
