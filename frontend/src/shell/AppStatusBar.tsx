/**
 * Status-bar contents of the app shell: the desktop footer row (notice,
 * progress chips, status/error line, playhead readout, plugin apply status)
 * and the reduced mobile status line. Owns the status/error text mapping.
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { Flex } from "@radix-ui/themes";
import { useAppDispatch, useAppSelector } from "../app/hooks";
import { AppPanelNoticeChip } from "../components/layout/AppPanelNoticeChip";
import { AppStatusProgressChips } from "../components/layout/AppStatusProgressChips";
import { McpActivityIndicator } from "../components/layout/McpActivityIndicator";
import { ParamDataLoadingChip } from "../components/layout/ParamDataLoadingChip";
import { PitchAnalysisStatusChip } from "../components/layout/PitchAnalysisStatusChip";
import { ParamBlockAnalysisStatus } from "../components/layout/pianoRoll/panel/ParamBlockAnalysisStatus";
import { ParamBlockFeedbackChip } from "../components/layout/pianoRoll/panel/ParamBlockFeedbackChip";
import { PlayheadTimeReadoutSlot } from "../components/layout/transport/PlayheadTimeReadoutSlot";
import { PluginApplyStatus } from "../features/ara/PluginApplyStatus";
import { CaptureHostLinkExportControl } from "../features/hostLink/HostLinkExportControl";
import { fetchTimeline } from "../features/session/thunks/transportThunks";
import { useI18n } from "../i18n/I18nProvider";
import type { MessageKey } from "../i18n/messages";
import { isPluginMode } from "../services/hostCapabilities";
import { AppStatusChip } from "../ui";
import { clipboardErrorKey } from "../utils/clipboardError";
import { resolveStatusText } from "../utils/statusText";
import { errorCodeKey, statusKey } from "./statusMessages";
import type { StatusNotice } from "./useStatusNotice";
import {
    selectError,
    selectImportInFlight,
    selectStatus,
    selectStatusDetail,
} from "../features/session/selectors/jobs";

// ── 导入等待提示（延迟点亮）────────────────────────────────────────────
// 导入走的是盘 IO + 容器探测 + 声道判定，正常只在毫秒级结束，因此**不能**
// 一发起就点亮加载态 —— 那会让每次导入都闪一下，比不提示更烦人。超过门槛
// 还没结束才说明这次真的慢（慢盘 / 网络盘 / 超大文件），此时才点。
const IMPORT_BUSY_DELAY_MS = 300;

function useImportBusy(): boolean {
    const importInFlight = useAppSelector(selectImportInFlight);
    const importGenerationRef = useRef(0);
    const [slowImportGeneration, setSlowImportGeneration] = useState(0);
    useEffect(() => {
        const generation = ++importGenerationRef.current;
        if (importInFlight <= 0) return;
        const timer = setTimeout(() => setSlowImportGeneration(generation), IMPORT_BUSY_DELAY_MS);
        return () => clearTimeout(timer);
    }, [importInFlight]);
    return importInFlight > 0 && slowImportGeneration === importGenerationRef.current;
}

/** Status line text: the mapped error when there is one, otherwise the status. */
function useStatusLine() {
    const { t, tVars, plural } = useI18n();
    const status = useAppSelector(selectStatus);
    const error = useAppSelector(selectError);
    /**
     * 当前状态行的补充说明（后端原文）。只在"音频块编辑被拒绝"时展示 ——
     * 那一条本身没有信息量，而原文能直接指出是宿主还没追上、还是某个字段被拒。
     */
    const statusDetail = useAppSelector(selectStatusDetail);
    const statusDetailText =
        status === "Clip edit rejected" && statusDetail ? statusDetail : undefined;
    const statusText = useMemo(
        () =>
            resolveStatusText(status, statusKey, (key, count) =>
                count === undefined
                    ? (t(key as MessageKey) as string)
                    : plural(key as MessageKey, count),
            ),
        [status, t, plural],
    );

    // 剪贴板错误码可能带回退链后缀/细节，先经 token 精确映射为 i18n key
    // （未收录的码回退显示原文，保留诊断信息）。
    const mappedErrorKey = error ? (errorCodeKey[error] ?? clipboardErrorKey(error)) : "";
    const errorText = error
        ? tVars("common_label_value", {
              label: t("status_error_prefix"),
              value: mappedErrorKey ? t(mappedErrorKey as MessageKey) : error,
          })
        : statusText;
    return { hasError: Boolean(error), errorText, statusDetailText };
}

type NoticeProps = Pick<StatusNotice, "noticeText" | "noticeTone" | "noticeTooltip">;

/*
 * 状态栏内容。
 *
 * 【为什么抽成组件而不是复制两份 JSX】桌面把它放在底部状态条、移动端放在底栏
 * 最后一行 —— 容器不同、内容相同。复制一份是最容易漂移的写法（改一处忘一处），
 * 而漂移的症状是"手机上看到的状态和桌面上说的不是一回事"。
 */
export function DesktopStatusBar({ noticeText, noticeTone, noticeTooltip }: NoticeProps) {
    const dispatch = useAppDispatch();
    const { t } = useI18n();
    const importBusy = useImportBusy();
    const { hasError, errorText, statusDetailText } = useStatusLine();
    return (
        <Flex
            align="center"
            justify="between"
            className="daw-statusbar h-qt-bar-status border-t border-qt-border px-1 select-none gap-2"
        >
            <Flex align="center" gap="1" className="truncate min-w-0">
                {/* 排列规则：**长时效的提示在前，短时效的进度片在后**。
                    绿色提示位（后台缓存统计 / 自动声道折叠）会挂十几秒，而
                    紫色进度片（拉伸、波形分析、渲染…）只是几百毫秒的过客。
                    若把进度片放在前面，它每出现/消失一次，后面所有片就整体
                    横移一次 —— 用户视线里"提示在乱动"。把长时效的钉在最左，
                    短的插在它右侧，左侧位置就永远稳定。 */}
                {noticeText ? (
                    <AppStatusChip tone={noticeTone} tooltip={noticeTooltip || undefined}>
                        {noticeText}
                    </AppStatusChip>
                ) : null}
                {importBusy ? (
                    <AppStatusChip tone="accent">{t("status_importing")}</AppStatusChip>
                ) : null}
                {/* 面板提示（MIDI 编辑器等）：它们不再有自己的状态条。 */}
                <AppPanelNoticeChip />
                <PitchAnalysisStatusChip />
                <ParamBlockAnalysisStatus enabled />
                <ParamBlockFeedbackChip />
                <ParamDataLoadingChip />
                <AppStatusProgressChips />
                <McpActivityIndicator />
                <span
                    className="hs-type-label truncate"
                    style={{
                        ...(hasError ? { color: "var(--qt-danger-text)" } : {}),
                        ...(statusDetailText ? { cursor: "help" } : {}),
                    }}
                    title={statusDetailText}
                    data-status-detail={statusDetailText ? "1" : undefined}
                >
                    {errorText}
                </span>
            </Flex>
            <PlayheadTimeReadoutSlot slot="statusBar" />
            {isPluginMode() ? (
                <>
                    <PluginApplyStatus
                        onTimelineChanged={async () => {
                            await dispatch(fetchTimeline()).unwrap();
                        }}
                    />
                    <CaptureHostLinkExportControl />
                </>
            ) : null}
        </Flex>
    );
}

/*
 * 移动端的状态栏：只留**两件事** —— 一条长时效提示、一条错误。
 *
 * 【为什么不是同一份内容】桌面状态条有 24px 高、整行宽，能摆 6 个进度片；
 * 移动端底栏那一行还要容纳修饰键行与传输按钮，390px 宽装不下 6 个片。而进度
 * 本身在画布上已有反馈（渲染中/分析中会改变光标与波形），这里只留"用户需要
 * 读一句话才能决定下一步"的两类。
 */
export function MobileStatusBar({ noticeText, noticeTone }: NoticeProps) {
    const { errorText } = useStatusLine();
    return (
        <div
            className="flex items-center gap-1 truncate px-1 text-qt-micro"
            style={{ minHeight: "var(--qt-bar-status)" }}
        >
            {noticeText ? <AppStatusChip tone={noticeTone}>{noticeText}</AppStatusChip> : null}
            <AppPanelNoticeChip />
            <McpActivityIndicator />
            <span className="truncate text-qt-text-muted">{errorText}</span>
        </div>
    );
}
