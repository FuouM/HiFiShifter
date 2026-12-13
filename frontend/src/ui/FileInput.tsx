/*
 * Hidden file-picker input primitive; clears `value` after selection, rendered by a resident host and triggered via ref.
 * On mobile it intercepts clicks and uses the native picker via `services/mobileFilePicker`.
 * Design notes: docs/frontend/ui/FileInput.md
 */
import type { RefObject } from "react";

import { frontendLog } from "../services/frontendLog";
import { pickFilesOnMobile, shouldUseNativePicker } from "../services/mobileFilePicker";

export interface AppFileInputProps {
    /**
     * 触发用的 ref。调用方 `inputRef.current?.click()` 打开选择框。
     *
     * 输入框必须由**常驻**组件渲染（不随触发它的菜单/弹层卸载），否则用户在系统
     * 文件对话框里点确定时，`change` 事件的接收方已经不在了。
     */
    inputRef: RefObject<HTMLInputElement | null>;
    /** 传给原生 `accept`。省略 = 接受任意文件。 */
    accept?: string;
    /** 允许多选。回调会一次收到全部文件。 */
    multiple?: boolean;
    /** 选中文件后的回调。**取消选择（空列表）不触发**。 */
    onFiles: (files: File[]) => void;
    /**
     * 选择器本身失败时的回调（移动端的原生选择器不可用 / 文件过大）。
     *
     * 【为什么与 `onFiles` 分开】"选完了"与"选不了"是两件事：前者交给业务处理，
     * 后者要让用户知道这个入口坏了。不给这个回调时退化成一条前端日志 ——
     * 至少不会变成"点了没反应"。
     */
    onError?: (error: Error) => void;
}

export function AppFileInput({ inputRef, accept, multiple, onFiles, onError }: AppFileInputProps) {
    const reportFailure = (error: unknown) => {
        const normalized = error instanceof Error ? error : new Error(String(error));
        frontendLog("error", "[AppFileInput] file picker failed", normalized);
        onError?.(normalized);
    };

    return (
        <input
            ref={inputRef}
            type="file"
            accept={accept}
            multiple={multiple}
            // 由触发按钮承担可访问名称；输入框本身不进 Tab 序、不被读出。
            className="hidden"
            tabIndex={-1}
            aria-hidden
            /*
             * 移动形态：拦下这次点击，改走原生选择器。
             *
             * 【为什么 `preventDefault` 是安全的】桌面形态直接返回，行为与引入本
             * 分支之前逐字节相同；移动形态上 WebView 本来就不会弹任何东西
             * （wry 没有 `onShowFileChooser`），拦下它只是让"点了没反应"变成
             * "真的选了文件"。
             */
            onClick={(event) => {
                if (!shouldUseNativePicker()) return;
                event.preventDefault();
                void pickFilesOnMobile({ accept, multiple })
                    .then((files) => {
                        if (files.length > 0) onFiles(files);
                    })
                    .catch(reportFailure);
            }}
            onChange={(event) => {
                const files = Array.from(event.target.files ?? []);
                /*
                 * 先清空再回调：清空 `value` 才会让"再次选同一个文件"重新触发
                 * `change`。顺序不能颠倒 —— 回调里若同步抛出，`value` 就再也没机会
                 * 被清掉，此后这个输入框会一直静默。
                 */
                event.target.value = "";
                if (files.length > 0) onFiles(files);
            }}
        />
    );
}
