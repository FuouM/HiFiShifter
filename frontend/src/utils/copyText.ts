/**
 * Writes plain text to the system clipboard, native channel first, then two browser fallbacks.
 * Returns success; never throws.
 * Design notes: docs/frontend/utils/copyText.md
 */
import { buildTauriArgs } from "../services/invoke";
import { getPluginHost } from "../services/pluginHost";
import { frontendLog } from "../services/frontendLog";

/** 与两个宿主的 `write_clipboard_text` 返回结构同形。 */
interface ClipboardTextResult {
    ok: boolean;
    error?: string;
}

/**
 * 原生通道：插件走 WebView2 消息口，独立 App 走 Tauri core.invoke。
 *
 * 【为什么不经通用 invoke()】通用层在两者都缺席时会等 pywebview 最多 1.5 秒，
 * 而「复制」是用户手势驱动的即时动作；纯浏览器预览必须立刻走 WebView API。
 * 这里只认两个真实宿主（与 frontendLog 的零日志 IPC 同一形态），参数映射仍
 * 复用 `buildTauriArgs`，不手抄第二份协议。
 */
async function nativeWrite(text: string): Promise<ClipboardTextResult | null> {
    const mapped = buildTauriArgs("write_clipboard_text", [text]);
    const args = mapped && "__unwired" in mapped ? undefined : (mapped ?? undefined);
    try {
        const plugin = getPluginHost();
        if (plugin) {
            return await plugin.invoke<ClipboardTextResult>("write_clipboard_text", args);
        }
        const tauri = window as unknown as {
            __TAURI__?: {
                core?: {
                    invoke?: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
                };
                invoke?: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
            };
        };
        const invokeFn = tauri.__TAURI__?.core?.invoke ?? tauri.__TAURI__?.invoke;
        if (typeof invokeFn === "function") {
            return await invokeFn<ClipboardTextResult>("write_clipboard_text", args);
        }
    } catch (error) {
        // 原生通道抛错时仍可尝试浏览器 API；诊断留给统一日志通道。
        frontendLog("warn", "Native clipboard text write failed", error);
    }
    return null;
}

/** 浏览器预览 / 原生通道缺席时的最后兜底。 */
async function browserWrite(text: string): Promise<boolean> {
    try {
        await navigator.clipboard.writeText(text);
        return true;
    } catch {
        try {
            const textarea = document.createElement("textarea");
            textarea.value = text;
            textarea.style.position = "fixed";
            textarea.style.opacity = "0";
            document.body.appendChild(textarea);
            textarea.select();
            const ok = document.execCommand("copy");
            textarea.remove();
            return ok;
        } catch {
            return false;
        }
    }
}

export async function copyTextToClipboard(text: string): Promise<boolean> {
    if (!text) return false;
    const native = await nativeWrite(text);
    if (native?.ok) return true;
    // 原生通道明确拒答时浏览器 API 多半同样拿不到权限，仍试一次，把
    // "确实拿不到"与"从未尝试"区分开；纯浏览器预览里 native 为 null。
    return browserWrite(text);
}
