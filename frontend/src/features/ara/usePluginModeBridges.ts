/**
 * Plugin-only (ARA / host-embedded) bridges of the app shell: owned-stroke
 * publishing, editor-route notice, page-ready and heap reports, pushed
 * transport samples and native file drops. All are no-ops in the standalone app.
 */
import { useEffect, useState } from "react";
import { useAppDispatch, useAppSelector } from "../../app/hooks";
import { store } from "../../app/store";
import type { MessageKey } from "../../i18n/messages";
import { subscribeEditorRouteNotice } from "../../services/editorRoute";
import { isPluginMode } from "../../services/hostCapabilities";
import {
    collectOwnedStrokes,
    hostKeyRelayEnv,
    publishOwnedStrokes,
} from "../../services/hostKeyRelay";
import { getPluginHost } from "../../services/pluginHost";
import { useHostEvent } from "../../shell/backendEvents/useHostEvent";
import type { ShowNotice } from "../../shell/useStatusNotice";
import { selectMergedKeybindings } from "../keybindings/keybindingsSlice";
import {
    transportPushed,
    type TransportSample,
} from "../session/sessionSlice/extraReducers/transport";
import {
    importAudioAtPosition,
    importMultipleAudioAtPosition,
} from "../session/thunks/importThunks";
import { selectPlayheadSec } from "../session/selectors/transport";
import { selectSelectedTrackId } from "../session/selectors/selection";

export interface PluginModeBridgesOptions {
    showNotice: ShowNotice;
    t: (key: MessageKey) => string;
}

export function usePluginModeBridges({ showNotice, t }: PluginModeBridgesOptions): void {
    const dispatch = useAppDispatch();
    // The mount-time answer, as the former mount-only effects read it.
    const [pluginModeAtMount] = useState(isPluginMode);

    /*
     * 宿主专属快捷键：把"插件自己占用"的按键集合推给原生。
     *
     * 【为什么原生需要它】让路的方向是"未绑定的键归宿主"，而"未绑定"是一个没法枚举的
     * 补集。反过来，"插件占用了哪些键"恰好是有限的、且前端本来就算得出来（合并后的
     * 键位表）。原生据此拒绝"页面借宿主的手按一个它自己也在用的键" —— 最坏的情形是
     * `Delete`：插件删片段，宿主删它自己的对象。
     *
     * 【为什么也监听 bootstrap 变化】`isPluginMode` 在视图形态确定后才稳定，而绑定
     * 发生在窗口打开之后 —— 只在挂载时算一次会把它永久冻结成"还没就绪"的那个答案。
     */
    const mergedKeybindings = useAppSelector(selectMergedKeybindings);
    useEffect(() => {
        if (!isPluginMode()) return;
        const publish = () => {
            publishOwnedStrokes(collectOwnedStrokes(mergedKeybindings, hostKeyRelayEnv()));
        };
        publish();
        window.addEventListener("hfs-plugin-bootstrap-changed", publish);
        return () => window.removeEventListener("hfs-plugin-bootstrap-changed", publish);
    }, [mergedKeybindings]);

    /*
     * 编辑器路由确定失败（宿主没有把视图连到处理器）。
     *
     * 【为什么必须说一句话】这一条失败的表现是**时间轴完全空白**——不是报错对话框，
     * 是一块什么都没有的界面。用户能做的只有猜。后端已经把原因算出来了
     * （无活实例 / 多个活实例 / 宿主拒绝消息），这里把它摊到状态栏上。
     *
     * 【为什么只说一次】后端只在结论落定时发一次事件；重复提示只会变成噪声。
     */
    useEffect(() => {
        if (!isPluginMode()) return;
        return subscribeEditorRouteNotice(() => {
            showNotice(
                t("editor_route_unavailable"),
                8000,
                "warning",
                t("editor_route_unavailable_hint"),
            );
        });
    }, [showNotice, t]);

    /*
     * 页面就绪上报：让原生侧知道"这套 UI 真的跑起来了"。
     *
     * 【为什么需要它】macOS / Linux 的 WebKit 平台由原生注入一段垫片才有
     * `chrome.webview`（见 `editor/gui/bridge.js`）。页面到底有没有跑起来，只有页面
     * 自己说一句话才算数 —— 否则"白屏"在宿主侧只表现为"面板是空的"，日志里一行都没有。
     * 原生侧收到后打一行 `[gui] page ready after {n}ms`。
     *
     * 【为什么吞掉错误】旧版原生侧没有这条命令（比如 Windows 的构建落后一个版本）。
     * 一条诊断消息的失败绝不该冒到用户面前。
     */
    useEffect(() => {
        if (!isPluginMode()) return;
        void getPluginHost()
            ?.invoke("plugin_ready")
            .catch(() => undefined);
    }, []);

    /*
     * 页面内存自报：让原生侧看得见"渲染进程的堆在往哪走"。
     *
     * 【为什么必须由页面报】Chromium 的 JS 堆只有页面自己看得见；`performance.memory`
     * 是唯一不需要 DevTools 协议的来源。此前原生侧对这块内存**完全盲** —— 用户报的
     * Out of Memory 在插件日志里连一行都没有。
     *
     * 【为什么是 15 s】它是趋势读数而不是实时读数：更密只会把诊断文件刷满，更疏则会在
     * 一次持续数分钟的爬升里只剩两三个点。
     *
     * 【为什么用 setInterval 而不是 requestAnimationFrame】窗口被遮挡或最小化时 rAF 会
     * 停，而内存爬升不会 —— 恰恰是"开着但没人看"的那段时间最容易涨。
     *
     * 【为什么读不到就什么都不发】没有 `performance.memory` 时发全零会让曲线看起来像
     * "内存掉到 0"，比没有读数更误导。
     */
    useEffect(() => {
        if (!isPluginMode()) return;
        const host = getPluginHost();
        if (!host) return;
        const report = () => {
            const memory = (
                performance as Performance & {
                    memory?: { usedJSHeapSize: number; totalJSHeapSize: number };
                }
            ).memory;
            if (!memory || !Number.isFinite(memory.usedJSHeapSize)) return;
            void host
                .invoke("plugin_heap", {
                    usedBytes: memory.usedJSHeapSize,
                    totalBytes: memory.totalJSHeapSize,
                    // DOM 节点数是"界面自己长胖"的独立证据：堆在涨而节点数不变，
                    // 说明是数据对象在累积；两者一起涨才是渲染层的形状。
                    nodes: document.getElementsByTagName("*").length,
                    // 资源条目数（脚本 / 字体 / 图片）。缓冲区上限 250，所以它只回答
                    // "加载过多少"这一件事。
                    resources: performance.getEntriesByType("resource").length,
                })
                .catch(() => undefined);
        };
        report();
        const timer = setInterval(report, 15_000);
        return () => clearInterval(timer);
    }, []);

    /*
     * 宿主传输推送：宿主侧的视图定时器每 20 ms 读一次原子时钟，**变了就发一条事件**。
     *
     * 【为什么不再靠轮询】轮询是"请求-响应"：一次慢回执、一次在途去重、一次乱序丢弃，
     * 任何一环都会变成用户看得见的一次停顿。推送把那一段往返整个删掉，于是"跳到位
     * 之后卡一会儿"这类症状从链路上消失，而不是被调参掩盖。
     *
     * 【为什么是 plugin-only】独立 App 的传输在本进程里，没有宿主定时器可挂 ——
     * 那边继续用轮询（见 `useTransportPolling` 的常驻采样）。
     */
    useHostEvent<TransportSample>(
        "transport",
        (event) => {
            if (event.payload) dispatch(transportPushed(event.payload));
        },
        pluginModeAtMount,
    );

    /*
     * 原生拖放：把"拖进窗口的文件"变成一次普通导入。
     *
     * 【为什么路径只能由原生给】WebKit 的 `File` 没有磁盘路径（沙箱），所以拖进来的
     * 文件在页面侧只是一坨字节。macOS / Linux 的原语接 `NSDraggingDestination` /
     * `drag-data-received`，把真实路径作为 `native_drop` 事件推上来（见
     * `editor/gui/macos.rs` 与 `linux.rs`）。Windows 走的是 WebView2 的
     * `AdditionalObjects`，那条路在原生侧就改写成 `import_audio_item`，不会到这里。
     *
     * 【为什么落点是播放头】原生交得出"拖进来的是什么文件"，交不出"落在时间线第几秒"
     * —— 拖动根本没进 DOM，没有坐标可算。播放头 + 当前选中轨道是唯一能预期的答案，
     * 也与"文件菜单导入"完全一致。
     *
     * 插件形态下 `pluginHost` 在 dispose 之后（pagehide、会话终态、热重载窗口）会拒绝
     * listen —— `useHostEvent` 接住该拒绝，不会进全局 unhandledrejection 上报。
     */
    useHostEvent<{ paths?: unknown }>(
        "native_drop",
        (event) => {
            const paths = Array.isArray(event.payload?.paths)
                ? event.payload.paths.filter(
                      (path): path is string => typeof path === "string" && path.length > 0,
                  )
                : [];
            if (paths.length === 0) return;
            const state = store.getState();
            const startSec = selectPlayheadSec(state) ?? 0;
            // 【"没选中轨" = 未指定，不是"新建轨"】`null` 在这条链上专指"显式新建"
            // （见 `importAudioAtPosition` 的三态说明）；拖放落点没有指定轨道时必须留空，
            // 否则插件里每拖一个文件就多一条宿主轨。
            const trackId = selectSelectedTrackId(state) ?? undefined;
            if (paths.length === 1) {
                void dispatch(importAudioAtPosition({ audioPath: paths[0], trackId, startSec }));
            } else {
                void dispatch(
                    importMultipleAudioAtPosition({
                        audioPaths: paths,
                        mode: "across-tracks",
                        trackId,
                        startSec,
                    }),
                );
            }
        },
        pluginModeAtMount,
    );
}
