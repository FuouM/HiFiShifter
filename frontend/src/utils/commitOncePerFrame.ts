/**
 * Frame-coalesced commit: at most one commit per frame during continuous gestures, committing the last value.
 * Design notes: docs/frontend/utils/commitOncePerFrame.md
 */
export interface FrameCommitter<T> {
    /** 记下最新值，并确保本帧会有一次提交（同一帧内的多次调用只提交最后一次）。 */
    schedule(value: T): void;
    /** 立即提交挂起的值（手势结束 / 卸载 / 需要同步读取最终值前调用）。 */
    flush(): void;
    /** 丢弃挂起的值，不提交（卸载时若不想再触碰 store）。 */
    cancel(): void;
    /** 是否有挂起的值尚未提交。 */
    isPending(): boolean;
}

/** 帧调度器（默认走 rAF；测试可注入）。 */
export interface FrameScheduler {
    request(callback: () => void): number;
    cancel(handle: number): void;
}

const rafScheduler: FrameScheduler = {
    request: (callback) =>
        typeof requestAnimationFrame === "function"
            ? requestAnimationFrame(callback)
            : (setTimeout(callback, 16) as unknown as number),
    cancel: (handle) => {
        if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(handle);
        else clearTimeout(handle);
    },
};

/**
 * 创建一个帧合并提交器。
 *
 * @param commit 真正执行提交的回调（每帧最多调用一次）。
 * @param scheduler 帧调度器；缺省用 rAF（非浏览器环境退化为 16ms 定时器）。
 * @returns 提交器句柄。
 */
export function createFrameCommitter<T>(
    commit: (value: T) => void,
    scheduler: FrameScheduler = rafScheduler,
): FrameCommitter<T> {
    // 用对象包一层：`T` 本身可能是 `null`，需要区分"没有挂起值"与"挂起值是 null"。
    let pending: { value: T } | null = null;
    let handle: number | null = null;
    // 每次调度都带一个独立令牌。cancel / flush 后浏览器仍可能投递已排队的
    // rAF 回调；旧令牌一律作废，绝不让它提前提交新一轮挂起值或抢占新帧。
    let activeToken: object | null = null;

    const run = (token: object | null) => {
        if (token === null || token !== activeToken) return;
        activeToken = null;
        handle = null;
        const next = pending;
        pending = null;
        if (next === null) return;
        commit(next.value);
        // 提交期间又 schedule 了新的值：再排一帧（绝不在同一帧里递归提交）。
        if (pending !== null && handle === null) {
            const nextToken = {};
            activeToken = nextToken;
            handle = scheduler.request(() => run(nextToken));
        }
    };
    return {
        schedule(value: T) {
            pending = { value };
            if (handle !== null) return;
            const token = {};
            activeToken = token;
            handle = scheduler.request(() => run(token));
        },
        flush() {
            if (handle !== null) scheduler.cancel(handle);
            handle = null;
            run(activeToken);
        },
        cancel() {
            if (handle !== null) scheduler.cancel(handle);
            activeToken = null;
            handle = null;
            pending = null;
        },
        isPending() {
            return pending !== null;
        },
    };
}
