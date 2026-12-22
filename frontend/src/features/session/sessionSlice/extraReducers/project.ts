import type { TimelineState } from "../../../../types/api";
import type { SessionDrafts } from "../../coordinator";
import type { ProjectSaveFormat } from "../../../../services/api/project";
import {
    saveProjectAsFormat,
    saveProjectRemote,
    saveProjectToPathRemote,
    setProjectBaseScaleRemote,
    setProjectCustomScaleRemote,
} from "../../thunks/projectThunks";
import { SCALE_KEYS } from "../../../../utils/musicalScales";
import type { ScaleLike } from "../../../../utils/musicalScales";
import { sanitizeCustomScalePreset } from "../../../../utils/customScales";
import type { TempoMap } from "../../../../utils/tempoMap";
import { isSameTempoMap, scaleLikeToScaleData } from "../../../../utils/tempoMap";
import { setTempoMapRemote } from "../../thunks/tempoMapThunks";
import { markProjectDirty } from "../../sessionDirtyState";
import { applyTimelineState } from "../helpersTimeline";
import { restoreClipPitchCurves } from "../helpersCore";
import type { ActionReducerMapBuilder } from "@reduxjs/toolkit";

export function registerProject(builder: ActionReducerMapBuilder<SessionDrafts>) {
    builder
        .addCase(saveProjectRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
                canceled?: boolean;
                saveAs?: boolean;
                versionConflict?: boolean;
                path?: string;
                format?: ProjectSaveFormat;
                existingVersion?: number;
                currentVersion?: number;
                existingIsNewer?: boolean;
                timeline?: TimelineState & { ok?: boolean };
                tracks?: unknown;
                clips?: unknown;
            };
            if (payload?.versionConflict) {
                state.jobs.saveVersionConflictDialog = {
                    path: payload.path as string,
                    format: payload.format ?? "hshp",
                    existingVersion: Number(payload.existingVersion ?? 0),
                    currentVersion: Number(payload.currentVersion ?? 0),
                    existingIsNewer: Boolean(payload.existingIsNewer),
                };
                state.jobs.status = "Save version confirmation required";
                return;
            }
            if (payload?.ok && payload?.canceled) {
                state.jobs.status = payload.saveAs ? "Save As canceled" : "Save canceled";
                return;
            }

            // 保留播放头位置和音高曲线，避免 UI 跳变
            const currentPlayheadSec = state.transport.playheadSec;
            const currentParamsEpoch = state.editPipeline.paramsEpoch;
            const currentLastParamsRevision = state.editPipeline.lastParamsRevision;
            // 浅拷贝快照：draft 代理会被 applyTimelineState 的 prune 透过修改（见 applyTimelineStatePreservingPitchVisuals）
            const currentClipPitchCurves = { ...state.document.clipPitchCurves };

            if (payload?.ok && payload?.timeline?.ok) {
                applyTimelineState(state, payload.timeline as TimelineState, { force: true });
                state.transport.playheadSec = currentPlayheadSec;
                state.editPipeline.paramsEpoch = currentParamsEpoch;
                state.editPipeline.lastParamsRevision = currentLastParamsRevision;
                restoreClipPitchCurves(state.document, currentClipPitchCurves);
                state.jobs.status = "Project saved";
                return;
            }

            if (payload?.ok && payload?.tracks && payload?.clips) {
                applyTimelineState(state, payload as TimelineState, { force: true });
                state.transport.playheadSec = currentPlayheadSec;
                state.editPipeline.paramsEpoch = currentParamsEpoch;
                state.editPipeline.lastParamsRevision = currentLastParamsRevision;
                restoreClipPitchCurves(state.document, currentClipPitchCurves);
                state.jobs.status = "Project saved";
                return;
            }

            if (payload?.ok) {
                state.document.project.dirty = false;
                state.jobs.status = "Project saved";
                return;
            }

            state.jobs.status = "Save failed";
        })

        .addCase(saveProjectAsFormat.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
                canceled?: boolean;
                versionConflict?: boolean;
                path?: string;
                format?: ProjectSaveFormat;
                existingVersion?: number;
                currentVersion?: number;
                existingIsNewer?: boolean;
                timeline?: TimelineState & { ok?: boolean };
                tracks?: unknown;
                clips?: unknown;
            };
            if (payload?.versionConflict) {
                state.jobs.saveVersionConflictDialog = {
                    path: payload.path as string,
                    format: payload.format ?? "hshp",
                    existingVersion: Number(payload.existingVersion ?? 0),
                    currentVersion: Number(payload.currentVersion ?? 0),
                    existingIsNewer: Boolean(payload.existingIsNewer),
                };
                state.jobs.status = "Save version confirmation required";
                return;
            }
            if (payload?.ok && payload?.canceled) {
                state.jobs.status = "Save As canceled";
                return;
            }

            // 保留播放头位置和音高曲线，避免 UI 跳变
            const currentPlayheadSec = state.transport.playheadSec;
            const currentParamsEpoch = state.editPipeline.paramsEpoch;
            const currentLastParamsRevision = state.editPipeline.lastParamsRevision;
            // 浅拷贝快照：draft 代理会被 applyTimelineState 的 prune 透过修改（见 applyTimelineStatePreservingPitchVisuals）
            const currentClipPitchCurves = { ...state.document.clipPitchCurves };

            if (payload?.ok && payload?.timeline?.ok) {
                applyTimelineState(state, payload.timeline as TimelineState, { force: true });
                state.transport.playheadSec = currentPlayheadSec;
                state.editPipeline.paramsEpoch = currentParamsEpoch;
                state.editPipeline.lastParamsRevision = currentLastParamsRevision;
                restoreClipPitchCurves(state.document, currentClipPitchCurves);
                state.jobs.status = "Project saved";
                return;
            }

            if (payload?.ok && payload?.tracks && payload?.clips) {
                applyTimelineState(state, payload as TimelineState, { force: true });
                state.transport.playheadSec = currentPlayheadSec;
                state.editPipeline.paramsEpoch = currentParamsEpoch;
                state.editPipeline.lastParamsRevision = currentLastParamsRevision;
                restoreClipPitchCurves(state.document, currentClipPitchCurves);
                state.jobs.status = "Project saved";
                return;
            }

            if (payload?.ok) {
                state.document.project.dirty = false;
                state.jobs.status = "Project saved";
                return;
            }

            state.jobs.status = "Save As failed";
        })

        .addCase(saveProjectToPathRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
                canceled?: boolean;
                versionConflict?: boolean;
                path?: string;
                format?: ProjectSaveFormat;
                existingVersion?: number;
                currentVersion?: number;
                existingIsNewer?: boolean;
                timeline?: TimelineState & { ok?: boolean };
                tracks?: unknown;
                clips?: unknown;
            };
            if (payload?.versionConflict) {
                // 理论上 force 保存不会再冲突；兜底再次弹出确认框。
                state.jobs.saveVersionConflictDialog = {
                    path: payload.path as string,
                    format: payload.format ?? "hshp",
                    existingVersion: Number(payload.existingVersion ?? 0),
                    currentVersion: Number(payload.currentVersion ?? 0),
                    existingIsNewer: Boolean(payload.existingIsNewer),
                };
                state.jobs.status = "Save version confirmation required";
                return;
            }
            if (payload?.ok && payload?.canceled) {
                state.jobs.status = "Save canceled";
                return;
            }

            // 保留播放头位置和音高曲线，避免 UI 跳变
            const currentPlayheadSec = state.transport.playheadSec;
            const currentParamsEpoch = state.editPipeline.paramsEpoch;
            const currentLastParamsRevision = state.editPipeline.lastParamsRevision;
            // 浅拷贝快照：draft 代理会被 applyTimelineState 的 prune 透过修改（见 applyTimelineStatePreservingPitchVisuals）
            const currentClipPitchCurves = { ...state.document.clipPitchCurves };

            if (payload?.ok && payload?.timeline?.ok) {
                applyTimelineState(state, payload.timeline as TimelineState, { force: true });
                state.transport.playheadSec = currentPlayheadSec;
                state.editPipeline.paramsEpoch = currentParamsEpoch;
                state.editPipeline.lastParamsRevision = currentLastParamsRevision;
                restoreClipPitchCurves(state.document, currentClipPitchCurves);
                state.jobs.status = "Project saved";
                return;
            }

            if (payload?.ok && payload?.tracks && payload?.clips) {
                applyTimelineState(state, payload as TimelineState, { force: true });
                state.transport.playheadSec = currentPlayheadSec;
                state.editPipeline.paramsEpoch = currentParamsEpoch;
                state.editPipeline.lastParamsRevision = currentLastParamsRevision;
                restoreClipPitchCurves(state.document, currentClipPitchCurves);
                state.jobs.status = "Project saved";
                return;
            }

            if (payload?.ok) {
                state.document.project.dirty = false;
                state.jobs.status = "Project saved";
                return;
            }

            state.jobs.status = "Save failed";
        })

        .addCase(setProjectBaseScaleRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
                project?: {
                    base_scale?: string;
                    use_custom_scale?: boolean;
                    custom_scale?: {
                        id?: string;
                        name?: string;
                        notes?: number[];
                    } | null;
                    dirty?: boolean;
                };
            };
            if (!payload.ok) {
                return;
            }
            const next = payload.project?.base_scale;
            if (next && (SCALE_KEYS as readonly string[]).includes(next)) {
                state.document.project.baseScale = next as typeof state.document.project.baseScale;
            }
            if (typeof payload.project?.use_custom_scale === "boolean") {
                state.document.project.useCustomScale = payload.project.use_custom_scale;
            }
            if (payload.project?.custom_scale != null) {
                state.document.project.customScale = payload.project.custom_scale
                    ? sanitizeCustomScalePreset(payload.project.custom_scale)
                    : null;
            }
            if (typeof payload.project?.dirty === "boolean") {
                state.document.project.dirty = payload.project.dirty;
            }
            // 后端会把工程音阶同步到 Tempo Map 初始点（初始点即工程基准记录）：
            // 前端镜像该同步，避免 effectiveScaleAtSec 等 UI 计算使用过期音阶
            // （钢琴卷帘高亮、音高吸附会与音频渲染不一致）。
            if (state.document.tempoMap && state.document.tempoMap.points.length > 0) {
                const projectScale: ScaleLike | null =
                    state.document.project.useCustomScale && state.document.project.customScale
                        ? state.document.project.customScale.notes
                        : state.document.project.baseScale;
                state.document.tempoMap = {
                    ...state.document.tempoMap,
                    points: [
                        {
                            ...state.document.tempoMap.points[0],
                            scale: scaleLikeToScaleData(
                                projectScale ?? undefined,
                                state.document.project.useCustomScale
                                    ? (state.document.project.customScale?.name ?? undefined)
                                    : undefined,
                            ),
                        },
                        ...state.document.tempoMap.points.slice(1),
                    ],
                };
            }
            // 工程音阶变化会影响子轨道“度数差”等依赖音阶的渲染，触发参数曲线/渲染缓存失效。
            state.editPipeline.paramsEpoch = (Number(state.editPipeline.paramsEpoch) || 0) + 1;
        })

        .addCase(setProjectCustomScaleRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
                project?: {
                    use_custom_scale?: boolean;
                    custom_scale?: {
                        id?: string;
                        name?: string;
                        notes?: number[];
                    } | null;
                    dirty?: boolean;
                };
            };
            if (!payload.ok) return;
            if (typeof payload.project?.use_custom_scale === "boolean") {
                state.document.project.useCustomScale = payload.project.use_custom_scale;
            }
            if (payload.project?.custom_scale != null) {
                state.document.project.customScale = payload.project.custom_scale
                    ? sanitizeCustomScalePreset(payload.project.custom_scale)
                    : null;
            }
            if (typeof payload.project?.dirty === "boolean") {
                state.document.project.dirty = payload.project.dirty;
            }
            // 与 setProjectBaseScaleRemote 一致：镜像后端对 Tempo Map 初始点
            // 音阶的同步（初始点即工程基准记录）。
            if (state.document.tempoMap && state.document.tempoMap.points.length > 0) {
                const projectScale: ScaleLike | null =
                    state.document.project.useCustomScale && state.document.project.customScale
                        ? state.document.project.customScale.notes
                        : state.document.project.baseScale;
                state.document.tempoMap = {
                    ...state.document.tempoMap,
                    points: [
                        {
                            ...state.document.tempoMap.points[0],
                            scale: scaleLikeToScaleData(
                                projectScale ?? undefined,
                                state.document.project.useCustomScale
                                    ? (state.document.project.customScale?.name ?? undefined)
                                    : undefined,
                            ),
                        },
                        ...state.document.tempoMap.points.slice(1),
                    ],
                };
            }
            // 工程音阶变化会影响子轨道“度数差”等依赖音阶的渲染，触发参数曲线/渲染缓存失效。
            state.editPipeline.paramsEpoch = (Number(state.editPipeline.paramsEpoch) || 0) + 1;
        })

        .addCase(setTempoMapRemote.fulfilled, (state, action) => {
            const payload = action.payload as {
                ok?: boolean;
                project?: { dirty?: boolean };
            } & TimelineState;
            if (!payload.ok || !payload.tracks || !payload.clips) {
                return;
            }
            // 【迟到的回声必须整份忽略】与 BPM 路径同一类问题：拖拽 / 滚轮手势
            // 期间请求会积压，旧地图的回声在乐观值前进之后才到达。若照单应用，
            // 网格会被反复拽回旧锚点（`Tempo Map 变化点` 重塑网格，锚点一变整条
            // 网格就平移），与用户报告的"抽搐"完全一致。判据：**当前地图仍等于
            // 本次请求送出的地图**（没有被更新的写入覆盖）才采纳。
            const requestedMap = action.meta.arg as TempoMap | null;
            if (!isSameTempoMap(state.document.tempoMap, requestedMap)) {
                return;
            }
            // 后端为权威来源：应用完整快照（含 tempo_map 与工程基准值）。
            //
            // 【幂等回声不产生新引用】快照会用一个**新的** tempoMap 对象替换引用，
            // 而标尺刻度的 memo 依赖该引用：滚轮 / 拖拽这类连续手势里，每一次
            // 提交都会因此多出一次全量重算（标尺"抽搐"的放大器之一）。后端没有
            // 改动地图时（本次提交的内容就是它已有的），保留旧引用即可 ——
            // 其余字段照常应用，不牺牲任何同步语义。
            const previousTempoMap = state.document.tempoMap;
            applyTimelineState(state, payload, { force: true });
            const tempoMapChanged =
                !previousTempoMap ||
                !state.document.tempoMap ||
                !isSameTempoMap(previousTempoMap, state.document.tempoMap);
            if (!tempoMapChanged && previousTempoMap) {
                state.document.tempoMap = previousTempoMap;
            }
            // 显式触发后台预渲染：Tempo Map 音阶变化会影响子轨道“度数差”等
            // 依赖音阶的渲染。applyTimelineState 已使 paramsEpoch 递增，
            // App 层据此调用 startBackgroundRender（与工程音阶变更路径
            // setProjectBaseScaleRemote.fulfilled 保持一致）；此处再显式递增，
            // 确保该触发不依赖 applyTimelineState 的内部实现细节。
            //
            // 地图未变（纯回声）时不再递增：没有任何音阶变化需要重渲染。
            if (tempoMapChanged) {
                state.editPipeline.paramsEpoch = (Number(state.editPipeline.paramsEpoch) || 0) + 1;
            }
            /*
             * 【为什么必须在**接受分支**里标脏，而不是用 `tempoMapChanged`】
             * BPM / 拍号的编辑是乐观更新：提交前本地已 `setTempoMap(nextMap)`，
             * 后端回声与本地完全一致 —— 上面的"纯回声"判据在此恒为 false，
             * 拿它当脏标记条件等于永不标脏（这正是本处曾经的缺口：改 BPM 后
             * "新建工程"不询问、静默丢弃）。后端若在响应里回报 `project.dirty`
             * 就以它为准（与基础音阶/时间线设置那几条一致），否则视为已修改。
             */
            if (typeof payload.project?.dirty === "boolean") {
                state.document.project.dirty = payload.project.dirty;
            } else {
                markProjectDirty(state.document.project);
            }
            state.jobs.status = "Tempo map updated";
        });
}
