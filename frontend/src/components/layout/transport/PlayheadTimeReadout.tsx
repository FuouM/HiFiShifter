/**
 * Playhead time readout: single-line, shown in four mount slots (only one primary instance at a time).
 * Design notes: docs/frontend/components/layout/transport/PlayheadTimeReadout.md
 */
import { useCallback, useState } from "react";
import { shallowEqual } from "react-redux";

import { useAppSelector } from "../../../app/hooks";
import { isTransportAdvancing } from "../../../features/session/selectors/transport";
import { useI18n } from "../../../i18n/I18nProvider";
import { useVisualPlayhead } from "../../../hooks/useVisualPlayhead";
import { SlotText } from "../../../ui/SlotText";
import { usePlayheadTimeFormat } from "./usePlayheadTimeFormat";
import {
    selectIsPlaying,
    selectPlayheadSampledAtMs,
    selectPlayheadSec,
    selectRuntime,
} from "../../../features/session/selectors/transport";

export interface PlayheadTimeReadoutProps {
    variant: "toolbar" | "statusBar" | "trackHeader" | "detached";
    /** 是否使用共享视觉播放头插值；独立窗口与轨道头传 false。 */
    interpolate?: boolean;
    /** 右键菜单等外部交互（读数本身不认识"放置位置"这件事）。 */
    onContextMenu?: (event: React.MouseEvent<HTMLDivElement>) => void;
}

export function PlayheadTimeReadout({
    variant,
    interpolate = true,
    onContextMenu,
}: PlayheadTimeReadoutProps) {
    const { t } = useI18n();
    const selector = useAppSelector(
        (state) => ({
            playheadSec: selectPlayheadSec(state),
            playheadSampledAtMs: selectPlayheadSampledAtMs(state),
            isPlaying: selectIsPlaying(state),
            playbackWaitingForRender: selectRuntime(state).playbackWaitingForRender,
            playbackPositionSec: selectRuntime(state).playbackPositionSec,
            positionAdvancing: selectRuntime(state).positionAdvancing,
            positionAgeMs: selectRuntime(state).positionAgeMs,
        }),
        shallowEqual,
    );
    const [interpolatedSec, setInterpolatedSec] = useState(selector.playheadSec);
    const transportAdvancing = isTransportAdvancing(selector);
    useVisualPlayhead({
        enabled: interpolate,
        syncedPlayheadSec: selector.playheadSec,
        syncedAtMs: selector.playheadSampledAtMs,
        isTransportAdvancing: transportAdvancing,
        onFrame: useCallback((sec: number) => setInterpolatedSec(sec), []),
    });
    const visualSec = interpolate ? interpolatedSec : selector.playheadSec;

    const { formatted, reservePrimary, reserveSecondary } = usePlayheadTimeFormat(visualSec);
    const ariaLabel = t("playhead_time_readout") + ": " + formatted.combined;
    const showSecondary = formatted.secondaryLabel !== null;

    if (variant === "toolbar" || variant === "statusBar") {
        return (
            <div
                className={
                    variant === "statusBar"
                        ? "flex h-qt-bar-status shrink-0 items-center gap-1.5 px-2 leading-none"
                        : "flex shrink-0 items-center gap-1.5 px-1 leading-none"
                }
                data-playhead-time-readout={variant}
                data-playhead-sec={visualSec.toFixed(6)}
                data-tooltip={formatted.combined}
                aria-label={ariaLabel}
                onContextMenu={onContextMenu}
            >
                <SlotText
                    accessibleText={null}
                    text={formatted.primaryLabel}
                    reserveText={reservePrimary}
                    className="hs-type-mono text-qt-sm font-medium tabular-nums text-qt-text"
                />
                {showSecondary ? (
                    <>
                        {/* 分隔符只做视觉切分：用边框色，不用低对比文字。 */}
                        <span aria-hidden="true" className="text-qt-border">
                            ·
                        </span>
                        <SlotText
                            accessibleText={null}
                            text={formatted.secondaryLabel ?? ""}
                            reserveText={reserveSecondary ?? undefined}
                            className="hs-type-mono text-qt-sm font-normal tabular-nums text-qt-text"
                        />
                    </>
                ) : null}
            </div>
        );
    }

    if (variant === "trackHeader") {
        /*
         * 【为什么比工具栏小一号】轨道头列宽是用户可拖的（出厂 256px，插件首用 140px），
         * 而两段时间串在 13px 下已经接近这个宽度。11px + 等宽数字让两段在出厂宽度下
         * 一次放下，用户把列拖窄时也还有余量。
         *
         * 【为什么主单位 `shrink-0`、副单位可收缩】列再窄下去总得裁掉一点：裁主单位
         * 会连"这是第几小节"都读不出来，裁副单位只是少了那一段。因此主单位永不收缩，
         * 副单位按剩余宽度收缩并在尾部裁切（全文始终在气泡与 `aria-label` 里）。
         *
         * 【为什么不预留宽度】预留会把两段一起顶到裁切边缘，反而先牺牲主单位。
         */
        return (
            <div
                className="min-w-0 flex flex-1 justify-end overflow-hidden pr-5"
                data-playhead-time-readout="trackHeader"
                data-playhead-sec={visualSec.toFixed(6)}
                data-tooltip={formatted.combined}
                aria-label={ariaLabel}
                onContextMenu={onContextMenu}
            >
                <span className="flex min-w-0 items-baseline justify-end gap-1">
                    <SlotText
                        accessibleText={null}
                        text={formatted.primaryLabel}
                        tooltip={formatted.combined}
                        selectable
                        className="text-qt-xs font-medium tabular-nums text-qt-text text-right leading-none whitespace-nowrap shrink-0"
                    />
                    {showSecondary ? (
                        <>
                            <span
                                aria-hidden="true"
                                className="text-qt-border text-qt-xs leading-none shrink-0"
                            >
                                ·
                            </span>
                            {/*
                              副单位外面多一层可收缩的盒子：`SlotText` 用内联
                              `min-width` 钉住自己的宽度（那是它防抖的机制），
                              所以收缩只能发生在它**外面**——外层收窄，内层照旧
                              等宽，多出来的部分被裁掉。
                            */}
                            <span className="flex min-w-0 overflow-hidden">
                                <SlotText
                                    accessibleText={null}
                                    text={formatted.secondaryLabel ?? ""}
                                    tooltip={formatted.combined}
                                    selectable
                                    className="text-qt-xs font-normal tabular-nums text-qt-text text-right leading-none whitespace-nowrap"
                                />
                            </span>
                        </>
                    ) : null}
                </span>
            </div>
        );
    }

    return (
        <div
            className="flex h-qt-bar-status items-center justify-end gap-1.5 px-2"
            data-playhead-time-readout="detached"
            data-playhead-sec={visualSec.toFixed(6)}
            data-tooltip={formatted.combined}
            aria-label={ariaLabel}
            onContextMenu={onContextMenu}
        >
            <SlotText
                accessibleText={null}
                text={formatted.primaryLabel}
                reserveText={reservePrimary}
                tooltip={formatted.combined}
                className="hs-type-mono text-qt-xs tabular-nums text-qt-text"
            />
            {showSecondary ? (
                <>
                    <span aria-hidden="true" className="text-qt-border text-qt-xs leading-none">
                        ·
                    </span>
                    <SlotText
                        accessibleText={null}
                        text={formatted.secondaryLabel ?? ""}
                        reserveText={reserveSecondary ?? undefined}
                        tooltip={formatted.combined}
                        className="hs-type-mono text-qt-xs tabular-nums text-qt-text"
                    />
                </>
            ) : null}
        </div>
    );
}
