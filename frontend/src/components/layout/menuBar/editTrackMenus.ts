/**
 * "Edit" and "Track" menu definitions.
 */
import { createHostTrackRemote } from "../../../features/session/thunks/timelineThunks";
import { redoRemote, undoRemote } from "../../../features/session/thunks/projectThunks";
import {
    canCreateHostTracks,
    isPluginMode,
    vsClipboardScope,
} from "../../../services/hostCapabilities";
import type { AppMenuItemSpec } from "../../../ui";
import { IS_WINDOWS } from "../../../utils/platform";
import type { MenuBuildContext } from "./menuContext";
import { canRemoveSelectedTrack } from "./menuModel";

export function buildEditMenu(ctx: MenuBuildContext): AppMenuItemSpec[] {
    const { t, tf, s, dispatch, shortcut, dispatchEditOp } = ctx;
    return [
        // 无可撤销/可重做状态时置灰（不发请求、不刷新界面）：深度镜像由后端
        // history_state 广播实时维护。
        // Undo / redo dispatch directly: unlike the shortcut they never restrict
        // themselves to parameters in the plugin's parameter editor.
        {
            key: "undo",
            label: t("menu_undo"),
            shortcut: shortcut("edit.undo"),
            disabled: s.historyUndoDepth <= 0,
            onSelect: () => void dispatch(undoRemote()),
        },
        {
            key: "redo",
            label: t("menu_redo"),
            shortcut: shortcut("edit.redo"),
            disabled: s.historyRedoDepth <= 0,
            onSelect: () => void dispatch(redoRemote()),
        },
        {
            key: "cut",
            label: tf("menu_cut"),
            shortcut: shortcut("clip.cut"),
            separatorBefore: true,
            onSelect: () => dispatchEditOp("cut"),
        },
        {
            key: "copy",
            label: tf("menu_copy"),
            shortcut: shortcut("pianoRoll.copy"),
            onSelect: () => dispatchEditOp("copy"),
        },
        {
            key: "paste",
            label: tf("menu_paste"),
            shortcut: shortcut("pianoRoll.paste"),
            onSelect: () => dispatchEditOp("paste"),
        },
        {
            key: "paste-tracks",
            label: t("menu_paste_new_tracks"),
            shortcut: shortcut("edit.pasteTracks"),
            onSelect: () => dispatchEditOp("pasteTracks"),
        },
        /*
         * 外部剪贴板交换：VocalShifter 只在 Windows 上写 %TEMP%/vocalshifter_tmp，
         * 其它平台点了必然 clipboard_not_found。分隔线收进条件块内部 —— 否则隐藏后
         * 会留下一条孤立的分隔线（与下方推理设备里的写法同一约定）。
         * 快捷键绑定保持不变：隐藏菜单项 ≠ 移除功能。
         */
        ...(() => {
            // 【为什么按能力位三态呈现，而不是按平台】Windows 上也有"只能粘参数线"
            // 的宿主形态（插件没有建轨/导入媒体的原生入口）。此时工程入口必然失败，
            // 但参数线粘贴完全可用 —— 藏掉整项是把可用的功能一起扔掉，原样保留则是
            // 给用户一个点了才知道不行的入口。中间态用一句说清范围的文案。
            const scope = vsClipboardScope();
            if (!IS_WINDOWS || scope === "none") return [];
            return [
                {
                    key: "paste-vocalshifter",
                    label:
                        scope === "params-only"
                            ? t("menu_paste_vocalshifter_clipboard_params")
                            : t("menu_paste_vocalshifter_clipboard"),
                    shortcut: shortcut("edit.pasteVocalShifter"),
                    separatorBefore: true,
                    onSelect: () => dispatchEditOp("pasteVocalShifter"),
                },
            ];
        })(),
        {
            key: "select-all",
            label: tf("menu_select_all"),
            shortcut: shortcut("edit.selectAll"),
            separatorBefore: true,
            onSelect: () => dispatchEditOp("selectAll"),
        },
        {
            key: "deselect",
            label: tf("menu_deselect"),
            shortcut: shortcut("edit.deselect"),
            onSelect: () => dispatchEditOp("deselect"),
        },
        // 音频块范围 → 参数编辑器选区（批量入口）。标签直接复用快捷键设置里的动作名：
        // 菜单与设置面板共用同一份文案，避免两处翻译漂移。
        {
            key: "add-clips-to-param-selection",
            label: tf("kb_edit_add_clips_to_param_selection"),
            shortcut: shortcut("edit.addClipsToParamSelection"),
            separatorBefore: true,
            onSelect: () => dispatchEditOp("addClipsToParamSelection"),
        },
        {
            key: "remove-clips-from-param-selection",
            label: tf("kb_edit_remove_clips_from_param_selection"),
            shortcut: shortcut("edit.removeClipsFromParamSelection"),
            onSelect: () => dispatchEditOp("removeClipsFromParamSelection"),
        },
    ];
}

/*
 * ── 轨道 ──
 *
 * 插件里其余轨道操作都会写宿主工程，但「新建一条宿主轨道」是明确实现过的
 * （create_host_track）。所以菜单不再整体禁用：能建轨就打开，打开后只放这一项
 * —— 点得到的都是真能做的。不能建轨时也只留一条禁用项（理由常驻可见，
 * 不需要用户猜到要悬停）。
 */
export function buildTrackMenu(ctx: MenuBuildContext): AppMenuItemSpec[] {
    const { t, tf, s, dispatch, shortcut, runCommand } = ctx;
    if (isPluginMode()) {
        return [
            {
                key: "add-host-track",
                label: t("track_add_host"),
                disabled: !canCreateHostTracks(),
                onSelect: () => void dispatch(createHostTrackRemote()),
            },
        ];
    }
    return [
        // 新建轨道继承选中轨道的层级，并紧跟在选中轨道下方插入（见 track.add 命令）。
        {
            key: "add-track",
            label: t("track_add"),
            shortcut: shortcut("track.add"),
            onSelect: () => runCommand("track.add"),
        },
        {
            key: "clone-track",
            label: tf("menu_clone_selected_track"),
            shortcut: shortcut("track.clone"),
            disabled: !s.selectedTrackId,
            onSelect: () => runCommand("track.clone"),
        },
        {
            key: "remove-track",
            label: t("track_remove_selected"),
            shortcut: shortcut("track.delete"),
            disabled: !canRemoveSelectedTrack(s),
            onSelect: () => runCommand("track.delete"),
        },
    ];
}
