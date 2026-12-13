/**
 * Timeline render kernel · playhead value resolution and dirty-marking decision (pure functions).
 * Rule: read the live getter, not the lagging data mirror, and repaint on an absolute-tolerance change.
 * Design notes: docs/frontend/components/layout/timeline/kernel/scene/playheadInvalidation.md
 */

/** 位置比较的绝对容差（秒）。远小于一个像素对应的时间，又足以吸收浮点抖动。 */
const PLAYHEAD_EPSILON_SEC = 1e-6;

/**
 * 解析本帧应使用的播放头位置。
 *
 * 流程：优先取实时 getter → 非有限则回退数据镜像。
 *
 * 特殊说明 1：**实时 getter 优先**是修「镜像滞后一次提交」的关键。面板在 render
 * 期写镜像，而视觉插值 ref 在 effect 里更新，两者之间恰好差一次提交；实测连续
 * 两次 seek 时镜像每次都停在**上一次**的位置。
 *
 * 特殊说明 2：getter 缺省（未接线 / 单测）或返回非有限值时回退镜像——宁可用略旧的
 * 值，也不能让 NaN 流进样式写入（见设计约束 3）。
 *
 * @param liveSec 实时 getter 的返回值；getter 不存在时传 `undefined`。
 * @param mirrorSec 数据镜像里的播放头位置（秒），作为兜底。
 * @returns 本帧用于绘制与标脏判定的播放头位置（秒）。
 */
export function resolvePlayheadSec(liveSec: number | undefined, mirrorSec: number): number {
    if (liveSec !== undefined && Number.isFinite(liveSec)) return liveSec;
    return mirrorSec;
}

/**
 * 播放头位置变化是否需要重绘。
 *
 * 流程：当前值有限性校验 → 上次值哨兵判定 → 绝对容差比较。
 *
 * @param nextSec 本帧的播放头位置（秒）。
 * @param lastSec 上一次绘制用的位置（秒）；`NaN` 表示尚未绘制过。
 * @returns 需要请求一次重绘时为 true。
 */
export function shouldRepaintForPlayhead(nextSec: number, lastSec: number): boolean {
    if (!Number.isFinite(nextSec)) return false;
    if (!Number.isFinite(lastSec)) return true;
    return Math.abs(nextSec - lastSec) > PLAYHEAD_EPSILON_SEC;
}
