/**
 * Toolbar-only SVG icons: metronome, undo and redo.
 */
/** 节拍器图标（机身 + 摆锤；与 TempoMapCornerButton 的节拍器造型一致）。 */
export function MetronomeIcon() {
    return (
        <svg width="15" height="15" viewBox="0 0 16 16" fill="none" aria-hidden="true">
            {/* 节拍器机身（梯形轮廓） */}
            <path
                d="M5.6 2.2 H10.4 L13 13.4 H3 Z"
                stroke="currentColor"
                strokeWidth="1.1"
                strokeLinejoin="round"
            />
            {/* 摆锤 */}
            <path
                d="M8 11.2 L11 4.4"
                stroke="currentColor"
                strokeWidth="1.2"
                strokeLinecap="round"
            />
            {/* 配重圆点 */}
            <circle cx="11" cy="4.4" r="1.1" fill="currentColor" />
        </svg>
    );
}

/** 撤销图标：钩形弧线箭头（左向），DAW 惯用造型（Lucide undo-2）。 */
export function UndoIcon() {
    return (
        <svg
            width="15"
            height="15"
            viewBox="0 0 24 24"
            fill="none"
            aria-hidden="true"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
        >
            <path d="M9 14 4 9l5-5" />
            <path d="M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5a5.5 5.5 0 0 1-5.5 5.5H11" />
        </svg>
    );
}

/** 重做图标：撤销的镜像（右向钩形，Lucide redo-2）。 */
export function RedoIcon() {
    return (
        <svg
            width="15"
            height="15"
            viewBox="0 0 24 24"
            fill="none"
            aria-hidden="true"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
        >
            <path d="m15 14 5-5-5-5" />
            <path d="M20 9H9.5A5.5 5.5 0 0 0 4 14.5A5.5 5.5 0 0 0 9.5 20H13" />
        </svg>
    );
}
