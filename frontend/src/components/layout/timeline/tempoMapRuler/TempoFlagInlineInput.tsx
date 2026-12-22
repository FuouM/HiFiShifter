/**
 * Inline text box of a tempo-map flag (edit state): Enter commits, Esc cancels, dragging
 * out of the box turns into a flag drag, right-click opens the change-point dialog.
 */

import type React from "react";
import type { TempoPoint } from "../../../../utils/tempoMap";

export interface TempoFlagInlineInputProps {
    point: TempoPoint;
    isFirst: boolean;
    /** Stable callback ref (also attaches the non-passive wheel listener). */
    inputRef: (element: HTMLInputElement | null) => void;
    editingText: string;
    onEditingTextChange: (text: string) => void;
    onCommit: () => void;
    onCancel: () => void;
    onStartDragProbe: (
        point: TempoPoint,
        isFirst: boolean,
        e: React.PointerEvent<HTMLInputElement>,
    ) => void;
    onArmDrag: (point: TempoPoint, clientX: number) => void;
    onOpenDialog: () => void;
}

/** 标签的内联输入框（输入编辑状态）。 */
export function TempoFlagInlineInput({
    point,
    isFirst,
    inputRef,
    editingText,
    onEditingTextChange,
    onCommit,
    onCancel,
    onStartDragProbe,
    onArmDrag,
    onOpenDialog,
}: TempoFlagInlineInputProps) {
    return (
        <input
            ref={inputRef}
            autoFocus
            value={editingText}
            onChange={(e: React.ChangeEvent<HTMLInputElement>) =>
                onEditingTextChange(e.target.value)
            }
            onFocus={(e) => e.target.select()}
            onKeyDown={(e: React.KeyboardEvent<HTMLInputElement>) => {
                e.stopPropagation();
                if (e.key === "Enter") {
                    e.preventDefault();
                    onCommit();
                } else if (e.key === "Escape") {
                    e.preventDefault();
                    onCancel();
                }
            }}
            onBlur={onCommit}
            onPointerDown={(e) => {
                e.stopPropagation();
                if (isFirst || e.button !== 0) return;
                // 已有选中字符时，阻止 WebView2 的原生
                // “拖拽选中文本”（否则 pointermove 会被
                // 原生拖拽吞掉，拖拽判定失效）。
                const inputEl = e.currentTarget;
                if (inputEl.selectionStart !== inputEl.selectionEnd) {
                    e.preventDefault();
                }
                // 指针越出输入框边界时判定为“拖动标签”：
                // 确认编辑并从当前指针位置开始拖拽该标签。
                onStartDragProbe(point, isFirst, e);
            }}
            onDragStart={(e) => {
                // 兜底：部分内核路径仍会触发原生文本拖拽的
                // dragstart —— 取消原生拖拽并直接判定为
                // “拖动标签”（确认编辑 + 开始拖拽）。
                if (isFirst) return;
                e.preventDefault();
                onArmDrag(point, e.clientX);
            }}
            onMouseDown={(e) => e.stopPropagation()}
            onContextMenu={(e) => {
                // 右键输入框 → 打开“速度映射变化点”编辑窗口
                // （参数继承自输入框内容，确认后一步撤销）。
                e.preventDefault();
                e.stopPropagation();
                onOpenDialog();
            }}
            onDoubleClick={(e) => e.stopPropagation()}
            className="text-qt-3xs leading-[11px] font-medium rounded-[2px] outline-hidden border-none"
            style={{
                backgroundColor: "var(--qt-panel)",
                color: "var(--qt-text)",
                width: Math.max(40, editingText.length * 6 + 18),
                padding: "0 4px",
                height: 15,
                boxShadow: "inset 0 0 0 1px color-mix(in srgb, var(--qt-border) 70%, transparent)",
            }}
        />
    );
}
