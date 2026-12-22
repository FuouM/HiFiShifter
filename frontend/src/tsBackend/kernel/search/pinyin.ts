/**
 * The `pinyin` crate's plain readings (`to_pinyin()` / `to_pinyin_multi()`), read from the
 * table `backend/hifishifter-kernel/tests/ts_port_translit.rs` generates. Rows are split on first
 * use and kept.
 */

import { PINYIN_ROWS, PINYIN_SYLLABLES } from "./pinyinTable.gen.ts";

const ROW = 512;
const SYLLABLES = PINYIN_SYLLABLES.split(" ");
const ROW_INDEX = new Map<number, string>(PINYIN_ROWS.map(([start, text]) => [start, text]));
const ROW_STARTS = PINYIN_ROWS.map(([start]) => start);
const splitRows = new Map<number, string[]>();

/** The row a code point belongs to: rows start at a range start plus a multiple of 512. */
function rowStart(code: number): number | null {
    let lo = 0;
    let hi = ROW_STARTS.length - 1;
    let found = -1;
    while (lo <= hi) {
        const mid = (lo + hi) >> 1;
        if (ROW_STARTS[mid] <= code) {
            found = mid;
            lo = mid + 1;
        } else hi = mid - 1;
    }
    if (found < 0) return null;
    const start = ROW_STARTS[found];
    return code < start + ROW ? start : null;
}

/** All plain readings of a character, first reading first; `[]` when it has none. */
export function pinyinReadings(ch: string): string[] {
    const code = ch.codePointAt(0) ?? 0;
    const start = rowStart(code);
    if (start === null) return [];
    let cells = splitRows.get(start);
    if (cells === undefined) {
        cells = (ROW_INDEX.get(start) ?? "").split(",");
        splitRows.set(start, cells);
    }
    const cell = cells[code - start] ?? "";
    const out: string[] = [];
    for (let i = 0; i + 1 < cell.length; i += 2)
        out.push(SYLLABLES[parseInt(cell.slice(i, i + 2), 36)]);
    return out;
}

/** `ToPinyin::to_pinyin().plain()`. */
export function pinyinFirst(ch: string): string | null {
    return pinyinReadings(ch)[0] ?? null;
}
