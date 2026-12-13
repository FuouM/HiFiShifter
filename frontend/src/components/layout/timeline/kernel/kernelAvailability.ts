/**
 * Timeline kernel · availability decision (is the kernel failed this session?).
 * Rule: the kernel is the only render path; failure must show an error UI, never silent blank or silent fallback.
 * Design notes: docs/frontend/components/layout/timeline/kernel/kernelAvailability.md
 */

/**
 * 内核是否可用于渲染。
 *
 * @param unavailable 本次会话内内核是否已回报不可用（WebGL2 创建失败等）。
 * @returns 可用时为 true；失败时为 false（调用方必须渲染失败界面）。
 */
export function isKernelAvailable(unavailable: boolean): boolean {
    return !unavailable;
}
