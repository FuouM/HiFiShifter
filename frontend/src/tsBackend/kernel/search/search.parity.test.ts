/**
 * Search transliteration and matching parity with the kernel (stage G4b):
 * `tests/fixtures/ts-port/translit.json`, pinned by
 * `backend/hifishifter-kernel/tests/ts_port_translit.rs`, holds `translit` for sample strings
 * under two option sets, `fold_text`, `match_translit` for query pairs in every mode, and a
 * `transliterate_batch` call.
 */
import { describe, expect, it } from "vitest";

import fixtureText from "../../../../../backend/hifishifter-kernel/tests/fixtures/ts-port/translit.json?raw";
import { toRomaji } from "./kana.ts";
import {
    makeQuery,
    matchTranslit,
    parseSearchOptions,
    transliterateBatch,
    type SearchMode,
} from "./matcher.ts";
import { pinyinReadings } from "./pinyin.ts";
import { DEFAULT_TRANSLIT_OPTIONS, foldText, translit, type TranslitOptions } from "./translit.ts";

interface TranslitCase {
    options: string;
    source: string;
    latin: string;
    compact: string;
    initials: string;
    variants: string[];
    script: string;
}

const fixture = JSON.parse(fixtureText) as {
    translits: TranslitCase[];
    folds: Array<[string, string]>;
    matches: Array<{
        mode: SearchMode;
        options: string;
        text: string;
        query: string;
        result: unknown;
    }>;
    batch: { texts: string[]; options: unknown; result: unknown };
};

const OPTION_SETS: Record<string, TranslitOptions> = {
    default: DEFAULT_TRANSLIT_OPTIONS,
    plain: { heteronym: false, japaneseLongVowel: false, koreanChoseong: false },
};

describe("search transliteration", () => {
    it("transliterates like the kernel", () => {
        for (const c of fixture.translits) {
            const { options, source, ...expected } = c;
            expect(translit(source, OPTION_SETS[options]), `${options} ${source}`).toEqual(
                expected,
            );
        }
    });
    it("folds like the kernel", () => {
        for (const [source, expected] of fixture.folds)
            expect(foldText(source), source).toBe(expected);
    });
    it("matches like the kernel", () => {
        for (const c of fixture.matches) {
            const opts = { mode: c.mode, translit: OPTION_SETS[c.options] };
            const got = matchTranslit(
                translit(c.text, opts.translit),
                makeQuery(c.query, opts),
                c.mode,
            );
            expect(got, `${c.mode} ${c.options} ${c.text} / ${c.query}`).toEqual(c.result);
        }
    });
    it("batch-transliterates like the kernel", () => {
        expect(
            transliterateBatch(fixture.batch.texts, parseSearchOptions(fixture.batch.options)),
        ).toEqual(fixture.batch.result);
    });
    it("reads the pinyin table", () => {
        expect(pinyinReadings("重")).toEqual(expect.arrayContaining(["zhong", "chong"]));
        expect(pinyinReadings("a")).toEqual([]);
        expect(toRomaji("オーディオ")).toBe("oodeio");
    });
    it("rejects malformed options", () => {
        expect(() => parseSearchOptions({ mode: "loose" })).toThrow(/unknown variant/);
        expect(() => parseSearchOptions({ maxResults: -1 })).toThrow(/usize/);
        expect(parseSearchOptions(null)).toEqual({});
    });
});
