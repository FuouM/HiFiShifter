/*
 * Writes the notebook selection to the system clipboard for the context menu's "Cut / Copy".
 * Reads ProseMirror state (not focus or DOM selection); prefers `navigator.clipboard.write`.
 * Design notes: docs/frontend/components/layout/notebook/notebookClipboardWrite.md
 */

import { getHTMLFromFragment, type Editor } from "@tiptap/core";

import { copyTextToClipboard } from "../../../utils/copyText";
import { computeClipboardFlavors } from "./notebookClipboard";

/** 复制内容的 flavor 来源：与编辑器内复制共用同一份设置契约。 */
export interface NotebookCopySettings {
    copyFormat: string;
    copyPlainTextAs: string;
}

/** 复制内容的 flavor 来源：覆盖 `copyFormat`，用于"复制为 Markdown / 纯文本"。 */
export type NotebookCopyFlavorOverride = "markdown" | "text";

/**
 * 把当前选区写进系统剪贴板。
 *
 * @param editor 编辑器实例（只读它的 state）。
 * @param settings 复制设置（决定写哪些 flavor）。
 * @param override 单次覆盖：菜单的"复制为 Markdown / 复制为纯文本"用它把
 *   `copyFormat` 顶掉一次，而**不改设置** —— 用户想这一次只要源码，不该顺手
 *   改掉他所有复制行为。
 * @returns 是否写入成功。空选区返回 `false`（调用方据此禁用菜单项）。
 */
export async function writeNotebookSelection(
    editor: Editor,
    settings: NotebookCopySettings,
    override?: NotebookCopyFlavorOverride,
): Promise<boolean> {
    if (editor.isDestroyed) return false;
    const { state } = editor;
    if (state.selection.empty) return false;

    const effective: NotebookCopySettings = override
        ? { copyFormat: override, copyPlainTextAs: override }
        : settings;
    const flavors = computeClipboardFlavors(editor, effective);

    const html = flavors.keepHtml ? selectionHtml(editor) : null;
    const wrote = await writeFlavors({
        plainText: flavors.plainText,
        html,
        markdown: flavors.markdown,
    });
    if (wrote) return true;

    // 多 flavor 通道不可用（旧 WebView / 非安全上下文）：退回纯文本。
    return copyTextToClipboard(flavors.plainText);
}

/** 取选区的 HTML。编辑器正在重建时返回 null（少写一个 flavor，不打断复制）。 */
function selectionHtml(editor: Editor): string | null {
    try {
        const { from, to } = editor.state.selection;
        const slice = editor.state.doc.cut(from, to);
        return getHTMLFromFragment(slice.content, editor.schema);
    } catch {
        return null;
    }
}

/** 一次写入多个 flavor。任一步不可用即返回 false，由调用方兜底。 */
async function writeFlavors(flavors: {
    plainText: string;
    html: string | null;
    markdown: string | null;
}): Promise<boolean> {
    if (typeof ClipboardItem === "undefined") return false;
    const clipboard = navigator.clipboard;
    if (!clipboard || typeof clipboard.write !== "function") return false;

    try {
        const entries: Record<string, Blob> = {
            // `text/plain` 必须有：没有它，只认纯文本的应用会粘贴出空内容。
            "text/plain": new Blob([flavors.plainText], { type: "text/plain" }),
        };
        if (flavors.html) {
            entries["text/html"] = new Blob([flavors.html], { type: "text/html" });
        }
        if (flavors.markdown) {
            // 非标准但无害：不认它的应用会忽略这个 flavor，认它的（Markdown
            // 编辑器、聊天窗口）能拿到未经 HTML 转换的源码。
            entries["text/markdown"] = new Blob([flavors.markdown], { type: "text/markdown" });
        }
        await clipboard.write([new ClipboardItem(entries)]);
        return true;
    } catch {
        return false;
    }
}
