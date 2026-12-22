/**
 * Every locale imported statically, for catalog tests and tooling only.
 * App code must use `messages.ts` (`loadLocale` / `messagesFor`) so non-default
 * locales stay out of the main bundle.
 */
import { enUS } from "./en-US";
import { jaJP } from "./ja-JP";
import { koKR } from "./ko-KR";
import type { Locale } from "./messages";
import { zhCN } from "./zh-CN";
import { zhTW } from "./zh-TW";

export const messages = {
    "en-US": enUS,
    "zh-CN": zhCN,
    "zh-TW": zhTW,
    "ja-JP": jaJP,
    "ko-KR": koKR,
} as const satisfies Record<Locale, object>;
