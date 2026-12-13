/**
 * Toolbar group: auto crossfade, split transition, snap and ripple editing toggles.
 */
import { AppToolbarGroup } from "../../../../ui/Toolbar";
import { AppIconButton } from "../../../../ui";
import { persistUiSettings } from "../../../../features/session/thunks/runtimeThunks";
import {
    toggleAutoCrossfade,
    toggleSplitTransition,
    toggleSnap,
    toggleRippleEnabled,
    setRippleScope,
} from "../../../../features/session/slices/timelinePrefsSlice";
import { RippleButton } from "./RippleButton";
import type { ToolbarStripModel } from "../useToolbarStripModel";

export function EditTogglesGroup({ model }: { model: ToolbarStripModel }) {
    const {
        dispatch,
        s,
        tf,
        setSnapSettingsOpen,
        setSplitTransitionOpen,
        snapToggleHeld,
        snapGestureActive,
        effectiveSnapVisual,
    } = model;
    return (
        <AppToolbarGroup>
            {/* Auto Crossfade */}
            <AppIconButton
                data-toolbar-control="crossfade"
                active={s.autoCrossfadeEnabled}
                // 激活时用主题强调色（旧写法不带 color，Radix 回落强调色）
                emphasis="accent"
                tooltip={tf("auto_crossfade")}
                tabIndex={-1}
                onClick={() => {
                    dispatch(toggleAutoCrossfade());
                    void dispatch(persistUiSettings());
                }}
                icon={
                    /* X icon for crossfade */
                    <svg
                        width="15"
                        height="15"
                        viewBox="0 0 15 15"
                        fill="none"
                        xmlns="http://www.w3.org/2000/svg"
                    >
                        <path
                            d="M2 12L7.5 3L13 12"
                            stroke="currentColor"
                            strokeWidth="1.2"
                            fill="none"
                        />
                        <path
                            d="M2 3L7.5 12L13 3"
                            stroke="currentColor"
                            strokeWidth="1.2"
                            fill="none"
                            opacity="0.5"
                        />
                    </svg>
                }
            />

            {/* Split Transition */}
            <AppIconButton
                data-toolbar-control="splitTransition"
                active={s.splitTransitionEnabled}
                // 激活时用主题强调色（旧写法不带 color，Radix 回落强调色）
                emphasis="accent"
                tooltip={tf("split_transition_tooltip")}
                tabIndex={-1}
                onClick={() => {
                    dispatch(toggleSplitTransition());
                    void dispatch(persistUiSettings());
                }}
                onContextMenu={(e) => {
                    e.preventDefault();
                    setSplitTransitionOpen(true);
                }}
                icon={
                    <svg
                        width="15"
                        height="15"
                        viewBox="0 0 15 15"
                        fill="none"
                        xmlns="http://www.w3.org/2000/svg"
                    >
                        <path d="M7.5 1.5V13.5" stroke="currentColor" strokeWidth="1.2" />
                        <path d="M3.5 3.5L7.5 5.5L3.5 7.5Z" fill="currentColor" opacity="0.85" />
                        <path d="M11.5 7.5L7.5 9.5L11.5 11.5Z" fill="currentColor" opacity="0.45" />
                    </svg>
                }
            />

            {/* Snap */}
            <AppIconButton
                data-toolbar-control="snap"
                active={effectiveSnapVisual}
                // 激活时用主题强调色（旧写法不带 color，Radix 回落强调色）
                emphasis="accent"
                tooltip={`${tf("common_snap")}${
                    snapGestureActive && snapToggleHeld
                        ? ` · ${tf("common_snap")}: ${tf("snap_toggle_inverted")}`
                        : ""
                }`}
                tabIndex={-1}
                onClick={() => {
                    dispatch(toggleSnap());
                    void dispatch(persistUiSettings());
                }}
                onContextMenu={(e) => {
                    e.preventDefault();
                    setSnapSettingsOpen(true);
                }}
                icon={
                    <svg
                        width="15"
                        height="15"
                        viewBox="0 0 24 24"
                        fill="none"
                        xmlns="http://www.w3.org/2000/svg"
                    >
                        <path
                            d="m6 15-4-4 6.75-6.77a7.79 7.79 0 0 1 11 11L13 22l-4-4 6.39-6.36a2.14 2.14 0 0 0-3-3L6 15Z"
                            stroke="currentColor"
                            strokeWidth="2"
                            strokeLinecap="round"
                            strokeLinejoin="round"
                        />
                        <path
                            d="m5 8 4 4"
                            stroke="currentColor"
                            strokeWidth="2"
                            strokeLinecap="round"
                            strokeLinejoin="round"
                        />
                        <path
                            d="m12 15 4 4"
                            stroke="currentColor"
                            strokeWidth="2"
                            strokeLinecap="round"
                            strokeLinejoin="round"
                        />
                    </svg>
                }
            />

            {/* 波纹编辑：左键开关，右键选择方向（按轨道 / 全部轨道） */}
            <RippleButton
                enabled={s.rippleEnabled}
                scope={s.rippleScope}
                onToggle={() => {
                    dispatch(toggleRippleEnabled());
                    void dispatch(persistUiSettings());
                }}
                onSelectScope={(next) => {
                    dispatch(setRippleScope(next));
                    // 选方向 = 立即生效：方向是"要跟进谁"的声明，只有开着才有意义。
                    if (!s.rippleEnabled) dispatch(toggleRippleEnabled());
                    void dispatch(persistUiSettings());
                }}
            />
        </AppToolbarGroup>
    );
}
