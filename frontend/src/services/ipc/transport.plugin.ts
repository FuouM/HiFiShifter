// Plugin transport: the native plugin's WebView2 message bridge (`PluginHost`).

import { reportFrontendError } from "../frontendErrorLog";
import { getPluginHost, PluginInvokeError } from "../pluginHost";
import { markBackendTerminal, sessionTerminal } from "../sessionGate";
import { BackendInvokeError } from "./errors";
import { buildTauriArgs } from "./registry";
import type { Transport } from "./transport";

/** The plugin transport, or `null` outside the plugin form. */
export function pluginTransport(): Transport | null {
    const plugin = getPluginHost();
    if (!plugin) return null;
    return {
        mode: "plugin",
        async invoke<T>(method: string, args: unknown[]): Promise<T> {
            // 会话终态 ⇒ **本地失败**，不跨 IPC。
            //
            // 【为什么必须在最前面】终态是会话级事实：再问一万次也一样。此前每个调用点
            // 各自重试，实测在 Cubase 上把同一个终态错误问了 750 次，每次都跨一次 IPC 并
            // 序列化整条错误对象（含最长 4000 字符的栈）。闸门把这条通路整条关掉。
            const ended = sessionTerminal();
            if (ended) {
                throw new BackendInvokeError({
                    mode: "plugin",
                    method,
                    args,
                    cause: new Error(ended.message),
                    kind: "terminal",
                    code: ended.code,
                });
            }
            const mapped = buildTauriArgs(method, args);
            if (mapped && "__unwired" in mapped && args.length > 0) {
                throw new Error(
                    `Plugin backend: method not wired yet: ${method} (args: ${args.length})`,
                );
            }
            const named = mapped && "__unwired" in mapped ? undefined : mapped;
            try {
                return await plugin.invoke<T>(method, named);
            } catch (cause) {
                reportFrontendError(`Invoke failed: ${method}`, cause);
                // 后端的分类随回执传来；轮询方据此决定"停止重试"还是"稍后再来"。
                const kind = cause instanceof PluginInvokeError ? cause.kind : "transient";
                const code = cause instanceof PluginInvokeError ? cause.code : null;
                // 终态一次判定、全局生效：置位后所有后续插件调用本地失败，所有轮询停止。
                if (kind === "terminal") {
                    markBackendTerminal(
                        cause instanceof Error ? cause.message : String(cause),
                        code,
                    );
                }
                throw new BackendInvokeError({
                    mode: "plugin",
                    method,
                    args: named,
                    cause,
                    kind,
                    code,
                });
            }
        },
    };
}
