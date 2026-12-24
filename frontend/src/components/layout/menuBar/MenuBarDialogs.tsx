/**
 * Settings and maintenance dialogs opened from the menu bar. They stay
 * mounted in the menu bar (not inside a dropdown, which unmounts on close);
 * heavy ones are lazy-loaded only while open.
 */
import { lazy, Suspense } from "react";
import { useAppDispatch } from "../../../app/hooks";
import { clearWaveformCacheRemote } from "../../../features/session/thunks/runtimeThunks";
import { setSearchSettingsDialogOpen } from "../../../features/session/slices/appPrefsSlice";
import { useI18n } from "../../../i18n/I18nProvider";
import type { AutoBackupSettings } from "../../../services/api/project";
import { AppConfirmDialog } from "../../../ui";
import { DockLayoutDialogs } from "../../dock/DockLayoutMenu";
import { AboutDialog } from "../AboutDialog";
import { AutoBackupDialog } from "../AutoBackupDialog";
import { ChannelImportDialog } from "../ChannelImportDialog";
import { ParamBlockSettingsDialog } from "../ParamBlockSettingsDialog";
import { PenInputDialog } from "../PenInputDialog";
import { RecordingSettingsDialog } from "../RecordingSettingsDialog";
import { SearchSettingsDialog } from "../SearchSettingsDialog";
import { SnapGridSettingsDialog } from "../SnapGridSettingsDialog";
import { SplitTransitionSettingsDialog } from "../SplitTransitionSettingsDialog";
import { TimelineDisplaySettingsDialog } from "../TimelineDisplaySettingsDialog";
import type { MenuBarDialogState } from "./useMenuBarDialogState";

const KeybindingsDialog = lazy(() =>
    import("../KeybindingsDialog").then((module) => ({ default: module.KeybindingsDialog })),
);
const ExportAudioDialog = lazy(() =>
    import("../ExportAudioDialog").then((module) => ({ default: module.ExportAudioDialog })),
);
const RenderCacheDialog = lazy(() =>
    import("../RenderCacheDialog").then((module) => ({ default: module.RenderCacheDialog })),
);
const AgentAccessDialog = lazy(() =>
    import("../AgentAccessDialog").then((module) => ({ default: module.AgentAccessDialog })),
);
const VibratoDialog = lazy(() =>
    import("../VibratoDialog").then((module) => ({ default: module.VibratoDialog })),
);
const BenchmarkDialog = lazy(() =>
    import("../BenchmarkDialog").then((module) => ({ default: module.BenchmarkDialog })),
);

export interface MenuBarDialogsProps {
    dialogs: MenuBarDialogState;
    autoBackupSettings: AutoBackupSettings;
    onAutoBackupSettingsSaved: (settings: AutoBackupSettings) => void;
    searchSettingsDialogOpen: boolean;
    editParam: string;
}

export function MenuBarDialogs({
    dialogs,
    autoBackupSettings,
    onAutoBackupSettingsSaved,
    searchSettingsDialogOpen,
    editParam,
}: MenuBarDialogsProps) {
    const dispatch = useAppDispatch();
    const { tf } = useI18n();
    const { isOpen, dialogProps } = dialogs;
    return (
        <>
            {/* 快捷键设置对话框：只在打开时加载，避免把整块编辑器塞进首屏。 */}
            {isOpen("keybindings") ? (
                <Suspense fallback={null}>
                    <KeybindingsDialog {...dialogProps("keybindings")} />
                </Suspense>
            ) : null}
            {isOpen("mcp") ? (
                <Suspense fallback={null}>
                    <AgentAccessDialog {...dialogProps("mcp")} />
                </Suspense>
            ) : null}

            {/* 停靠窗体的「窗口 / 布局」二级菜单所触发的对话框（常驻，
                不能放进视图菜单的 Content —— 菜单关闭时那里会卸载）。 */}
            <DockLayoutDialogs />

            <TimelineDisplaySettingsDialog {...dialogProps("timeDisplaySettings")} />

            <SnapGridSettingsDialog {...dialogProps("snapSettings")} />
            <SplitTransitionSettingsDialog {...dialogProps("splitTransitionSettings")} />
            <ParamBlockSettingsDialog {...dialogProps("paramBlockSettings")} />

            {isOpen("exportAudio") ? (
                <Suspense fallback={null}>
                    <ExportAudioDialog {...dialogProps("exportAudio")} />
                </Suspense>
            ) : null}

            <AutoBackupDialog
                {...dialogProps("autoBackup")}
                settings={autoBackupSettings}
                onSettingsSaved={onAutoBackupSettingsSaved}
            />

            <SearchSettingsDialog
                open={searchSettingsDialogOpen}
                onOpenChange={(open) => dispatch(setSearchSettingsDialogOpen(open))}
            />

            <ChannelImportDialog {...dialogProps("channelImport")} />
            <PenInputDialog {...dialogProps("penInput")} />
            {isOpen("renderCache") ? (
                <Suspense fallback={null}>
                    <RenderCacheDialog {...dialogProps("renderCache")} />
                </Suspense>
            ) : null}

            {/* 颤音预设库：与右键菜单的「管理预设…」共用同一个对话框 */}
            {isOpen("vibrato") ? (
                <Suspense fallback={null}>
                    <VibratoDialog {...dialogProps("vibrato")} editParam={editParam} />
                </Suspense>
            ) : null}

            <RecordingSettingsDialog {...dialogProps("recording")} />

            {/* Inference device benchmark */}
            {isOpen("benchmark") ? (
                <Suspense fallback={null}>
                    <BenchmarkDialog {...dialogProps("benchmark")} />
                </Suspense>
            ) : null}

            {/* 清空波形缓存：代价高的破坏性维护操作，先确认再执行。
                缓存重建代价高，且下拉菜单关闭即卸载，故由常驻菜单栏托管。 */}
            <AppConfirmDialog
                {...dialogProps("waveformCacheConfirm")}
                title={tf("menu_clear_waveform_cache")}
                message={tf("menu_clear_waveform_cache_confirm")}
                confirmLabel={tf("menu_clear_waveform_cache")}
                cancelLabel={tf("cancel")}
                intent="danger"
                onConfirm={() => {
                    void dispatch(clearWaveformCacheRemote());
                }}
            />

            {/* 关于对话框：简介 + 版本 + Commit（可点击跳转源码快照）+ 仓库链接 */}
            <AboutDialog {...dialogProps("about")} />
        </>
    );
}
