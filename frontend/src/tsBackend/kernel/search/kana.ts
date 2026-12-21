/**
 * Port of the part of the `wana_kana` crate the search uses: `to_romaji` with the default
 * options (`katakana_to_hiragana_with_opt(input, true, false)`, then the romaji trie walk).
 *
 * The trie is `romajiTree.gen.ts` (scripts/ts-port/gen_romaji_tree.py). Callers NFKC-normalise
 * each kana run first (`translit.ts`), so half-width katakana never get here; the crate's
 * half-width trie is not ported, and a half-width katakana passes through unchanged.
 */

import { ROMAJI_TREE } from "./romajiTree.gen.ts";

const KATAKANA_START = 0x30a1;
const KATAKANA_END = 0x30fc;
const HIRAGANA_SHIFT = 0x3041 - 0x30a1;
const PROLONGED = 0x30fc;
const HALFWIDTH_PROLONGED = 0xff70;
const SLASH_DOT = 0x30fb;

const LONG_VOWELS: Readonly<Record<string, string>> = {
    a: "あ",
    i: "い",
    u: "う",
    e: "え",
    o: "う",
};

const SPECIAL_KATAKANA: Readonly<Record<string, string>> = {
    ヷ: "わ",
    ヸ: "ゐ",
    ヹ: "ゑ",
    ヺ: "を",
};

const cp = (c: string) => c.codePointAt(0) ?? 0;
const isProlonged = (c: string) => cp(c) === PROLONGED || cp(c) === HALFWIDTH_PROLONGED;
const isKatakana = (c: string) => cp(c) >= KATAKANA_START && cp(c) <= KATAKANA_END;

/** `katakana_to_hiragana_with_opt(input, is_destination_romaji = true, keep = false)`. */
function katakanaToHiragana(chars: readonly string[]): string[] {
    const hira: string[] = [];
    let previousKana: string | null = null;
    for (let count = 0; count < chars.length; count++) {
        const c = chars[count];
        if (cp(c) === SLASH_DOT || (isProlonged(c) && count === 0) || c === "ヶ" || c === "ヵ") {
            hira.push(c);
        } else if (previousKana !== null && isProlonged(c)) {
            // Long vowel: the previous kana's romaji tells which vowel the mark stands for.
            const output = ROMAJI_TREE.get(previousKana);
            if (output === undefined) {
                hira.push(c);
                continue;
            }
            const last = output.length > 0 ? output[output.length - 1] : undefined;
            if (isKatakana(chars[count - 1]) && last === "o") {
                hira.push("お");
                continue;
            }
            const hit = last === undefined ? undefined : LONG_VOWELS[last];
            if (hit !== undefined) hira.push(hit);
        } else if (!isProlonged(c) && isKatakana(c)) {
            const h = SPECIAL_KATAKANA[c] ?? String.fromCodePoint(cp(c) + HIRAGANA_SHIFT);
            hira.push(h);
            previousKana = h;
        } else {
            hira.push(c);
            previousKana = null;
        }
    }
    return hira;
}

/** `to_romaji` (default options: katakana is not upper-cased). */
export function toRomaji(input: string): string {
    const chars = katakanaToHiragana([...input]);
    let out = "";
    let pos = 0;
    while (pos < chars.length) {
        // `Node::get`: follow transitions as far as they go; the deepest node's output wins,
        // even when it is "" (no backtracking).
        let path = "";
        let depth = 0;
        while (pos + depth < chars.length && ROMAJI_TREE.has(path + chars[pos + depth])) {
            path += chars[pos + depth];
            depth += 1;
        }
        if (depth === 0) {
            out += chars[pos];
            pos += 1;
        } else {
            out += ROMAJI_TREE.get(path) ?? "";
            pos += depth;
        }
    }
    return out;
}
