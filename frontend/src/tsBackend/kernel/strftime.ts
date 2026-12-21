/**
 * Port of chrono 0.4's `strftime` (`format/strftime.rs` parsing, `format/formatting.rs`
 * output, English names, no `unstable-locales`) for a local date-time with a fixed UTC offset,
 * and of the app's `apply_time_format` (`commands/naming.rs`), which formats path templates
 * and turns invalid specifiers into literals.
 */

import { rustTrim } from "./interchange/rustText.ts";

/** A local date-time: what `DateTime<Local>` carries into formatting. */
export interface ZonedDateTime {
    year: number;
    /** 1..=12. */
    month: number;
    day: number;
    hour: number;
    minute: number;
    second: number;
    nanosecond: number;
    /** Local minus UTC, in seconds. */
    offsetSec: number;
}

/** The host's local time (`Local::now()`); JS clocks give milliseconds. */
export function localNow(ms: number): ZonedDateTime {
    const d = new Date(ms);
    return {
        year: d.getFullYear(),
        month: d.getMonth() + 1,
        day: d.getDate(),
        hour: d.getHours(),
        minute: d.getMinutes(),
        second: d.getSeconds(),
        nanosecond: d.getMilliseconds() * 1_000_000,
        offsetSec: -d.getTimezoneOffset() * 60,
    };
}

type Pad = "none" | "zero" | "space";
type NumKind =
    | "Year"
    | "YearDiv100"
    | "YearMod100"
    | "IsoYear"
    | "IsoYearMod100"
    | "Quarter"
    | "Month"
    | "Day"
    | "WeekFromSun"
    | "WeekFromMon"
    | "IsoWeek"
    | "NumDaysFromSun"
    | "WeekdayFromMon"
    | "Ordinal"
    | "Hour"
    | "Hour12"
    | "Minute"
    | "Second"
    | "Nanosecond"
    | "Timestamp";
type FixedKind =
    | "ShortMonthName"
    | "LongMonthName"
    | "ShortWeekdayName"
    | "LongWeekdayName"
    | "LowerAmPm"
    | "UpperAmPm"
    | "Nanosecond"
    | "Nanosecond3"
    | "Nanosecond6"
    | "Nanosecond9"
    | "Nanosecond3NoDot"
    | "Nanosecond6NoDot"
    | "Nanosecond9NoDot"
    | "TimezoneName"
    | "TimezoneOffset"
    | "TimezoneOffsetColon"
    | "TimezoneOffsetDoubleColon"
    | "TimezoneOffsetTripleColon"
    | "TimezoneOffsetPermissive"
    | "RFC3339";

export type Item =
    | { t: "lit"; s: string }
    | { t: "num"; kind: NumKind; pad: Pad }
    | { t: "fixed"; kind: FixedKind }
    | { t: "error" };

const lit = (s: string): Item => ({ t: "lit", s });
const num = (kind: NumKind): Item => ({ t: "num", kind, pad: "none" });
const num0 = (kind: NumKind): Item => ({ t: "num", kind, pad: "zero" });
const nums = (kind: NumKind): Item => ({ t: "num", kind, pad: "space" });
const fixed = (kind: FixedKind): Item => ({ t: "fixed", kind });
const ERROR: Item = { t: "error" };

const D_FMT = [num0("Month"), lit("/"), num0("Day"), lit("/"), num0("YearMod100")];
const T_FMT = [num0("Hour"), lit(":"), num0("Minute"), lit(":"), num0("Second")];
const D_T_FMT = [
    fixed("ShortWeekdayName"),
    lit(" "),
    fixed("ShortMonthName"),
    lit(" "),
    nums("Day"),
    lit(" "),
    ...T_FMT,
    lit(" "),
    num0("Year"),
];
const T_FMT_AMPM = [
    num0("Hour12"),
    lit(":"),
    num0("Minute"),
    lit(":"),
    num0("Second"),
    lit(" "),
    fixed("UpperAmPm"),
];

/** One specifier (after `%`) to items; `null` = error. Returns the items and chars consumed. */
function parseSpec(chars: readonly string[], at: number): [Item[], number] {
    let i = at;
    const next = (): string | null => (i < chars.length ? chars[i++] : null);
    let spec = next();
    if (spec === null) return [[ERROR], i];
    const padOverride: Pad | null =
        spec === "-" ? "none" : spec === "0" ? "zero" : spec === "_" ? "space" : null;
    const alternate = spec === "#";
    if (padOverride !== null || alternate) {
        spec = next();
        if (spec === null) return [[ERROR], i];
    }
    if (alternate && spec !== "z") return [[ERROR], i];

    const rest = () => chars.slice(i).join("");
    let items: Item[];
    switch (spec) {
        case "A":
            items = [fixed("LongWeekdayName")];
            break;
        case "B":
            items = [fixed("LongMonthName")];
            break;
        case "C":
            items = [num0("YearDiv100")];
            break;
        case "D":
            items = D_FMT;
            break;
        case "F":
            items = [num0("Year"), lit("-"), num0("Month"), lit("-"), num0("Day")];
            break;
        case "G":
            items = [num0("IsoYear")];
            break;
        case "H":
            items = [num0("Hour")];
            break;
        case "I":
            items = [num0("Hour12")];
            break;
        case "M":
            items = [num0("Minute")];
            break;
        case "P":
            items = [fixed("LowerAmPm")];
            break;
        case "R":
            items = [num0("Hour"), lit(":"), num0("Minute")];
            break;
        case "S":
            items = [num0("Second")];
            break;
        case "T":
            items = T_FMT;
            break;
        case "U":
            items = [num0("WeekFromSun")];
            break;
        case "V":
            items = [num0("IsoWeek")];
            break;
        case "W":
            items = [num0("WeekFromMon")];
            break;
        case "X":
            items = T_FMT;
            break;
        case "Y":
            items = [num0("Year")];
            break;
        case "Z":
            items = [fixed("TimezoneName")];
            break;
        case "a":
            items = [fixed("ShortWeekdayName")];
            break;
        case "b":
        case "h":
            items = [fixed("ShortMonthName")];
            break;
        case "c":
            items = D_T_FMT;
            break;
        case "d":
            items = [num0("Day")];
            break;
        case "e":
            items = [nums("Day")];
            break;
        case "f":
            items = [num0("Nanosecond")];
            break;
        case "g":
            items = [num0("IsoYearMod100")];
            break;
        case "j":
            items = [num0("Ordinal")];
            break;
        case "k":
            items = [nums("Hour")];
            break;
        case "l":
            items = [nums("Hour12")];
            break;
        case "m":
            items = [num0("Month")];
            break;
        case "n":
            items = [lit("\n")];
            break;
        case "p":
            items = [fixed("UpperAmPm")];
            break;
        case "q":
            items = [num("Quarter")];
            break;
        case "r":
            items = T_FMT_AMPM;
            break;
        case "s":
            items = [num("Timestamp")];
            break;
        case "t":
            items = [lit("\t")];
            break;
        case "u":
            items = [num("WeekdayFromMon")];
            break;
        case "v":
            items = [nums("Day"), lit("-"), fixed("ShortMonthName"), lit("-"), num0("Year")];
            break;
        case "w":
            items = [num("NumDaysFromSun")];
            break;
        case "x":
            items = D_FMT;
            break;
        case "y":
            items = [num0("YearMod100")];
            break;
        case "z":
            items = [fixed(alternate ? "TimezoneOffsetPermissive" : "TimezoneOffset")];
            break;
        case "+":
            items = [fixed("RFC3339")];
            break;
        case ":": {
            const r = rest();
            if (r.startsWith("::z")) {
                i += 3;
                items = [fixed("TimezoneOffsetTripleColon")];
            } else if (r.startsWith(":z")) {
                i += 2;
                items = [fixed("TimezoneOffsetDoubleColon")];
            } else if (r.startsWith("z")) {
                i += 1;
                items = [fixed("TimezoneOffsetColon")];
            } else items = [ERROR];
            break;
        }
        case ".": {
            const d = next();
            if (d === null) return [[ERROR], i];
            if (d === "f") items = [fixed("Nanosecond")];
            else if (d === "3" || d === "6" || d === "9") {
                const f = next();
                if (f === null) return [[ERROR], i];
                items = f === "f" ? [fixed(`Nanosecond${d}`)] : [ERROR];
            } else items = [ERROR];
            break;
        }
        case "3":
        case "6":
        case "9": {
            const f = next();
            if (f === null) return [[ERROR], i];
            items = f === "f" ? [fixed(`Nanosecond${spec}NoDot`)] : [ERROR];
            break;
        }
        case "%":
            items = [lit("%")];
            break;
        default:
            items = [ERROR];
    }
    // A pad modifier only applies to a lone numeric item.
    if (padOverride !== null) {
        const only = items[0];
        if (items.length === 1 && only.t === "num") return [[{ ...only, pad: padOverride }], i];
        return [[ERROR], i];
    }
    return [items, i];
}

/** `StrftimeItems::new(template)` collected. */
export function strftimeItems(template: string): Item[] {
    const chars = [...template];
    const items: Item[] = [];
    let literal = "";
    let i = 0;
    while (i < chars.length) {
        if (chars[i] !== "%") {
            literal += chars[i++];
            continue;
        }
        if (literal !== "") items.push(lit(literal));
        literal = "";
        const [parsed, end] = parseSpec(chars, i + 1);
        items.push(...parsed);
        i = end;
    }
    if (literal !== "") items.push(lit(literal));
    return items;
}

// ── calendar ────────────────────────────────────────────────────────────────────────────

const SHORT_MONTHS = [
    "Jan",
    "Feb",
    "Mar",
    "Apr",
    "May",
    "Jun",
    "Jul",
    "Aug",
    "Sep",
    "Oct",
    "Nov",
    "Dec",
];
const LONG_MONTHS = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const SHORT_WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const LONG_WEEKDAYS = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/** Days since 1970-01-01 of a proleptic Gregorian date. */
function daysFromCivil(y: number, m: number, d: number): number {
    const yy = m <= 2 ? y - 1 : y;
    const era = Math.floor(yy / 400);
    const yoe = yy - era * 400;
    const mp = (m + 9) % 12;
    const doy = Math.floor((153 * mp + 2) / 5) + d - 1;
    const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
    return era * 146097 + doe - 719468;
}

const isLeap = (y: number) => (y % 4 === 0 && y % 100 !== 0) || y % 400 === 0;
const mod = (a: number, n: number) => ((a % n) + n) % n;
/** 0 = Sunday. */
const weekdayFromSun = (y: number, m: number, d: number) => mod(daysFromCivil(y, m, d) + 4, 7);
const ordinalOf = (y: number, m: number, d: number) =>
    daysFromCivil(y, m, d) - daysFromCivil(y, 1, 1) + 1;

/** `NaiveDate::iso_week`: [ISO year, week]. */
function isoWeek(y: number, m: number, d: number): [number, number] {
    const ordinal = ordinalOf(y, m, d);
    const weekdayFromMon = mod(weekdayFromSun(y, m, d) - 1, 7); // 0 = Monday
    const week = Math.floor((ordinal - weekdayFromMon + 9) / 7);
    if (week < 1) {
        const prev = y - 1;
        return [prev, isoWeeksIn(prev)];
    }
    if (week > isoWeeksIn(y)) return [y + 1, 1];
    return [y, week];
}

function isoWeeksIn(y: number): number {
    const jan1 = weekdayFromSun(y, 1, 1);
    return jan1 === 4 || (jan1 === 3 && isLeap(y)) ? 53 : 52;
}

// ── output ──────────────────────────────────────────────────────────────────────────────

class FormatError extends Error {}

/** `write_hundreds`. */
function hundreds(n: number): string {
    if (n >= 100) throw new FormatError();
    return String(n).padStart(2, "0");
}

/** `write_two`. */
function two(v: number, pad: Pad): string {
    const tens = Math.floor(v / 10);
    const ones = String(v % 10);
    if (tens === 0) return pad === "none" ? ones : pad === "space" ? ` ${ones}` : `0${ones}`;
    return String(tens) + ones;
}

/** Rust `{v:0n$}` / `{v:n$}` / `{v:+…}` of `write_n`. */
function writeN(n: number, v: number, pad: Pad, alwaysSign: boolean): string {
    const sign = v < 0 ? "-" : alwaysSign ? "+" : "";
    const digits = String(Math.abs(v));
    const width = alwaysSign ? n + 1 : n;
    if (pad === "none") return sign + digits;
    if (pad === "zero") return sign + digits.padStart(width - sign.length, "0");
    return (sign + digits).padStart(width, " ");
}

function year4(year: number, pad: Pad): string {
    if (year >= 1000 && year <= 9999) return String(year);
    return writeN(4, year, pad, !(year >= 0 && year < 10_000));
}

/** `u8` cast of a `write_two` argument. */
const u8 = (v: number) => mod(v, 256);

function numeric(kind: NumKind, pad: Pad, dt: ZonedDateTime): string {
    const { year: y, month: m, day: d } = dt;
    switch (kind) {
        case "Year":
            return year4(y, pad);
        case "YearDiv100":
            return two(u8(Math.floor(y / 100)), pad);
        case "YearMod100":
            return two(mod(y, 100), pad);
        case "IsoYear":
            return year4(isoWeek(y, m, d)[0], pad);
        case "IsoYearMod100":
            return two(mod(isoWeek(y, m, d)[0], 100), pad);
        case "Quarter":
            return String(Math.floor((m - 1) / 3) + 1);
        case "Month":
            return two(m, pad);
        case "Day":
            return two(d, pad);
        case "WeekFromSun":
            return two(Math.floor((ordinalOf(y, m, d) - weekdayFromSun(y, m, d) + 6) / 7), pad);
        case "WeekFromMon":
            return two(
                Math.floor((ordinalOf(y, m, d) - mod(weekdayFromSun(y, m, d) - 1, 7) + 6) / 7),
                pad,
            );
        case "IsoWeek":
            return two(isoWeek(y, m, d)[1], pad);
        case "NumDaysFromSun":
            return String(weekdayFromSun(y, m, d));
        case "WeekdayFromMon":
            return String(mod(weekdayFromSun(y, m, d) - 1, 7) + 1);
        case "Ordinal":
            return writeN(3, ordinalOf(y, m, d), pad, false);
        case "Hour":
            return two(dt.hour, pad);
        case "Hour12":
            return two(dt.hour % 12 === 0 ? 12 : dt.hour % 12, pad);
        case "Minute":
            return two(dt.minute, pad);
        case "Second":
            return two(dt.second + Math.floor(dt.nanosecond / 1e9), pad);
        case "Nanosecond":
            return writeN(9, dt.nanosecond % 1e9, pad, false);
        case "Timestamp": {
            const local =
                daysFromCivil(y, m, d) * 86400 + dt.hour * 3600 + dt.minute * 60 + dt.second;
            return writeN(9, local - dt.offsetSec, pad, false);
        }
    }
}

type Precision = "hours" | "minutes" | "seconds";

/** `OffsetFormat::format` with zero padding and no Zulu. */
function offsetText(offsetSec: number, precision: Precision, colons: boolean): string {
    const sign = offsetSec < 0 ? "-" : "+";
    const off = Math.abs(offsetSec);
    let hours: number;
    let mins = 0;
    let secs = 0;
    if (precision === "hours") hours = Math.floor(off / 3600);
    else if (precision === "minutes") {
        const minutes = Math.floor((off + 30) / 60);
        mins = minutes % 60;
        hours = Math.floor(minutes / 60);
    } else {
        const minutes = Math.floor(off / 60);
        secs = off % 60;
        mins = minutes % 60;
        hours = Math.floor(minutes / 60);
    }
    let out = hours < 10 ? `${sign}0${hours}` : sign + hundreds(hours);
    if (precision !== "hours") out += (colons ? ":" : "") + hundreds(mins);
    if (precision === "seconds") out += (colons ? ":" : "") + hundreds(secs);
    return out;
}

/** `impl Display for FixedOffset`: `+HH:MM`, with `:SS` when there are seconds. */
function offsetName(offsetSec: number): string {
    const sign = offsetSec < 0 ? "-" : "+";
    const off = Math.abs(offsetSec);
    const sec = off % 60;
    const min = Math.floor(off / 60) % 60;
    const hour = Math.floor(off / 3600);
    const p = (n: number) => String(n).padStart(2, "0");
    return `${sign}${p(hour)}:${p(min)}${sec === 0 ? "" : `:${p(sec)}`}`;
}

function autoSiFraction(nano: number): string {
    if (nano === 0) return "";
    if (nano % 1_000_000 === 0) return `.${String(nano / 1_000_000).padStart(3, "0")}`;
    if (nano % 1_000 === 0) return `.${String(nano / 1_000).padStart(6, "0")}`;
    return `.${String(nano).padStart(9, "0")}`;
}

function fixedText(kind: FixedKind, dt: ZonedDateTime): string {
    const wd = weekdayFromSun(dt.year, dt.month, dt.day);
    const nano = dt.nanosecond % 1e9;
    switch (kind) {
        case "ShortMonthName":
            return SHORT_MONTHS[dt.month - 1];
        case "LongMonthName":
            return LONG_MONTHS[dt.month - 1];
        case "ShortWeekdayName":
            return SHORT_WEEKDAYS[wd];
        case "LongWeekdayName":
            return LONG_WEEKDAYS[wd];
        case "LowerAmPm":
            return dt.hour >= 12 ? "pm" : "am";
        case "UpperAmPm":
            return dt.hour >= 12 ? "PM" : "AM";
        case "Nanosecond":
            return autoSiFraction(nano);
        case "Nanosecond3":
            return `.${String(Math.floor(dt.nanosecond / 1e6) % 1000).padStart(3, "0")}`;
        case "Nanosecond6":
            return `.${String(Math.floor(dt.nanosecond / 1e3) % 1e6).padStart(6, "0")}`;
        case "Nanosecond9":
            return `.${String(nano).padStart(9, "0")}`;
        case "Nanosecond3NoDot":
            return String(Math.floor(dt.nanosecond / 1e6) % 1000).padStart(3, "0");
        case "Nanosecond6NoDot":
            return String(Math.floor(dt.nanosecond / 1e3) % 1e6).padStart(6, "0");
        case "Nanosecond9NoDot":
            return String(nano).padStart(9, "0");
        case "TimezoneName":
            return offsetName(dt.offsetSec);
        case "TimezoneOffset":
            return offsetText(dt.offsetSec, "minutes", false);
        case "TimezoneOffsetColon":
            return offsetText(dt.offsetSec, "minutes", true);
        case "TimezoneOffsetDoubleColon":
            return offsetText(dt.offsetSec, "seconds", true);
        case "TimezoneOffsetTripleColon":
            return offsetText(dt.offsetSec, "hours", false);
        case "TimezoneOffsetPermissive":
            // chrono has no formatting arm for it: `fmt::Error`.
            throw new FormatError();
        case "RFC3339": {
            const y =
                dt.year >= 0 && dt.year <= 9999
                    ? hundreds(Math.floor(dt.year / 100)) + hundreds(dt.year % 100)
                    : writeN(4, dt.year, "zero", true);
            const sec = dt.second + Math.floor(dt.nanosecond / 1e9);
            return (
                `${y}-${hundreds(dt.month)}-${hundreds(dt.day)}T${hundreds(dt.hour)}:` +
                `${hundreds(dt.minute)}:${hundreds(sec)}${autoSiFraction(nano)}` +
                offsetText(dt.offsetSec, "minutes", true)
            );
        }
    }
}

/** `DateTime::format(template).to_string()`; `null` where chrono's `Display` fails. */
export function formatStrftime(template: string, dt: ZonedDateTime): string | null {
    let out = "";
    try {
        for (const item of strftimeItems(template)) {
            if (item.t === "lit") out += item.s;
            else if (item.t === "num") out += numeric(item.kind, item.pad, dt);
            else if (item.t === "fixed") out += fixedText(item.kind, dt);
            else return null;
        }
    } catch (err) {
        if (err instanceof FormatError) return null;
        throw err;
    }
    return out;
}

const isValid = (template: string) => !strftimeItems(template).some((i) => i.t === "error");

/** `sanitize_time_format`'s specifier set. */
const SPECIFIERS = new Set("aAbBcCdDefFgGhHIjklmMnpPrRsStTuUVwWxXyYzZ%");

/** `sanitize_time_format`: every `%` not starting a known two-character specifier doubled. */
function sanitizeTimeFormat(template: string): string {
    const chars = [...template];
    let out = "";
    for (let i = 0; i < chars.length; i++) {
        if (chars[i] !== "%") {
            out += chars[i];
            continue;
        }
        const next = chars[i + 1];
        if (next !== undefined && SPECIFIERS.has(next)) {
            out += `%${next}`;
            i += 1;
        } else out += "%%";
    }
    return out;
}

/**
 * `apply_time_format`: `[text, fallback used]`. A template with an invalid specifier keeps it
 * literally. `text` is `null` where Rust's formatting panics (`%#z` is valid to parse but
 * chrono cannot write it).
 */
export function applyTimeFormat(template: string, dt: ZonedDateTime): [string | null, boolean] {
    if (isValid(template)) return [formatStrftime(template, dt), false];
    const sanitized = sanitizeTimeFormat(template);
    const safe = isValid(sanitized) ? sanitized : template.replaceAll("%", "%%");
    return [formatStrftime(safe, dt), true];
}

/** `sanitize_file_name_segment` (`naming.rs`): Windows-forbidden characters to `_`, trimmed. */
export function sanitizeFileNameSegment(raw: string): string {
    return rustTrim(raw.replace(/[/\\:*?"<>|]/g, "_"));
}
