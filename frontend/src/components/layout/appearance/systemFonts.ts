/**
 * Plain font helpers for the appearance panel: system font candidates, font family
 * parsing/normalization, canvas-based installed-font detection and export file names.
 */

export const COMMON_SYSTEM_FONT_CANDIDATES = [
    "Segoe UI",
    "Segoe UI Variable",
    "Arial",
    "Arial Nova",
    "Verdana",
    "Tahoma",
    "Trebuchet MS",
    "Calibri",
    "Cambria",
    "Corbel",
    "Candara",
    "Constantia",
    "Consolas",
    "Courier New",
    "Georgia",
    "Times New Roman",
    "Palatino Linotype",
    "Impact",
    "Franklin Gothic Medium",
    "Bahnschrift",
    "Yu Gothic UI",
    "Yu Gothic",
    "Meiryo",
    "MS Gothic",
    "MS UI Gothic",
    "Microsoft YaHei",
    "Microsoft JhengHei",
    "Malgun Gothic",
    "SimSun",
    "SimHei",
    "KaiTi",
    "PingFang SC",
    "PingFang TC",
    "PingFang HK",
    "Hiragino Sans",
    "Hiragino Kaku Gothic ProN",
    "Noto Sans",
    "Noto Sans CJK SC",
    "Noto Sans CJK TC",
    "Noto Sans CJK JP",
    "Noto Sans CJK KR",
    "Noto Serif",
    "Roboto",
    "Roboto Flex",
    "Roboto Condensed",
    "Open Sans",
    "Lato",
    "Inter",
    "Ubuntu",
    "Ubuntu Sans",
    "Cantarell",
    "Fira Sans",
    "Fira Code",
    "JetBrains Mono",
    "Source Sans 3",
    "Source Han Sans SC",
    "Source Han Sans TC",
    "Source Han Sans JP",
    "Source Han Sans KR",
    "Helvetica",
    "Helvetica Neue",
    "SF Pro Text",
    "SF Pro Display",
    "Avenir",
    "Avenir Next",
    "Menlo",
    "Monaco",
    "Geneva",
    "Marker Felt",
    "Optima",
    "Apple SD Gothic Neo",
    "Apple Color Emoji",
].sort((a, b) => a.localeCompare(b, undefined, { sensitivity: "base" }));

export function uniqueSortedStrings(values: Iterable<string>): string[] {
    return [...new Set([...values].map((value) => value.trim()).filter(Boolean))].sort((a, b) =>
        a.localeCompare(b, undefined, { sensitivity: "base" }),
    );
}

/**
 * 由主题名得到"可安全落盘的文件主名"。
 *
 * 【为什么要过滤】主题名是用户随便起的，可能含路径分隔符（`/`、`\`）或 Windows
 * 保留字符（`:` `*` `?` `"` `<` `>` `|`）。旧实现只把空白换成下划线，于是叫
 * 「a/b」的主题会让原生保存对话框把 `b.json` 当成另一个目录下的文件。
 * 空名/全非法字符时回退到一个固定名（不返回空串，否则后缀会变成纯 `.json`）。
 */
export function exportFileBaseName(themeName: string): string {
    const cleaned = themeName
        .replace(/[\\/:*?"<>|]/g, "_")
        .replace(/\s+/g, "_")
        .trim();
    return cleaned.length > 0 ? cleaned : "hifishifter-theme";
}

export function normalizeFontName(value: string): string {
    return value
        .trim()
        .replace(/^['"]|['"]$/g, "")
        .trim();
}

export function extractFontFamilies(value: string): string[] {
    return uniqueSortedStrings(
        value
            .split(",")
            .map((part) => normalizeFontName(part))
            .filter(
                (part) =>
                    part &&
                    !["sans-serif", "serif", "monospace", "system-ui"].includes(part.toLowerCase()),
            ),
    );
}

export function detectInstalledFontsFromCandidates(candidates: string[]): string[] {
    if (typeof document === "undefined") return [];

    const canvas = document.createElement("canvas");
    const context = canvas.getContext("2d");
    if (!context) return [];

    const sample = "mmmmmmmmmmlliWWWW1234567890AaBbCc中한あ";
    const baseFamilies = ["monospace", "sans-serif", "serif"] as const;
    const baselines = new Map<string, number>();

    for (const base of baseFamilies) {
        context.font = `72px ${base}`;
        baselines.set(base, context.measureText(sample).width);
    }

    return candidates.filter((candidate) => {
        const family = normalizeFontName(candidate);
        if (!family) return false;
        return baseFamilies.some((base) => {
            context.font = `72px "${family}", ${base}`;
            return context.measureText(sample).width !== baselines.get(base);
        });
    });
}
