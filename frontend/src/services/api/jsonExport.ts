/**
 * jsonExportApi: the only frontend entry for "save a JSON as a file" (goes through backend commands, not Blob downloads).
 * Design notes: docs/frontend/services/api/jsonExport.md
 */

import { invoke } from "../invoke";

export interface JsonExportResult {
    ok: boolean;
    /** 落盘路径（成功时存在）。 */
    path?: string;
    /** 用户在原生对话框里取消了 —— 不是错误，调用方不应报错。 */
    canceled?: boolean;
    error?: string;
}

/** 导出布局（视图 → 布局 → 导出布局...）。 */
export function exportLayoutJson(json: string): Promise<JsonExportResult> {
    return invoke("export_layout_json", json);
}

/**
 * 导出外观主题（视图 → 外观设置 → 导出）。
 *
 * @param defaultFileName 默认文件名（含扩展名）。主题名是用户起的、可能含非 ASCII，
 *   因此由前端给而不是后端写死。
 */
export function exportThemeJson(json: string, defaultFileName: string): Promise<JsonExportResult> {
    return invoke("export_theme_json", json, defaultFileName);
}

/**
 * 导出颤音预设（颤音预设管理器 → 「导出...」）。
 *
 * 与主题导出同一模式：默认文件名由前端给（预设名是用户起的，含非 ASCII，
 * 且需要先剔除文件系统的保留字符）。
 */
export function exportVibratoPresetsJson(
    json: string,
    defaultFileName: string,
): Promise<JsonExportResult> {
    return invoke("export_vibrato_presets_json", json, defaultFileName);
}
