/**
 * Press-and-hold repeat hook: delay then fixed interval, like keyboard auto-repeat.
 * Pointer fires immediately on pointerdown; keyboard fires on click with `detail === 0`; pointer is captured.
 * Design notes: docs/frontend/ui/useRepeatPress.md
 */
import {
    useCallback,
    useEffect,
    useRef,
    type PointerEvent as ReactPointerEvent,
    type MouseEvent as ReactMouseEvent,
} from "react";

/** 长按进入重复前的等待（ms）：短于它的按下视为"点一下"。 */
export const REPEAT_PRESS_DELAY_MS = 320;

/** 重复间隔（ms）。 */
export const REPEAT_PRESS_INTERVAL_MS = 70;

export interface RepeatPressOptions {
    /** 触发一次动作（短按一次、长按每帧一次）。 */
    onTrigger: () => void;
    disabled?: boolean;
    /** 首次重复前的等待；省略用 `REPEAT_PRESS_DELAY_MS`。 */
    delayMs?: number;
    /** 重复间隔；省略用 `REPEAT_PRESS_INTERVAL_MS`。 */
    intervalMs?: number;
}

/** 摊给按钮的事件处理器（`<AppButton {...useRepeatPress(...)} />`）。 */
export interface RepeatPressHandlers {
    onPointerDown: (event: ReactPointerEvent<HTMLElement>) => void;
    onPointerUp: () => void;
    onPointerCancel: () => void;
    onLostPointerCapture: () => void;
    onClick: (event: ReactMouseEvent<HTMLElement>) => void;
}

export function useRepeatPress({
    onTrigger,
    disabled = false,
    delayMs = REPEAT_PRESS_DELAY_MS,
    intervalMs = REPEAT_PRESS_INTERVAL_MS,
}: RepeatPressOptions): RepeatPressHandlers {
    /*
     * 最新回调经 ref 转发：调用方几乎总是传内联箭头函数（每次渲染都是新身份），
     * 直接依赖它会让处理器反复重建、把进行中的重复打断。写入放在 effect 里
     * （而不是渲染期），与 `useFrameCommitter` 的处理一致。
     */
    const triggerRef = useRef(onTrigger);
    useEffect(() => {
        triggerRef.current = onTrigger;
    });

    const timersRef = useRef<{ delay: number | null; interval: number | null }>({
        delay: null,
        interval: null,
    });

    const stop = useCallback(() => {
        const timers = timersRef.current;
        if (timers.delay != null) {
            window.clearTimeout(timers.delay);
            timers.delay = null;
        }
        if (timers.interval != null) {
            window.clearInterval(timers.interval);
            timers.interval = null;
        }
    }, []);

    // 卸载时清干净：留着的 interval 会打到已卸载的父组件上。
    useEffect(() => stop, [stop]);

    const onPointerDown = useCallback(
        (event: ReactPointerEvent<HTMLElement>) => {
            if (disabled || event.button !== 0) return;
            // 短按立即执行一次：不等 click，手感才"跟手"。
            triggerRef.current();
            try {
                event.currentTarget.setPointerCapture(event.pointerId);
            } catch {
                // 环境不支持指针捕获（如测试环境）：退回普通 pointerup 路径。
            }
            stop();
            timersRef.current.delay = window.setTimeout(() => {
                timersRef.current.delay = null;
                timersRef.current.interval = window.setInterval(
                    () => triggerRef.current(),
                    intervalMs,
                );
            }, delayMs);
        },
        [disabled, delayMs, intervalMs, stop],
    );

    const onClick = useCallback(
        (event: ReactMouseEvent<HTMLElement>) => {
            if (disabled) return;
            // 指针点击（detail ≥ 1）已在 pointerdown 触发过；这里只接键盘激活。
            if (event.detail > 0) return;
            triggerRef.current();
        },
        [disabled],
    );

    return {
        onPointerDown,
        onPointerUp: stop,
        onPointerCancel: stop,
        onLostPointerCapture: stop,
        onClick,
    };
}
