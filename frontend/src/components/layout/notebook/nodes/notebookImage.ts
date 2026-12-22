/*
 * `image` node (notebook version) on top of the official TipTap `image`.
 * Width has a single source (the `width` attr); `#w=<px>` is added back only when serialising.
 * Design notes: docs/frontend/components/layout/notebook/nodes/notebookImage.md
 */

import Image, { type ImageOptions } from "@tiptap/extension-image";
import { ReactNodeViewRenderer } from "@tiptap/react";

import { assetWidthFromSrc, stripWidthFragment, withWidthFragment } from "../assetRef";
import { NotebookImageNodeView } from "../NotebookImageNodeView";

interface MarkdownState {
    write: (text: string) => void;
    esc: (text: string) => string;
}

export const NotebookImage = Image.extend({
    addOptions(): ImageOptions {
        return {
            ...(this.parent?.() as ImageOptions),
            // 内嵌模式（data URI）与从网页粘贴的图片都需要它。
            allowBase64: true,
            HTMLAttributes: { class: "hs-notebook-image" },
        };
    },

    addAttributes() {
        return {
            ...this.parent?.(),
            src: {
                default: null,
                // 正文里的 `#w=` 归 width 属性管，src 保持干净。
                parseHTML: (element) =>
                    stripWidthFragment(element.getAttribute("src") ?? "") || null,
            },
            width: {
                default: null,
                parseHTML: (element) => {
                    const explicit = element.getAttribute("width");
                    if (explicit) {
                        const parsed = Number.parseInt(explicit, 10);
                        if (Number.isFinite(parsed) && parsed > 0) return parsed;
                    }
                    // 兼容手写的 `![x](hifi-asset://id.webp#w=640)`。
                    return assetWidthFromSrc(element.getAttribute("src") ?? "") ?? null;
                },
            },
        };
    },

    addStorage() {
        return {
            markdown: {
                serialize(
                    state: MarkdownState,
                    node: {
                        attrs: {
                            src?: string;
                            alt?: string;
                            title?: string;
                            width?: number | null;
                        };
                    },
                ) {
                    const src = withWidthFragment(node.attrs.src ?? "", node.attrs.width);
                    const alt = state.esc(node.attrs.alt ?? "");
                    const title = node.attrs.title
                        ? ` "${String(node.attrs.title).replace(/"/g, '\\"')}"`
                        : "";
                    // 圆括号会截断链接目标，转义掉（与 prosemirror-markdown 默认行为一致）。
                    state.write(`![${alt}](${src.replace(/[()]/g, "\\$&")}${title})`);
                },
            },
        };
    },

    addNodeView() {
        return ReactNodeViewRenderer(NotebookImageNodeView);
    },
});
