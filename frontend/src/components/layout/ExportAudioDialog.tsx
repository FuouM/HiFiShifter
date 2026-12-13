/*
 * 导出音频配置对话框。
 * 负责收集导出模式、时间范围、输出路径与分轨命名/目标选择，并调用后端统一导出命令。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Flex } from "@radix-ui/themes";
import { useI18n } from "../../i18n/I18nProvider";
import { useAppDispatch, useAppSelector } from "../../app/hooks";
import { shallowEqual } from "react-redux";
import type { RootState } from "../../app/store";
import { exportAudioAdvanced } from "../../features/session/sessionSlice";
import { fileBrowserApi } from "../../services/api/fileBrowser";
import {
    coreApi,
    type AdvancedExportRequest,
    type ChannelMode,
    type DitherMode,
    type ExportEncoderSpec,
    type ExportFormat,
    type FlacBitDepth,
    type Mp3Tags,
    type WavBitDepth,
} from "../../services/api/core";
import {
    applyExtensionToFileName,
    FLAC_COMPRESSION_RANGE,
    nearestAllowedSampleRate,
} from "../../utils/exportFormat";
import { appForm } from "../../services/hostDetect";
import { ProgressBar } from "../ProgressBar";
import { AppNumberField, AppSelect } from "../../ui";
import { AppDialog } from "../../ui/Dialog";
import { AppField, AppForm } from "../../ui/Field";
import {
    buildTargetGroups,
    collectExportPaths,
    normalizePathKey,
    parentDirOfPath,
    type ExportInputKey,
    type ExportMode,
    type ExportRangeKind,
    type Mp3ModeKind,
} from "./exportAudio/exportTargets";
import {
    composeEncoderSpec,
    composeExportRequest,
    exportErrorMessage,
    type ExportFormSnapshot,
} from "./exportAudio/exportRequest";
import {
    useExportProgressEvents,
    useExportProgressTicker,
    type ExportProgressState,
} from "./exportAudio/useExportProgress";
import { useExportDefaultsLoader } from "./exportAudio/useExportDefaultsLoader";
import { ExportFormatFields } from "./exportAudio/ExportFormatFields";
import {
    EncoderParamsSection,
    ProjectOutputSection,
    SeparatedOutputSection,
} from "./exportAudio/ExportFormSections";
import {
    ExportConflictDialog,
    type ExportConflictDialogState,
    type ExportConflictResolution,
} from "./exportAudio/ExportConflictDialog";
import { selectBusy } from "../../features/session/selectors/jobs";
import {
    selectClips,
    selectProjectSec,
    selectTracks,
} from "../../features/session/selectors/document";

interface ExportAudioDialogProps {
    open: boolean;
    onOpenChange: (open: boolean) => void;
}

/** ExportAudioDialog 实际消费的 session 字段子集（配合 shallowEqual 阻断播放轮询的重渲染）。
 *  新增消费字段时必须同步补充到这里。 */
const selectExportDialogSession = (state: RootState) => {
    return {
        busy: selectBusy(state),
        clips: selectClips(state),
        projectSec: selectProjectSec(state),
        tracks: selectTracks(state),
    };
};

export function ExportAudioDialog({ open, onOpenChange }: ExportAudioDialogProps) {
    const { tf } = useI18n();
    const dispatch = useAppDispatch();
    // 只选取本组件实际消费的字段子集并以 shallowEqual 比较：播放期间 playheadSec
    // 每 ~33ms 变一次、session 对象引用随之失效，直接订阅 state.session 会让整个
    // 导出对话框（常驻挂载、关闭时不卸载）以 ≥30Hz 空转重渲。
    const session = useAppSelector(selectExportDialogSession, shallowEqual);

    const [mode, setMode] = useState<ExportMode>("project");
    const [rangeKind, setRangeKind] = useState<ExportRangeKind>("all");
    const [customStartSec, setCustomStartSec] = useState(0);
    const [customEndSec, setCustomEndSec] = useState(0);
    const [projectOutputDir, setProjectOutputDir] = useState("");
    const [projectFileName, setProjectFileName] = useState("<ProjectName>.wav");
    const [separatedOutputDir, setSeparatedOutputDir] = useState("");
    const [separatedNamePattern, setSeparatedNamePattern] = useState(
        "<ExportIndex>_<TrackName>.wav",
    );
    const [sampleRate, setSampleRate] = useState("48000");
    const [sampleRateNotice, setSampleRateNotice] = useState("");
    // ── 编码格式与参数（持久化经 get_export_audio_defaults / 导出成功回写）──
    const [format, setFormat] = useState<ExportFormat>("wav");
    const [channelMode, setChannelMode] = useState<ChannelMode>("stereo");
    const [dither, setDither] = useState<DitherMode>("none");
    const [wavBitDepth, setWavBitDepth] = useState<WavBitDepth>("f32");
    const [flacBitDepth, setFlacBitDepth] = useState<FlacBitDepth>("i24");
    const [flacLevel, setFlacLevel] = useState<number>(FLAC_COMPRESSION_RANGE.default);
    const [mp3Mode, setMp3Mode] = useState<Mp3ModeKind>("vbr");
    const [mp3Bitrate, setMp3Bitrate] = useState(320);
    const [mp3Quality, setMp3Quality] = useState(2);
    const [mp3Tags, setMp3Tags] = useState<Mp3Tags>({});
    const [encoderOpen, setEncoderOpen] = useState(false);
    const [selectedTargetIds, setSelectedTargetIds] = useState<string[]>([]);
    const [errorText, setErrorText] = useState("");
    const [submitting, setSubmitting] = useState(false);
    const [exportProgress, setExportProgress] = useState<ExportProgressState>({
        active: false,
        mode: null,
        progress: null,
        current: null,
        total: null,
    });
    const [displayProgress, setDisplayProgress] = useState(0);
    /**
     * 后端最近一次真实进度（0..100）；`null` = 本轮尚未收到任何真实进度。
     *
     * 【为什么用 ref 而不是 state】它是显示推进的**目标值**，由高频事件（约 50ms
     * 一次）写入。放进 state 会让每次事件都重渲染整个对话框（约 2000 行）。显示值
     * 本身仍是 state，由固定节拍的计时器按目标插值推进。
     */
    const targetProgressRef = useRef<number | null>(null);
    /**
     * 现场诊断开关：`localStorage.hifiDebugExportProgress = "1"` 时把每个进度事件
     * 打到控制台。用于一次性区分"后端事件没到达"与"前端显示没推进"。
     */
    const debugExportProgress = useMemo(() => {
        try {
            return window.localStorage.getItem("hifiDebugExportProgress") === "1";
        } catch {
            return false;
        }
    }, []);
    const [keepProgressVisible, setKeepProgressVisible] = useState(false);
    const [lastOutputDir, setLastOutputDir] = useState("");
    // 上次成功导出产生的文件路径（分轨为多个）；用于「打开文件夹」时一并选中。
    const [lastOutputPaths, setLastOutputPaths] = useState<string[]>([]);
    const [examplePath, setExamplePath] = useState("");
    const [awaitingConflictDecision, setAwaitingConflictDecision] = useState(false);
    const [activeInputKey, setActiveInputKey] = useState<ExportInputKey | null>(null);
    const activeInputRef = useRef<HTMLInputElement | null>(null);
    const [conflictDialog, setConflictDialog] = useState<ExportConflictDialogState>({
        open: false,
        path: "",
        applyAll: false,
        kind: "exists",
    });

    const sourceClipPathKeys = useMemo(() => {
        const keys = new Set<string>();
        for (const clip of session.clips) {
            if (!clip.sourcePath) continue;
            const key = normalizePathKey(clip.sourcePath);
            if (key) keys.add(key);
        }
        return keys;
    }, [session.clips]);
    const conflictResolverRef = useRef<((value: ExportConflictResolution) => void) | null>(null);

    const targetGroups = useMemo(
        () =>
            buildTargetGroups(
                session.tracks,
                session.clips.map((clip) => ({
                    trackId: clip.trackId,
                    muted: Boolean(clip.muted),
                })),
                tf("export_track_label_root_suffix"),
                tf("export_track_label_sub_suffix"),
            ),
        [session.tracks, session.clips, tf],
    );

    const allTargets = useMemo(
        () => targetGroups.flatMap((group) => group.options),
        [targetGroups],
    );

    // 初始化只应在 open 变为 true 时执行一次。此前依赖数组里包含
    // session.projectSec 与 targetGroups（随 tracks/clips 引用变化），
    // 对话框打开期间任何后台更新（导入完成、录音入库、工程加载）都会
    // 重跑该 effect，把用户已填写的输出目录/文件名/时间范围/目标选择
    // 静默重置为硬编码回退值。projectSec 经 ref 读取打开瞬间的值。
    const projectSecAtOpenRef = useRef(session.projectSec);
    useEffect(() => {
        if (open) {
            projectSecAtOpenRef.current = session.projectSec;
        }
    }, [open, session.projectSec]);

    useEffect(() => {
        if (!open) return;

        setMode("project");
        setRangeKind("all");
        setCustomStartSec(0);
        setCustomEndSec(Math.max(0, Math.ceil(projectSecAtOpenRef.current)));
        setProjectOutputDir("");
        setProjectFileName("<ProjectName>.wav");
        setSeparatedOutputDir("");
        setSeparatedNamePattern("<ExportIndex>_<TrackName>.wav");
        setSampleRate("48000");
        setSampleRateNotice("");
        setFormat("wav");
        setChannelMode("stereo");
        setDither("none");
        setWavBitDepth("f32");
        setFlacBitDepth("i24");
        setFlacLevel(FLAC_COMPRESSION_RANGE.default);
        setMp3Mode("vbr");
        setMp3Bitrate(320);
        setMp3Quality(2);
        setMp3Tags({});
        setEncoderOpen(false);
        setSubmitting(false);
        setExportProgress({
            active: false,
            mode: null,
            progress: null,
            current: null,
            total: null,
        });
        setDisplayProgress(0);
        targetProgressRef.current = null;
        setKeepProgressVisible(false);
        setAwaitingConflictDecision(false);
        setLastOutputDir("");
        setLastOutputPaths([]);
        setExamplePath("");

        const defaultSelected = targetGroups.flatMap((group) => {
            return group.options
                .filter((option) => option.kind === "root" && !option.excludedByRule)
                .map((option) => option.id);
        });
        setSelectedTargetIds(defaultSelected);
        setErrorText("");
        // eslint-disable-next-line react-hooks/exhaustive-deps -- 仅在打开时重置一次表单
    }, [open]);

    // 表单最新值（latest-ref）：loadDefaults 的 IPC 迟到时用来判断用户
    // 是否已动过表单（闭包里的 state 是打开那帧的旧值，不能用于该判断）。
    const formLatestRef = useRef<ExportFormSnapshot>({
        format: "wav",
        channelMode: "stereo",
        dither: "none",
        wavBitDepth: "f32",
        flacBitDepth: "i24",
        flacLevel: FLAC_COMPRESSION_RANGE.default,
        mp3Mode: "vbr",
        mp3Bitrate: 320,
        mp3Quality: 2,
        mp3Tags: {},
        projectOutputDir: "",
        projectFileName: "<ProjectName>.wav",
        separatedOutputDir: "",
        separatedNamePattern: "<ExportIndex>_<TrackName>.wav",
    });
    useEffect(() => {
        formLatestRef.current = {
            format,
            channelMode,
            dither,
            wavBitDepth,
            flacBitDepth,
            flacLevel,
            mp3Mode,
            mp3Bitrate,
            mp3Quality,
            mp3Tags,
            projectOutputDir,
            projectFileName,
            separatedOutputDir,
            separatedNamePattern,
        };
    });

    useExportDefaultsLoader(
        open,
        formLatestRef,
        {
            setProjectOutputDir,
            setSeparatedOutputDir,
            setFormat,
            setChannelMode,
            setDither,
            setWavBitDepth,
            setFlacBitDepth,
            setFlacLevel,
            setMp3Mode,
            setMp3Bitrate,
            setMp3Quality,
            setMp3Tags,
            setProjectFileName,
            setSeparatedNamePattern,
            setSampleRate,
            setSampleRateNotice,
        },
        tf,
    );

    useExportProgressEvents({
        open,
        debugExportProgress,
        targetProgressRef,
        setDisplayProgress,
        setExportProgress,
    });

    useExportProgressTicker({
        open,
        submitting,
        exportProgress,
        keepProgressVisible,
        awaitingConflictDecision,
        targetProgressRef,
        setDisplayProgress,
    });

    /** 格式切换：文件名/命名模板扩展名原地替换 + 采样率合法性自动纠正。 */
    function handleFormatChange(next: ExportFormat) {
        if (next === format) return;
        setFormat(next);
        setProjectFileName((name) => applyExtensionToFileName(name, next));
        setSeparatedNamePattern((pattern) => applyExtensionToFileName(pattern, next));

        const corrected = nearestAllowedSampleRate(next, Number(sampleRate));
        if (corrected != null) {
            setSampleRate(String(corrected));
            setSampleRateNotice(
                tf("export_dialog_sample_rate_autocorrected").replace("{rate}", String(corrected)),
            );
        } else {
            setSampleRateNotice("");
        }
    }

    /** 组装完整编码参数包（与后端 crate::encode::OutputSpec 对应）。 */
    const buildEncoderSpec = useCallback((): ExportEncoderSpec => {
        return composeEncoderSpec({
            format,
            channelMode,
            dither,
            wavBitDepth,
            flacBitDepth,
            flacLevel,
            mp3Mode,
            mp3Bitrate,
            mp3Quality,
            mp3Tags,
        });
    }, [
        format,
        channelMode,
        dither,
        wavBitDepth,
        mp3Mode,
        mp3Bitrate,
        mp3Quality,
        mp3Tags,
        flacBitDepth,
        flacLevel,
    ]);

    /** 组装导出请求（同时用于冲突预检与「导出路径示例」预览）。 */
    const buildExportRequest = useCallback((): AdvancedExportRequest | null => {
        return composeExportRequest({
            rangeKind,
            customStartSec,
            customEndSec,
            sampleRate,
            mode,
            projectOutputDir,
            projectFileName,
            separatedOutputDir,
            separatedNamePattern,
            selectedTargetIds,
            allTargets,
            format,
            buildEncoderSpec,
        });
    }, [
        rangeKind,
        customStartSec,
        customEndSec,
        sampleRate,
        mode,
        projectOutputDir,
        projectFileName,
        separatedOutputDir,
        separatedNamePattern,
        selectedTargetIds,
        allTargets,
        format,
        buildEncoderSpec,
    ]);

    // 「导出路径示例」：配置变化时（去抖）向后端取一次导出计划，取第一条目标
    // 路径作为示例。分轨模式下即第一条分轨的文件路径，足以让用户看懂输出去向。
    // 后端对日期通配符 `%` 已做安全处理：半截 / 未知的 `%` 当作字面量渲染（不会
    // panic），因此这里不需要因为 `%` 跳过刷新——用户即使只输入单个 `%`，示例路径
    // 里也会如实显示那个 `%`。300ms 去抖已足以避免输入日期（如 %s 秒数）时文本频繁跳动。
    useEffect(() => {
        if (!open) return;
        const dir = mode === "project" ? projectOutputDir.trim() : separatedOutputDir.trim();
        if (!dir) {
            setExamplePath("");
            return;
        }
        let disposed = false;
        const timer = window.setTimeout(async () => {
            const request = buildExportRequest();
            if (disposed || !request) {
                if (!disposed) setExamplePath("");
                return;
            }
            try {
                const plan = await coreApi.previewExportAudioPlan(request);
                if (disposed) return;
                if (plan?.ok && Array.isArray(plan.targets) && plan.targets.length > 0) {
                    setExamplePath(plan.targets[0].path || "");
                } else {
                    setExamplePath("");
                }
            } catch {
                if (!disposed) setExamplePath("");
            }
        }, 300);
        return () => {
            disposed = true;
            window.clearTimeout(timer);
        };
    }, [open, mode, projectOutputDir, separatedOutputDir, buildExportRequest]);

    function toggleTarget(targetId: string) {
        setSelectedTargetIds((prev) => {
            if (prev.includes(targetId)) {
                return prev.filter((id) => id !== targetId);
            }
            return [...prev, targetId];
        });
    }

    function selectAllTargets() {
        setSelectedTargetIds(allTargets.map((target) => target.id));
    }

    function selectExcludeMutedTargets() {
        // 只对当前已选中的项做筛选：从中移除被静音规则排除的目标，
        // 未选中的项保持原样（不批量改选所有未静音目标）。
        setSelectedTargetIds((prev) =>
            prev.filter((id) => {
                const target = allTargets.find((item) => item.id === id);
                return target != null && !target.excludedByRule;
            }),
        );
    }

    function clearSelectedTargets() {
        setSelectedTargetIds([]);
    }

    function selectAllSubTargets() {
        setSelectedTargetIds((prev) => {
            const next = new Set(prev);
            for (const target of allTargets) {
                if (target.kind !== "sub") continue;
                if (next.has(target.id)) continue;
                if (target.excludedByRule) continue;
                next.add(target.id);
            }
            return Array.from(next);
        });
    }

    async function browseProjectOutputDir() {
        const picked = await fileBrowserApi.pickDirectory();
        if (picked.ok && !picked.canceled && picked.path) {
            setProjectOutputDir(picked.path.replace(/%/g, "%%"));
        }
    }

    async function browseSeparatedOutputDir() {
        const picked = await fileBrowserApi.pickDirectory();
        if (picked.ok && !picked.canceled && picked.path) {
            setSeparatedOutputDir(picked.path.replace(/%/g, "%%"));
        }
    }

    function applyTokenToActiveInput(token: string) {
        if (!activeInputKey || !activeInputRef.current) return;
        const input = activeInputRef.current;
        const start = input.selectionStart ?? input.value.length;
        const end = input.selectionEnd ?? input.value.length;
        const nextValue = `${input.value.slice(0, start)}${token}${input.value.slice(end)}`;

        const focusAndRestore = () => {
            input.focus();
            const pos = start + token.length;
            input.setSelectionRange(pos, pos);
        };

        switch (activeInputKey) {
            case "projectOutputDir":
                setProjectOutputDir(nextValue);
                break;
            case "projectFileName":
                setProjectFileName(nextValue);
                break;
            case "separatedOutputDir":
                setSeparatedOutputDir(nextValue);
                break;
            case "separatedNamePattern":
                setSeparatedNamePattern(nextValue);
                break;
        }
        window.requestAnimationFrame(focusAndRestore);
    }

    async function askConflict(path: string, kind: "exists" | "source-path") {
        return new Promise<{ choice: "overwrite" | "skip" | "cancel"; applyAll: boolean }>(
            (resolve) => {
                setAwaitingConflictDecision(true);
                conflictResolverRef.current = (value) => {
                    setAwaitingConflictDecision(false);
                    resolve(value);
                };
                setConflictDialog({ open: true, path, applyAll: false, kind });
            },
        );
    }

    async function resolveExportConflicts(request: AdvancedExportRequest) {
        const plan = await coreApi.previewExportAudioPlan(request);
        if (!plan?.ok || !Array.isArray(plan.targets)) {
            return {
                overwriteExistingPaths: [] as string[],
                skipExistingPaths: [] as string[],
                canceled: false,
            };
        }

        const existingKeys = new Set(
            (Array.isArray(plan.existingPaths) ? plan.existingPaths : []).map((path) =>
                normalizePathKey(path),
            ),
        );

        const targetPaths = Array.from(
            new Set((plan.targets ?? []).map((target) => target.path).filter(Boolean)),
        );

        const overwriteExistingPaths: string[] = [];
        const skipExistingPaths: string[] = [];
        let applyAllChoice: "overwrite" | "skip" | null = null;

        for (const path of targetPaths) {
            const pathKey = normalizePathKey(path);
            const isExisting = existingKeys.has(pathKey);
            const isSourceClipPath = sourceClipPathKeys.has(pathKey);
            if (!isExisting && !isSourceClipPath) continue;

            if (applyAllChoice === "overwrite") {
                overwriteExistingPaths.push(path);
                continue;
            }
            if (applyAllChoice === "skip") {
                skipExistingPaths.push(path);
                continue;
            }

            const result = await askConflict(path, isSourceClipPath ? "source-path" : "exists");
            if (result.choice === "cancel") {
                return { overwriteExistingPaths: [], skipExistingPaths: [], canceled: true };
            }
            if (result.choice === "overwrite") {
                overwriteExistingPaths.push(path);
                if (result.applyAll) applyAllChoice = "overwrite";
            } else {
                skipExistingPaths.push(path);
                if (result.applyAll) applyAllChoice = "skip";
            }
        }

        return { overwriteExistingPaths, skipExistingPaths, canceled: false };
    }

    function parseCustomRange(): { startSec: number; endSec: number } | null {
        const startSec = Number(customStartSec);
        const endSec = Number(customEndSec);
        if (!Number.isFinite(startSec) || !Number.isFinite(endSec)) {
            setErrorText(tf("export_dialog_error_invalid_range"));
            return null;
        }
        if (endSec <= startSec) {
            setErrorText(tf("export_dialog_error_invalid_range"));
            return null;
        }
        return {
            startSec: Math.max(0, startSec),
            endSec: Math.max(0, endSec),
        };
    }

    function parseSampleRate(): number | null {
        const value = Number(sampleRate);
        if (!Number.isFinite(value) || value <= 0) {
            setErrorText(tf("export_dialog_error_invalid_sample_rate"));
            return null;
        }
        return Math.round(value);
    }

    function mapExportError(error: unknown): string {
        return exportErrorMessage(error, tf);
    }

    /**
     * 只取消本次导出：**不关闭对话框**（进度条上的取消走这里）。
     *
     * 【为什么不能顺手关窗】界面里有两个取消入口，用户的预期不同：进度条旁边的取消
     * 只该结束这次渲染（用户可能只是想改个设置再导一次），而页脚的取消/关闭才是
     * "离开对话框"。早先两者共用一个 handler，于是点进度条的取消会把整个对话框也关掉。
     */
    async function cancelRunningExport() {
        if (!submitting && !exportProgress.active) return;
        try {
            await coreApi.cancelExportAudio();
        } catch {
            // 取消命令失败不阻塞 UI：下面的乐观收敛仍会把界面带回"可再次导出"。
        }
        // 乐观收敛，**不依赖取消事件是否到达**（事件可能丢失，或与 invoke 响应竞态）：
        // 清空进度状态 → 进度区收起；`submitting` 由 `submitExport` 的 cancelled 分支
        // 置回 false → 页脚「导出」重新可用。显示值与目标一并归零，避免下一次导出
        // 被上一轮残留的 100% 拉高。
        setExportProgress({
            active: false,
            mode: null,
            progress: null,
            current: null,
            total: null,
        });
        setKeepProgressVisible(false);
        targetProgressRef.current = null;
        setDisplayProgress(0);
    }

    /**
     * 关闭对话框：正在导出时**先取消**，避免留下一个没有界面的后台导出任务。
     * 页脚取消、Esc、点击遮罩都走这里。
     */
    async function handleCloseDialog() {
        await cancelRunningExport();
        onOpenChange(false);
    }

    async function submitExport() {
        setErrorText("");
        setSubmitting(true);
        setKeepProgressVisible(false);
        // 如果上一次导出已达到 100%，需要将显示进度重置为较低值
        // 否则保持当前进度（不降级），并至少从 2% 开始缓升。
        setDisplayProgress((prev) => (prev >= 100 ? 2 : Math.max(prev, 2)));
        // 目标值必须一并清空：否则上一轮残留的 100% 会在计时器下一次推进时
        // 把刚重置到 2% 的显示值直接拉回 100。
        targetProgressRef.current = null;

        const range =
            rangeKind === "all"
                ? { kind: "all" as const }
                : (() => {
                      const custom = parseCustomRange();
                      if (!custom) return null;
                      return {
                          kind: "custom" as const,
                          startSec: custom.startSec,
                          endSec: custom.endSec,
                      };
                  })();

        if (!range) {
            setSubmitting(false);
            return;
        }

        const resolvedSampleRate = parseSampleRate();
        if (!resolvedSampleRate) {
            setSubmitting(false);
            return;
        }

        if (mode === "project") {
            const outputDir = projectOutputDir.trim();
            const fileName = projectFileName.trim();
            if (!outputDir) {
                setErrorText(tf("export_dialog_error_missing_project_output_dir"));
                setSubmitting(false);
                return;
            }
            if (!fileName) {
                setErrorText(tf("export_dialog_error_missing_project_file_name"));
                setSubmitting(false);
                return;
            }

            try {
                const conflicts = await resolveExportConflicts({
                    mode: "project",
                    range,
                    projectOutputDir: outputDir,
                    projectFileName: fileName,
                    sampleRate: resolvedSampleRate,
                    format,
                    encoder: buildEncoderSpec(),
                });
                if (conflicts.canceled) {
                    setSubmitting(false);
                    return;
                }
                const result = await dispatch(
                    exportAudioAdvanced({
                        mode: "project",
                        range,
                        projectOutputDir: outputDir,
                        projectFileName: fileName,
                        sampleRate: resolvedSampleRate,
                        format,
                        encoder: buildEncoderSpec(),
                        overwriteExistingPaths: conflicts.overwriteExistingPaths,
                        skipExistingPaths: conflicts.skipExistingPaths,
                    }),
                ).unwrap();
                if (!result?.ok) {
                    if (result?.cancelled || result?.error === "export_cancelled") {
                        setSubmitting(false);
                        return;
                    }
                    setErrorText(mapExportError(result?.error));
                    setSubmitting(false);
                    return;
                }
                setDisplayProgress(100);
                setKeepProgressVisible(true);
                // 目标文件夹：优先用后端返回的 output_dir；缺失时从产物路径反推父目录
                // （兼容后端旧版本 / 各返回分支），保证「打开文件夹」可用。
                const outPaths = collectExportPaths(result);
                setLastOutputPaths(outPaths);
                const resultDir =
                    result.output_dir || (outPaths[0] ? parentDirOfPath(outPaths[0]) : "");
                if (resultDir) setLastOutputDir(resultDir);
            } catch (err) {
                // invoke / thunk 层失败此前没有任何捕获：错误成为未处理
                // 拒绝，进度条消失且无任何提示。取消保持静默
                // （mapExportError 对 export_cancelled 返回空串）。
                const message = err instanceof Error ? err.message : String(err ?? "");
                setErrorText(mapExportError(message));
            } finally {
                setSubmitting(false);
            }
            return;
        }

        const outputDir = separatedOutputDir.trim();
        if (!outputDir) {
            setErrorText(tf("export_dialog_error_missing_output_dir"));
            setSubmitting(false);
            return;
        }

        const selectedTargets = allTargets
            .filter((target) => selectedTargetIds.includes(target.id))
            .map((target) => ({
                kind: target.kind,
                trackId: target.trackId,
            }));

        if (selectedTargets.length === 0) {
            setErrorText(tf("export_dialog_error_missing_targets"));
            setSubmitting(false);
            return;
        }

        try {
            const conflicts = await resolveExportConflicts({
                mode: "separated",
                range,
                separatedOutputDir: outputDir,
                separatedNamePattern:
                    separatedNamePattern.trim() || "<ExportIndex>_<TrackName>.wav",
                separatedTargets: selectedTargets,
                sampleRate: resolvedSampleRate,
                format,
                encoder: buildEncoderSpec(),
            });
            if (conflicts.canceled) {
                setSubmitting(false);
                return;
            }

            const result = await dispatch(
                exportAudioAdvanced({
                    mode: "separated",
                    range,
                    separatedOutputDir: outputDir,
                    separatedNamePattern:
                        separatedNamePattern.trim() || "<ExportIndex>_<TrackName>.wav",
                    separatedTargets: selectedTargets,
                    sampleRate: resolvedSampleRate,
                    format,
                    encoder: buildEncoderSpec(),
                    overwriteExistingPaths: conflicts.overwriteExistingPaths,
                    skipExistingPaths: conflicts.skipExistingPaths,
                }),
            ).unwrap();

            if (!result?.ok) {
                if (result?.cancelled || result?.error === "export_cancelled") {
                    setSubmitting(false);
                    return;
                }
                setErrorText(mapExportError(result?.error));
                setSubmitting(false);
                return;
            }
            setDisplayProgress(100);
            setKeepProgressVisible(true);
            const outPaths = collectExportPaths(result);
            setLastOutputPaths(outPaths);
            const resultDir =
                result.output_dir || (outPaths[0] ? parentDirOfPath(outPaths[0]) : "");
            if (resultDir) setLastOutputDir(resultDir);
        } catch (err) {
            // 同上：invoke / thunk 层失败必须有用户可见的报错。
            const message = err instanceof Error ? err.message : String(err ?? "");
            setErrorText(mapExportError(message));
        } finally {
            setSubmitting(false);
        }
    }

    const exportCompleted =
        keepProgressVisible && !submitting && !exportProgress.active && displayProgress >= 100;

    const progressLabel = exportCompleted
        ? mode === "separated"
            ? tf("status_export_separated_done")
            : tf("status_export_done")
        : mode === "separated"
          ? (() => {
                const current = exportProgress.current;
                const total = exportProgress.total;
                if (current != null && total != null && total > 0) {
                    return `${tf("export_dialog_progress")}${" "}${current}/${total}`;
                }
                return tf("export_dialog_progress");
            })()
          : tf("export_dialog_progress");

    const shouldShowProgress = submitting || exportProgress.active || keepProgressVisible;

    return (
        <>
            <AppDialog
                open={open}
                /*
                 * 关闭请求（Esc / 点遮罩）与页脚取消同契约：**先取消再关闭**。
                 * 直接透传 onOpenChange 会让"导出中按 Esc"关掉界面却把导出留在后台跑。
                 */
                onOpenChange={(nextOpen) => {
                    if (nextOpen) {
                        onOpenChange(true);
                        return;
                    }
                    void handleCloseDialog();
                }}
                title={tf("menu_export_audio")}
                description={tf("export_dialog_desc")}
                size="xl"
                actions={[
                    ...(!submitting && (lastOutputPaths.length > 0 || lastOutputDir)
                        ? [
                              {
                                  id: "open-folder",
                                  /*
                                   * 同一个按钮在两种形态下做的是**同一件事**："把产物交给用户"。
                                   *
                                   * - 桌面：在文件管理器里定位并选中它们（`reveal`）。
                                   * - 移动端：系统文件管理器不接受"高亮几个文件"的请求，
                                   *   而产物落在 `Android/media/<pkg>/HiFiShifter`（用户可见，
                                   *   但需要绕一层"文件"应用才能拿去用）。这里改成走系统的
                                   *   "保存到"对话框，直接把文件放到用户挑的位置 ——
                                   *   那是移动端唯一真正"交出去"的动作。
                                   */
                                  label:
                                      appForm() === "mobile" && lastOutputPaths.length === 1
                                          ? tf("export_dialog_save_to_location")
                                          : tf("export_dialog_open_folder"),
                                  autoClose: false,
                                  onClick: () => {
                                      if (appForm() === "mobile" && lastOutputPaths.length === 1) {
                                          void coreApi
                                              .saveOutputToLocation(lastOutputPaths[0])
                                              .catch(() => undefined);
                                          return;
                                      }
                                      // 优先定位并选中所有已渲染文件；没有产物路径时退化为
                                      // 打开目标文件夹（后端据路径类型自动分派）。
                                      const targets =
                                          lastOutputPaths.length > 0
                                              ? lastOutputPaths
                                              : [lastOutputDir].filter(Boolean);
                                      void coreApi
                                          .revealExportPaths(targets)
                                          .catch(() => undefined);
                                  },
                              },
                          ]
                        : []),
                    {
                        id: "cancel",
                        label: tf("cancel"),
                        /*
                         * `autoClose: false`：关闭由 `handleCloseDialog` 自己负责
                         * （它要先取消正在跑的导出）。若让 AppDialog 的默认
                         * autoClose 也关一次，同一次点击会走两条关闭路径 ——
                         * 取消命令因此被发两次（回归测试钉住了这一点）。
                         */
                        autoClose: false,
                        onClick: () => {
                            void handleCloseDialog();
                        },
                    },
                    {
                        id: "export",
                        label: tf("export_dialog_export"),
                        intent: "primary",
                        disabled: session.busy || submitting,
                        autoClose: false,
                        onClick: () => {
                            void submitExport();
                        },
                    },
                ]}
            >
                {/* 让表单填满 body 高度，好把下面的"目标"列表变成唯一的滚动区
                    （见该列表上的注释）。 */}
                <AppForm labelWidth="lg" className="h-full min-h-0">
                    <AppField label={tf("export_dialog_mode")}>
                        <AppSelect
                            value={mode}
                            onValueChange={(value) => setMode(value as ExportMode)}
                            options={[
                                { value: "project", label: tf("export_dialog_mode_project") },
                                {
                                    value: "separated",
                                    label: tf("export_dialog_mode_separated"),
                                },
                            ]}
                        />
                    </AppField>

                    <AppField label={tf("export_dialog_range")}>
                        <AppSelect
                            value={rangeKind}
                            onValueChange={(value) => setRangeKind(value as ExportRangeKind)}
                            options={[
                                { value: "all", label: tf("export_dialog_range_all") },
                                { value: "custom", label: tf("export_dialog_range_custom") },
                            ]}
                        />
                    </AppField>

                    {rangeKind === "custom" && (
                        <Flex gap="2" align="center">
                            <span className="hs-type-label shrink-0" style={{ minWidth: 132 }}>
                                {tf("export_dialog_range_custom_label")}
                            </span>
                            <AppNumberField
                                value={customStartSec}
                                unit="seconds"
                                min={0}
                                width={160}
                                ariaLabel={tf("export_dialog_range_custom_start")}
                                onChange={(next) => setCustomStartSec(next)}
                                onCommit={(next) => setCustomStartSec(next)}
                            />
                            <span className="hs-type-muted">~</span>
                            <AppNumberField
                                value={customEndSec}
                                unit="seconds"
                                min={0}
                                width={160}
                                ariaLabel={tf("export_dialog_range_custom_end")}
                                onChange={(next) => setCustomEndSec(next)}
                                onCommit={(next) => setCustomEndSec(next)}
                            />
                            <span className="hs-type-caption">
                                {tf("export_dialog_range_custom_unit_seconds")}
                            </span>
                        </Flex>
                    )}

                    <ExportFormatFields
                        format={format}
                        handleFormatChange={handleFormatChange}
                        sampleRate={sampleRate}
                        setSampleRate={setSampleRate}
                        sampleRateNotice={sampleRateNotice}
                        setSampleRateNotice={setSampleRateNotice}
                        wavBitDepth={wavBitDepth}
                        setWavBitDepth={setWavBitDepth}
                        flacBitDepth={flacBitDepth}
                        setFlacBitDepth={setFlacBitDepth}
                    />

                    <EncoderParamsSection
                        encoderOpen={encoderOpen}
                        setEncoderOpen={setEncoderOpen}
                        format={format}
                        mp3Mode={mp3Mode}
                        setMp3Mode={setMp3Mode}
                        mp3Bitrate={mp3Bitrate}
                        setMp3Bitrate={setMp3Bitrate}
                        mp3Quality={mp3Quality}
                        setMp3Quality={setMp3Quality}
                        mp3Tags={mp3Tags}
                        setMp3Tags={setMp3Tags}
                        flacLevel={flacLevel}
                        setFlacLevel={setFlacLevel}
                        wavBitDepth={wavBitDepth}
                        dither={dither}
                        setDither={setDither}
                        channelMode={channelMode}
                        setChannelMode={setChannelMode}
                    />

                    {mode === "project" ? (
                        <ProjectOutputSection
                            projectOutputDir={projectOutputDir}
                            setProjectOutputDir={setProjectOutputDir}
                            browseProjectOutputDir={browseProjectOutputDir}
                            projectFileName={projectFileName}
                            setProjectFileName={setProjectFileName}
                            setActiveInputKey={setActiveInputKey}
                            activeInputRef={activeInputRef}
                            applyTokenToActiveInput={applyTokenToActiveInput}
                            examplePath={examplePath}
                        />
                    ) : (
                        <SeparatedOutputSection
                            separatedOutputDir={separatedOutputDir}
                            setSeparatedOutputDir={setSeparatedOutputDir}
                            browseSeparatedOutputDir={browseSeparatedOutputDir}
                            separatedNamePattern={separatedNamePattern}
                            setSeparatedNamePattern={setSeparatedNamePattern}
                            setActiveInputKey={setActiveInputKey}
                            activeInputRef={activeInputRef}
                            applyTokenToActiveInput={applyTokenToActiveInput}
                            examplePath={examplePath}
                            targetGroups={targetGroups}
                            allTargets={allTargets}
                            selectedTargetIds={selectedTargetIds}
                            toggleTarget={toggleTarget}
                            selectAllTargets={selectAllTargets}
                            clearSelectedTargets={clearSelectedTargets}
                            selectAllSubTargets={selectAllSubTargets}
                            selectExcludeMutedTargets={selectExcludeMutedTargets}
                        />
                    )}

                    {errorText ? (
                        <span className="hs-type-body" style={{ color: "var(--qt-danger-text)" }}>
                            {errorText}
                        </span>
                    ) : null}

                    {shouldShowProgress ? (
                        <div className="rounded border border-qt-border bg-qt-window p-2">
                            <ProgressBar
                                percentage={displayProgress}
                                label={progressLabel}
                                completed={exportCompleted}
                                /*
                                 * 长任务必须能取消：一次多目标导出可能跑几分钟，
                                 * 而进度区此前只有读数、没有出口。后端本来就有
                                 * `cancel_export_audio`（页脚的取消也走它），
                                 * 这里只是把它接到进度条上。
                                 */
                                showCancel={!exportCompleted && exportProgress.active}
                                onCancel={() => void cancelRunningExport()}
                            />
                        </div>
                    ) : null}
                </AppForm>
            </AppDialog>
            <ExportConflictDialog
                conflictDialog={conflictDialog}
                setConflictDialog={setConflictDialog}
                conflictResolverRef={conflictResolverRef}
            />
        </>
    );
}
