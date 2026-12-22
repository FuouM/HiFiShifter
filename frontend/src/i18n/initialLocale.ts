/**
 * The startup locale: the stored choice if it names a known locale, else the
 * browser language. Entry points load this locale before mounting.
 */
import { isLocale, type Locale } from "./messages";
import { readUiValue } from "../services/uiStorage";

export const LOCALE_STORAGE_KEY = "hifishifter.locale";

export function resolveInitialLocale(): Locale {
    const stored = readUiValue(LOCALE_STORAGE_KEY);
    // `isLocale` checks the locale list, not `in`: a corrupt stored value such as
    // "toString" must not become a locale with no messages.
    if (isLocale(stored)) return stored;
    const lang = navigator.language.toLowerCase();
    if (lang.startsWith("zh")) {
        // Traditional Chinese regions (Taiwan, Hong Kong, Macau) vs Simplified.
        if (
            lang === "zh-tw" ||
            lang === "zh-hk" ||
            lang === "zh-mo" ||
            lang === "zh-hant" ||
            lang.includes("hant")
        ) {
            return "zh-TW";
        }
        return "zh-CN";
    }
    if (lang.startsWith("ja")) return "ja-JP";
    if (lang.startsWith("ko")) return "ko-KR";
    return "en-US";
}
