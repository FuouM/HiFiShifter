/**
 * "File" menu definition (standalone and plugin variants).
 */
import { SAVE_PROJECT_AS_FORMATS } from "../../../features/session/saveProjectAsMenu";
import { canImportHostAudio, isPluginMode } from "../../../services/hostCapabilities";
import type { AppMenuItemSpec } from "../../../ui";
import type { MenuBuildContext } from "./menuContext";

export interface FileMenuCallbacks {
    onNewProject: () => void;
    onOpenProject: () => void;
    onImportMidiFromMenu: () => void;
    /** 从 MIDI 导入**速度映射**（工程级，不建片段）。 */
    onImportMidiTempoMapFromMenu: () => void;
    onImportProject: () => void;
    onOpenRecentProject: (projectPath: string) => void;
    onRecaptureMissingMedia: () => void;
    onExit: () => void;
    /** File-menu import flow (multi-file / multi-stream choice). */
    importMedia: () => void;
}

export function buildFileMenu(ctx: MenuBuildContext, cb: FileMenuCallbacks): AppMenuItemSpec[] {
    const { t, tf, s, shortcut, runCommand, openDialog } = ctx;
    if (isPluginMode()) {
        return [
            /*
             * 【为什么不按「能否导入音频」禁用整个菜单】导出处理结果不需要任何宿主
             * 写接口 —— 授权 PCM 与编码器都在插件内（见 editor/commands.rs 的
             * export_audio_advanced）。此前整个菜单跟着 canImportHostAudio() 一起
             * 禁用，于是 ARA-only 宿主上连「导出」都点不开，而它本来是可用的。
             *
             * 【为什么禁用项不附一行原因】那一行会把菜单项撑成两行，而菜单的行高
             * 与对齐是按单行排的 —— 混进去之后整块菜单的节奏就乱了。「为什么点不了」
             * 由**位置**回答：它就在插件形态的文件菜单里，旁边就是能点的「导出音频」。
             */
            {
                key: "import-media",
                label: t("menu_import_media"),
                shortcut: shortcut("project.importMedia"),
                disabled: !canImportHostAudio(),
                onSelect: cb.importMedia,
            },
            /*
             * 【MIDI 导入在插件里必须有入口】此前插件形态的文件菜单只留了「导入媒体 /
             * 导出音频」，MIDI 导入只能从参数编辑器或文件浏览器进入 —— 而用户在
             * 时间轴上工作时根本看不到那些入口，于是「插件里没法导入 MIDI」。它与
             * 音频导入不是同一件事：音频导入要宿主写接口（禁用是对的），MIDI 导入的
             * 落点可以是插件自己的音高曲线，也可能是宿主 MIDI item（REAPER 原生），
             * 两者都与「能不能导入音频」无关，因此**不禁用**。
             */
            {
                key: "import-midi",
                label: t("menu_import_midi"),
                shortcut: shortcut("project.importMidi"),
                onSelect: cb.onImportMidiFromMenu,
            },
            /*
             * 速度映射是**工程级**数据，不是片段属性：它属于文件菜单，与"导入
             * 一个片段"是两件事。旧实现把它藏在"导入为音高参考块"的一个复选框里，
             * 于是用户以为只有音高参考块才需要速度。
             */
            {
                key: "import-midi-tempo-map",
                label: t("menu_import_midi_tempo_map"),
                onSelect: cb.onImportMidiTempoMapFromMenu,
            },
            {
                key: "export-audio",
                label: t("menu_export_audio"),
                shortcut: shortcut("project.export"),
                onSelect: () => openDialog("exportAudio"),
            },
            // 保存工程由宿主负责：插件没有「工程文件」这个概念（工程就是宿主的那个文件）。
            {
                key: "save-project",
                label: t("menu_save_project"),
                disabled: true,
                separatorBefore: true,
            },
        ];
    }
    return [
        {
            key: "new",
            label: t("menu_new_project"),
            shortcut: shortcut("project.new"),
            onSelect: cb.onNewProject,
        },
        {
            key: "open",
            label: t("menu_open_project"),
            shortcut: shortcut("project.open"),
            onSelect: cb.onOpenProject,
        },
        {
            key: "recent",
            label: t("menu_recent_projects"),
            items: s.project.recent.length
                ? s.project.recent.slice(0, 12).map((path) => ({
                      key: path,
                      label: path,
                      onSelect: () => cb.onOpenRecentProject(path),
                  }))
                : [{ key: "recent-empty", label: t("menu_recent_empty"), disabled: true }],
        },
        {
            key: "recapture",
            label: t("menu_recapture_missing_media"),
            onSelect: cb.onRecaptureMissingMedia,
        },
        {
            key: "save",
            label: t("menu_save_project"),
            shortcut: shortcut("project.save"),
            separatorBefore: true,
            onSelect: () => runCommand("project.save"),
        },
        /*
         * 「另存为」：每次都重新选路径，对话框列出**全部**可保存格式。
         * 不读也不写「上次保存格式」—— 上一次存了 JSON 不该把这一次锁死在 JSON。
         */
        {
            key: "save-as",
            label: t("menu_save_project_as"),
            shortcut: shortcut("project.saveAs"),
            onSelect: () => runCommand("project.saveAs"),
        },
        /*
         * 指定格式另存：格式在菜单项里一次选定，原生对话框只带该格式的单一
         * 过滤器（macOS 的 NSSavePanel 没有「文件类型」下拉框，把格式留在对话框里
         * 等于让用户猜扩展名）。子项不附带 tooltip。
         */
        {
            key: "save-as-format",
            label: tf("menu_save_project_as_submenu"),
            items: SAVE_PROJECT_AS_FORMATS.map((entry) => ({
                key: entry.format,
                label: tf(entry.labelKey),
                shortcut: shortcut(entry.actionId),
                onSelect: () => runCommand(entry.actionId),
            })),
        },
        {
            key: "import-media",
            label: t("menu_import_media"),
            shortcut: shortcut("project.importMedia"),
            separatorBefore: true,
            onSelect: cb.importMedia,
        },
        /*
         * MIDI 导入在插件里**可用**：音符写进插件自己的音高曲线（与参数编辑器
         * 同一份数据）。只有「建成片段」那一档做不到（片段归宿主），而那是对话框
         * 内部按能力摆好的选项 —— 见 MidiTrackSelectDialog 的 canImportMidiAsClip。
         */
        {
            key: "import-midi",
            label: t("menu_import_midi"),
            shortcut: shortcut("project.importMidi"),
            onSelect: cb.onImportMidiFromMenu,
        },
        /*
         * 速度映射是**工程级**数据，不是片段属性：它属于文件菜单，与"导入
         * 一个片段"是两件事。旧实现把它藏在"导入为音高参考块"的一个复选框里，
         * 于是用户以为只有音高参考块才需要速度。
         */
        {
            key: "import-midi-tempo-map",
            label: t("menu_import_midi_tempo_map"),
            onSelect: cb.onImportMidiTempoMapFromMenu,
        },
        // 导入外部工程（HiFiShifter / Reaper / VocalShifter）
        {
            key: "import-external",
            label: tf("menu_import_external_project"),
            items: [
                {
                    key: "import-hifishifter",
                    label: t("menu_import_hifishifter"),
                    shortcut: shortcut("project.importHifishifter"),
                    onSelect: cb.onImportProject,
                },
                {
                    key: "import-reaper",
                    label: t("menu_import_reaper"),
                    shortcut: shortcut("project.importReaper"),
                    onSelect: () => runCommand("project.importReaper"),
                },
                {
                    key: "import-vocalshifter",
                    label: t("menu_import_vocalshifter"),
                    shortcut: shortcut("project.importVocalShifter"),
                    onSelect: () => runCommand("project.importVocalShifter"),
                },
            ],
        },
        {
            key: "export-audio",
            label: t("menu_export_audio"),
            shortcut: shortcut("project.export"),
            onSelect: () => openDialog("exportAudio"),
        },
        {
            key: "auto-backup",
            label: tf("menu_auto_backup"),
            separatorBefore: true,
            onSelect: () => openDialog("autoBackup"),
        },
        {
            key: "recording",
            label: tf("menu_recording_settings"),
            onSelect: () => openDialog("recording"),
        },
        {
            key: "exit",
            label: t("menu_exit"),
            danger: true,
            separatorBefore: true,
            onSelect: cb.onExit,
        },
    ];
}
