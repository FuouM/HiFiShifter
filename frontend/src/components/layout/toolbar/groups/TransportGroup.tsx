/**
 * Toolbar group: transport buttons (stop / play / record with its menu, countdown and
 * error readout); shown but inert in plugin mode when the host transport is not controllable.
 */
import { isPluginMode, canControlHostTransport } from "../../../../services/hostCapabilities";
import { Flex, Box } from "@radix-ui/themes";
import { PauseIcon, PlayIcon, StopIcon } from "@radix-ui/react-icons";
import { TransportIconButton } from "../../transport/TransportIconButton";
import { AppAnchoredMenu } from "../../../../ui/Menu";
import { AppToolbarGroup } from "../../../../ui/Toolbar";
import { SlotText } from "../../../../ui";
import {
    playOriginal,
    stopAudioPlayback,
} from "../../../../features/session/thunks/transportThunks";
import {
    cancelRecordingCountdown,
    loadRecordingApps,
    loadRecordingDevices,
    loadRecordingSettings,
    startRecordingFlow,
    stopRecordingFlow,
} from "../../../../features/recording/recordingSlice";
import type { ToolbarStripModel } from "../useToolbarStripModel";

export function TransportGroup({ model }: { model: ToolbarStripModel }) {
    const {
        dispatch,
        isPlaying,
        recording,
        t,
        tf,
        setRecordingSettingsOpen,
        recordingMenuOpen,
        setRecordingMenuOpen,
        recordingMenuAnchorRef,
        recordingMenuRef,
        recordingTooltip,
        formatRecordingTime,
        recordingErrorMessage,
        applyRecordingSettings,
    } = model;
    const hostTransport = canControlHostTransport();
    const inert = isPluginMode() && !hostTransport;
    return (
        <AppToolbarGroup>
            {/* 传输组统一走 TransportIconButton：同一 size / 盒模型 / 填充家族。
                此前 Stop 是文字 Button、Play 是 IconButton、Record 是 Box 包裹的
                IconButton —— 三套盒子并排，填充边界必然不齐。 */}
            <TransportIconButton
                tone="neutral"
                fill="soft"
                icon={<StopIcon />}
                tooltip={
                    inert
                        ? t("plugin_transport_host_only")
                        : isPluginMode()
                          ? t("plugin_transport_stop")
                          : t("action_stop")
                }
                disabled={inert}
                onClick={() => {
                    if (inert) return;
                    dispatch(stopAudioPlayback({ restoreAnchor: true }));
                }}
            />
            <TransportIconButton
                tone="accent"
                fill="solid"
                icon={isPlaying ? <PauseIcon /> : <PlayIcon />}
                tooltip={
                    inert
                        ? t("plugin_transport_host_only")
                        : isPluginMode()
                          ? t("plugin_transport_play")
                          : isPlaying
                            ? tf("action_pause")
                            : t("action_play_out")
                }
                disabled={inert}
                onClick={() => {
                    if (inert) return;
                    if (isPlaying) {
                        dispatch(stopAudioPlayback());
                        return;
                    }
                    dispatch(playOriginal());
                }}
            />
            {!isPluginMode() && (
                <Box
                    ref={recordingMenuAnchorRef}
                    style={{ position: "relative" }}
                    data-hs-context-menu
                >
                    <TransportIconButton
                        /* 录音语义色：待机 **soft 红**、录制中 **solid 红** —— 与
                           改动前逐字一致（原先就是 `variant={active ? "solid" : "soft"}`
                           + `color="red"`）。红色在待机时就出现，是因为"这是一个录音
                           键"必须一眼可辨；录制中加实心只是把"正在录"再放大一档。

                           曾把这里固定成 solid 来治"填充边界不齐"——那是**诊断错了
                           病**：不齐来自三个按钮各用一套盒模型，不是来自 soft/solid
                           的填充色。盒模型现在由 index.css 的
                           `[data-hs-transport-button].app-icon-button` 对所有变体归一化，
                           因此变体可以自由切换而盒子不动。 */
                        tone="danger"
                        fill="soft"
                        active={recording.active}
                        icon={
                            recording.active ? (
                                <svg width="15" height="15" viewBox="0 0 15 15" fill="currentColor">
                                    <rect x="4" y="4" width="7" height="7" rx="1.2" />
                                </svg>
                            ) : (
                                <svg width="15" height="15" viewBox="0 0 15 15" fill="currentColor">
                                    <circle cx="7.5" cy="7.5" r="4.2" />
                                </svg>
                            )
                        }
                        tooltip={recordingTooltip}
                        disabled={recording.busy && recording.countdownRemaining === 0}
                        onClick={() => {
                            if (recording.active) {
                                void dispatch(stopRecordingFlow());
                            } else if (recording.countdownRemaining > 0) {
                                void dispatch(cancelRecordingCountdown());
                            } else {
                                void dispatch(startRecordingFlow());
                            }
                        }}
                        onContextMenu={(event) => {
                            event.preventDefault();
                            if (isPluginMode()) return;
                            setRecordingMenuOpen(true);
                            void dispatch(loadRecordingSettings());
                            // 每次打开菜单都强制重新枚举设备/应用，
                            // 避免展示上次加载的过时列表（设备热插拔、应用退出等）。
                            void dispatch(loadRecordingDevices({ force: true }));
                            void dispatch(loadRecordingApps({ force: true }));
                        }}
                    />
                    <AppAnchoredMenu
                        open={recordingMenuOpen}
                        anchorRef={recordingMenuAnchorRef}
                        menuRef={recordingMenuRef}
                        ariaLabel={tf("recording_source_mode")}
                        onClose={() => setRecordingMenuOpen(false)}
                        items={[
                            {
                                key: "mode-heading",
                                heading: true,
                                label: tf("recording_source_mode"),
                            },
                            {
                                key: "mode-device",
                                label: tf("recording_mode_device"),
                                checked: recording.settings.captureMode === "device",
                                onSelect: () =>
                                    void applyRecordingSettings({
                                        captureMode: "device",
                                    }),
                            },
                            {
                                key: "mode-loopback",
                                label: tf("recording_mode_loopback"),
                                checked: recording.settings.captureMode === "loopback",
                                onSelect: () =>
                                    void applyRecordingSettings({
                                        captureMode: "loopback",
                                    }),
                            },
                            {
                                key: "mode-application",
                                label: tf("recording_mode_application"),
                                checked: recording.settings.captureMode === "application",
                                onSelect: () =>
                                    void applyRecordingSettings({
                                        captureMode: "application",
                                    }),
                            },
                            {
                                key: "source-heading",
                                heading: true,
                                separatorBefore: true,
                                label: tf(
                                    recording.settings.captureMode === "application"
                                        ? "recording_application"
                                        : "recording_device",
                                ),
                            },
                            ...(recording.settings.captureMode === "device"
                                ? [
                                      {
                                          key: "device-default",
                                          label: tf("recording_device_default"),
                                          checked: recording.settings.sourceDevice === "default",
                                          onSelect: () =>
                                              void applyRecordingSettings({
                                                  sourceDevice: "default",
                                              }),
                                      },
                                      ...recording.devices
                                          .filter(
                                              (device) =>
                                                  !device.isLoopback && device.id !== "default",
                                          )
                                          .map((device) => ({
                                              key: device.id,
                                              label: device.name,
                                              checked:
                                                  recording.settings.sourceDevice === device.id,
                                              onSelect: () =>
                                                  void applyRecordingSettings({
                                                      sourceDevice: device.id,
                                                  }),
                                          })),
                                  ]
                                : recording.settings.captureMode === "loopback"
                                  ? [
                                        {
                                            key: "loopback-default",
                                            label: tf("recording_loopback_default"),
                                            checked:
                                                recording.settings.loopbackDevice === "default",
                                            onSelect: () =>
                                                void applyRecordingSettings({
                                                    loopbackDevice: "default",
                                                }),
                                        },
                                        ...recording.devices
                                            .filter(
                                                (device) =>
                                                    device.isLoopback &&
                                                    device.id !== "loopback:default",
                                            )
                                            .map((device) => ({
                                                key: device.id,
                                                label: device.name,
                                                checked:
                                                    recording.settings.loopbackDevice === device.id,
                                                onSelect: () =>
                                                    void applyRecordingSettings({
                                                        loopbackDevice: device.id,
                                                    }),
                                            })),
                                    ]
                                  : [
                                        ...(recording.settings.captureAppId &&
                                        !recording.apps.some(
                                            (app) => app.id === recording.settings.captureAppId,
                                        )
                                            ? [
                                                  {
                                                      key: recording.settings.captureAppId,
                                                      label:
                                                          recording.settings.captureAppName ||
                                                          recording.settings.captureAppId,
                                                      checked: true,
                                                      onSelect: () =>
                                                          void applyRecordingSettings({
                                                              captureAppId:
                                                                  recording.settings.captureAppId,
                                                              captureAppName:
                                                                  recording.settings.captureAppName,
                                                              captureAppProcess:
                                                                  recording.settings
                                                                      .captureAppProcess,
                                                          }),
                                                  },
                                              ]
                                            : []),
                                        ...recording.apps.map((app) => ({
                                            key: app.id,
                                            label: app.name,
                                            checked: recording.settings.captureAppId === app.id,
                                            onSelect: () =>
                                                void applyRecordingSettings({
                                                    captureAppId: app.id,
                                                    captureAppName: app.name,
                                                    captureAppProcess: app.processName,
                                                }),
                                        })),
                                    ]),
                            {
                                key: "settings",
                                label: tf("recording_context_settings"),
                                separatorBefore: true,
                                onSelect: () => setRecordingSettingsOpen(true),
                            },
                        ]}
                    />
                </Box>
            )}
            {recording.active || recording.countdownRemaining > 0 ? (
                <Flex align="center" gap="1" className="shrink-0">
                    <span
                        className="hs-type-label tabular-nums"
                        style={recording.active ? { color: "var(--qt-danger-text)" } : undefined}
                    >
                        {recording.countdownRemaining > 0 ? (
                            <SlotText
                                text={`-${recording.countdownRemaining}`}
                                reserveText="-99"
                                data-testid="recording-countdown"
                            />
                        ) : (
                            formatRecordingTime(recording.elapsedSec)
                        )}
                    </span>
                    <div
                        style={{
                            width: 48,
                            height: 6,
                            borderRadius: "var(--qt-radius-pill)",
                            background: "var(--qt-border)",
                            overflow: "hidden",
                            flexShrink: 0,
                        }}
                    >
                        <div
                            style={{
                                width: `${Math.min(100, Math.round((recording.level || 0) * 100))}%`,
                                height: "100%",
                                background:
                                    recording.level > 0.98
                                        ? "var(--qt-danger-text)"
                                        : "var(--qt-danger-border)",
                                transition: "width 80ms linear",
                            }}
                        />
                    </div>
                </Flex>
            ) : null}
            {recording.error ? (
                <span
                    className="hs-type-label truncate"
                    data-tooltip={recording.error}
                    style={{ maxWidth: 220, color: "var(--qt-danger-text)" }}
                >
                    {recordingErrorMessage(recording.error)}
                </span>
            ) : null}
        </AppToolbarGroup>
    );
}
