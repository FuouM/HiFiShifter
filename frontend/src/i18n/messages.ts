/**
 * Locale catalog. en-US is bundled; the other locales are separate chunks
 * loaded by `loadLocale`. Every entry point loads the initial locale before
 * mounting, and `setLocale` switches only after the new locale has loaded.
 */
import { enUS } from "./en-US";

export const LOCALES = ["en-US", "zh-CN", "zh-TW", "ja-JP", "ko-KR"] as const;

export type Locale = (typeof LOCALES)[number];
export type MessageKey = keyof typeof enUS;
export type MessageDictionary = Record<MessageKey, string>;

/** The bundled English dictionary (also the lookup for keys a locale lacks). */
export const englishMessages: MessageDictionary = enUS;

const loaders: Record<Exclude<Locale, "en-US">, () => Promise<MessageDictionary>> = {
    "zh-CN": () => import("./zh-CN").then((module) => module.zhCN),
    "zh-TW": () => import("./zh-TW").then((module) => module.zhTW),
    "ja-JP": () => import("./ja-JP").then((module) => module.jaJP),
    "ko-KR": () => import("./ko-KR").then((module) => module.koKR),
};

const loaded = new Map<Locale, MessageDictionary>([["en-US", englishMessages]]);

export function isLocale(value: unknown): value is Locale {
    return typeof value === "string" && (LOCALES as readonly string[]).includes(value);
}

/** Loads a locale's dictionary once; later calls resolve immediately. */
export async function loadLocale(locale: Locale): Promise<void> {
    if (loaded.has(locale)) return;
    loaded.set(locale, await loaders[locale as Exclude<Locale, "en-US">]());
}

/** The dictionary of a loaded locale. Throws if `loadLocale` has not completed for it. */
export function messagesFor(locale: Locale): MessageDictionary {
    const dictionary = loaded.get(locale);
    if (!dictionary) throw new Error(`i18n: locale ${locale} used before loadLocale()`);
    return dictionary;
}
