/**
 * Session gate: one-way, global terminal-state stop for the backend edit session; after it falls, plugin calls fail locally without IPC.
 * Design notes: docs/frontend/services/sessionGate.md
 */

/**
 * 后端协议码，与 `backend/hifishifter-host-channel/src/lib.rs` 的 `error_code` 一一对应。
 *
 * 【为什么在前端也写一份】它是**协议承诺**（只增不改）。前端按码分支（例如区分
 * "会话已结束"与"宿主从未绑定 ARA"），不解析错误文本 —— 与 `pluginHost.ts` 里
 * "调用方按 kind 决策，不解析错误文本"是同一条纪律的延伸。
 */
export const ERROR_CODE = {
    /** 编辑文档已关闭。 */
    DOCUMENT_CLOSED: 1,
    /** FX 处理器（组件）已销毁。 */
    FX_PROCESSOR_CLOSED: 2,
    /** 编辑器视图不存在或身份未知。 */
    VIEW_CLOSED_OR_UNKNOWN: 3,
    /** 视图身份与会话不匹配。 */
    VIEW_IDENTITY_MISMATCH: 4,
    /** 请求排队期间编辑路由已改变。 */
    ROUTE_CHANGED_WHILE_QUEUED: 5,
    /** 编辑路由属于另一份文档。 */
    ROUTE_OTHER_DOCUMENT: 6,
    /** 编辑租约已被撤销。 */
    LEASE_REVOKED: 7,
    /** 插件实例已关闭。 */
    INSTANCE_CLOSED: 8,
    /** 宿主从未把本实例绑定到 ARA 文档。 */
    ARA_NOT_BOUND: 9,
} as const;

export type SessionTerminal = {
    /** 协议码；旧后端不带时为 `null`（此时只能按文本展示，不能按码分支）。 */
    code: number | null;
    /** 后端原始错误串（仅用于展示与日志）。 */
    message: string;
};

let terminal: SessionTerminal | null = null;
const listeners = new Set<() => void>();

/**
 * 启动宽限：编辑器视图刚创建时，文档可能正在被宿主重建。
 *
 * 【为什么只对 `DOCUMENT_CLOSED` 生效】它是重开工程时唯一会**暂时**出现的终态码：
 * 宿主先销毁旧文档、再创建新文档，中间任何一次查询都会看到"文档已关闭"。真正的
 * 组件销毁（`FX_PROCESSOR_CLOSED`）与实例关闭（`INSTANCE_CLOSED`）不会自愈，仍然
 * 立即置位。宽限过后再看到 `DOCUMENT_CLOSED` 就按真终态处理。
 *
 * 【为什么需要它】闸门一旦置位就不可逆；一次启动窗口里的假终态会让整个界面永远
 * 停在"会话不可用"，而宿主其实几秒后就把新文档送来了。
 */
const STARTUP_GRACE_MS = 15_000;
/** 测试里默认关闭；生产里从视图创建开始计时。 */
let startupGraceMs = import.meta.env.MODE === "test" ? 0 : STARTUP_GRACE_MS;
const pageStartedAt = typeof performance !== "undefined" ? performance.now() : 0;

function withinStartupGrace(code: number | null): boolean {
    if (code !== ERROR_CODE.DOCUMENT_CLOSED || startupGraceMs <= 0) return false;
    if (typeof performance === "undefined") return false;
    return performance.now() - pageStartedAt < startupGraceMs;
}

function notify(): void {
    for (const listener of Array.from(listeners)) {
        try {
            listener();
        } catch {
            // 订阅者自身出错不得影响闸门状态（与 `pluginHost` 的事件派发同一纪律）。
        }
    }
}

/**
 * 标记会话进入终态。幂等：第一次之后不再改变（终态不会"更终态"）。
 *
 * 【为什么要保留第一条】第一条终态携带的**协议码**决定界面给出哪一句指引
 * （"关窗重开" vs "宿主尚未接入 ARA"）。后到的终态只会是同一个会话的连带失败，
 * 覆盖它会让指引漂移。
 */
export function markBackendTerminal(message: string, code?: number | null): void {
    if (terminal) return;
    const codeOrNull = typeof code === "number" ? code : null;
    // 【为什么在置位前拦截】启动窗口里的 `DOCUMENT_CLOSED` 是宿主重建文档的瞬态；
    // 置位后不可逆，拦在这里是唯一不会让界面永久卡死的位置。
    if (withinStartupGrace(codeOrNull)) return;
    terminal = { code: codeOrNull, message };
    notify();
}

/** 会话是否已进入终态。 */
export function isBackendTerminal(): boolean {
    return terminal !== null;
}

/** 终态详情；未进入终态时为 `null`。 */
export function sessionTerminal(): SessionTerminal | null {
    return terminal;
}

/** 订阅闸门变化（`useSyncExternalStore` 的 `subscribe`）。 */
export function subscribeSessionGate(listener: () => void): () => void {
    listeners.add(listener);
    return () => {
        listeners.delete(listener);
    };
}

/**
 * `useSyncExternalStore` 的 `getSnapshot`。
 *
 * 【为什么返回同一个对象】`terminal` 一旦置位就不再替换，因此快照引用天然稳定；
 * 每次新建对象会让 React 认为"一直在变"并无限重渲染。
 */
export function getSessionGateSnapshot(): SessionTerminal | null {
    return terminal;
}

/** 仅供测试重置模块级状态。 */
export function resetSessionGateForTests(): void {
    terminal = null;
    listeners.clear();
    // 默认关闭宽限，让既有测试仍然能立即观察终态。
    startupGraceMs = 0;
}

/** 仅供测试开启启动宽限（验证瞬态 `DOCUMENT_CLOSED` 不置位）。 */
export function setStartupGraceForTests(milliseconds: number): void {
    startupGraceMs = Math.max(0, milliseconds);
}
