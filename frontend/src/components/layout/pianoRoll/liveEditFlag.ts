/**
 * The parameter editor's "stroke in progress" flag, with a true→false edge callback.
 * Every `current = false` write fires `onEnd`, so deferred fetches are never missed.
 * Design notes: docs/frontend/components/layout/pianoRoll/liveEditFlag.md
 */
export interface LiveEditFlag {
    current: boolean;
}

/**
 * 创建标志。
 *
 * @param onEnd `true → false` 边沿回调（笔画结束）。同一时刻只会在边沿触发一次；
 *   重复写 `false`、或写 `true` 均不触发。
 */
export function createLiveEditFlag(onEnd: () => void): LiveEditFlag {
    let value = false;
    return {
        get current(): boolean {
            return value;
        },
        set current(next: boolean) {
            if (value && !next) {
                // 先落值，再回调（见模块头说明）。
                value = false;
                onEnd();
                return;
            }
            value = next;
        },
    };
}
