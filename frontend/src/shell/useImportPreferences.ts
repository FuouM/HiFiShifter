/**
 * Persisted import preferences owned by the app shell: the MIDI-clip import
 * dialog state (lifted from TimelinePanel) with its saved options, plus the
 * media toggles "auto-reload modified media" and "loop new clips". Loads them
 * from the one startup `get_ui_settings` call.
 */
import { useCallback, useEffect, useState } from "react";
import { useAppDispatch } from "../app/hooks";
import { store } from "../app/store";
import type { TimelinePanelProps } from "../components/layout/timeline/TimelinePanelProps";
import type { ImportMidiRequestDetail } from "../features/session/projectOpenEvents";
import { loadUiSettings } from "../features/session/thunks/runtimeThunks";
import { settingsApi, type UiSettings } from "../services/api/settings";
import { selectPlayheadSec } from "../features/session/selectors/transport";
import { selectSelectedTrackId } from "../features/session/selectors/selection";

/** State + setter that also writes `key` to the UI settings file. */
function usePersistedUiSetting<T>(key: keyof UiSettings, initial: T) {
    const [value, setValue] = useState<T>(initial);
    const change = useCallback(
        (v: T) => {
            setValue(v);
            void settingsApi.saveUiSettings({ [key]: v } as Partial<UiSettings>).catch(() => {});
        },
        [key],
    );
    return [value, setValue, change] as const;
}

export interface ImportPreferences {
    /** Props for `<TimelinePanel>` (the MIDI-clip import dialog lives there). */
    timelinePanelProps: TimelinePanelProps;
    /** File menu / shortcut: open the MIDI dialog at the playhead on the selected track. */
    openMidiImportFromMenu: () => void;
    /** Window request (drop / file browser): open the MIDI dialog for one file. */
    openMidiImportForFile: (detail: ImportMidiRequestDetail) => void;
    autoReloadModifiedMedia: boolean;
    onAutoReloadModifiedMediaChange: (v: boolean) => void;
    loopNewClips: boolean;
    onLoopNewClipsChange: (v: boolean) => void;
}

export function useImportPreferences(): ImportPreferences {
    const dispatch = useAppDispatch();

    // MIDI clip import dialog state (lifted from TimelinePanel)
    const [midiClipDialogOpen, setMidiClipDialogOpen] = useState(false);
    const [midiClipPath, setMidiClipPath] = useState<string | null>(null);
    const [midiClipStartSec, setMidiClipStartSec] = useState(0);
    const [midiClipTrackId, setMidiClipTrackId] = useState<string | null>(null);
    const [midiClipClipboardGuid, setMidiClipClipboardGuid] = useState<string | null>(null);
    const [midiDialogSource, setMidiDialogSource] = useState<"menu" | "dragDrop">("menu");
    const [fillGaps, setFillGaps, onFillGapsChange] = usePersistedUiSetting("midiFillGaps", false);
    const [multiTrackMerge, setMultiTrackMerge, onMultiTrackMergeChange] = usePersistedUiSetting(
        "midiMultiTrackMerge",
        true,
    );
    const [importBpmAsProject, setImportBpmAsProject, onImportBpmAsProjectChange] =
        usePersistedUiSetting("midiImportBpmAsProject", false);
    const [noteBpmMode, setNoteBpmMode, onNoteBpmModeChange] = usePersistedUiSetting<string>(
        "midiNoteBpmMode",
        "midi",
    );
    const [specifiedBpm, setSpecifiedBpm, onSpecifiedBpmChange] = usePersistedUiSetting<number>(
        "midiSpecifiedBpm",
        120,
    );
    const [importPosition, setImportPosition, onImportPositionChange] =
        usePersistedUiSetting<string>("midiImportPosition", "selection");
    const [closeLeadingGap, setCloseLeadingGap, onCloseLeadingGapChange] = usePersistedUiSetting(
        "midiCloseLeadingGap",
        true,
    );
    const [importTempoMapEnabled, setImportTempoMapEnabled, onImportTempoMapEnabledChange] =
        usePersistedUiSetting("midiImportAsTempoMap", false);
    const [importTempoMapTempo, setImportTempoMapTempo, onImportTempoMapTempoChange] =
        usePersistedUiSetting("midiImportTempoMapTempo", true);
    const [
        importTempoMapTimeSignature,
        setImportTempoMapTimeSignature,
        onImportTempoMapTimeSignatureChange,
    ] = usePersistedUiSetting("midiImportTempoMapTimeSignature", true);
    const [
        importTempoMapKeySignature,
        setImportTempoMapKeySignature,
        onImportTempoMapKeySignatureChange,
    ] = usePersistedUiSetting("midiImportTempoMapKeySignature", false);
    const [importTargetMenu, setImportTargetMenu, onImportTargetMenuChange] =
        usePersistedUiSetting<string>("midiImportTargetMenu", "pitchRef");
    const [importTargetDragDrop, setImportTargetDragDrop, onImportTargetDragDropChange] =
        usePersistedUiSetting<string>("midiImportTargetDragDrop", "pitchRef");
    const [autoReloadModifiedMedia, setAutoReloadModifiedMedia, onAutoReloadModifiedMediaChange] =
        usePersistedUiSetting("autoReloadModifiedMedia", true);
    // 为新的音频块启用循环（Loop / 循环源，默认开启）
    const [loopNewClips, setLoopNewClips, onLoopNewClipsChange] = usePersistedUiSetting(
        "loopNewClips",
        true,
    );

    // 加载 UI 持久化设置，并把 MIDI 相关字段回填进本地对话框状态。
    //
    // 【为什么唯一一次 get_ui_settings 由这里发起】后端的 get_ui_settings 不是
    // 纯读；启动路径此前有两轮往返（boot effect 里的 thunk + 本处的直读）。
    // 现在这次加载由本 effect 持有：unwrap 得到的载荷喂给下面的 setState，
    // 同时经 loadUiSettings.fulfilled 进入 sessionSlice（autoCrossfade / 吸附
    // 等全局项的权威来源仍是那个 reducer）。
    useEffect(() => {
        let cancelled = false;
        dispatch(loadUiSettings())
            .unwrap()
            .then((s) => {
                if (cancelled) return;
                if (s?.midiFillGaps != null) setFillGaps(s.midiFillGaps);
                if (s?.midiMultiTrackMerge != null) setMultiTrackMerge(s.midiMultiTrackMerge);
                if (s?.midiImportBpmAsProject != null) {
                    setImportBpmAsProject(s.midiImportBpmAsProject);
                }
                if (s?.midiNoteBpmMode != null) setNoteBpmMode(s.midiNoteBpmMode);
                if (s?.midiSpecifiedBpm != null) setSpecifiedBpm(s.midiSpecifiedBpm);
                if (s?.midiImportPosition != null) setImportPosition(s.midiImportPosition);
                if (s?.midiCloseLeadingGap != null) setCloseLeadingGap(s.midiCloseLeadingGap);
                if (s?.midiImportAsTempoMap != null) {
                    setImportTempoMapEnabled(Boolean(s.midiImportAsTempoMap));
                }
                if (s?.midiImportTempoMapTempo != null) {
                    setImportTempoMapTempo(Boolean(s.midiImportTempoMapTempo));
                }
                if (s?.midiImportTempoMapTimeSignature != null) {
                    setImportTempoMapTimeSignature(Boolean(s.midiImportTempoMapTimeSignature));
                }
                if (s?.midiImportTempoMapKeySignature != null) {
                    setImportTempoMapKeySignature(Boolean(s.midiImportTempoMapKeySignature));
                }
                if (s?.midiImportTargetMenu != null) setImportTargetMenu(s.midiImportTargetMenu);
                if (s?.midiImportTargetDragDrop != null) {
                    setImportTargetDragDrop(s.midiImportTargetDragDrop);
                }
                if (typeof s?.autoReloadModifiedMedia === "boolean") {
                    setAutoReloadModifiedMedia(s.autoReloadModifiedMedia);
                }
                if (typeof s?.loopNewClips === "boolean") {
                    setLoopNewClips(s.loopNewClips);
                }
            })
            .catch(() => {
                // 读不到设置时保持出厂默认；sessionSlice 的 reducer 同样不会执行。
            });
        return () => {
            cancelled = true;
        };
        // The raw setters are stable `useState` setters.
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [dispatch]);

    /**
     * MIDI 导入对话框的**唯一**开启闸门。
     *
     * 【为什么在开启处收口】MIDI 导入有三个入口（文件菜单、拖入 MIDI、文件浏览器
     * 右键），它们各自先把路径/落点写进一组 state，再打开对话框。收口在这里，三个
     * 入口就不会各自漂移。
     *
     * 【为什么现在插件里也放行】"导入到音高曲线"在插件里可用（写的是插件自己的
     * 曲线）；只有"建成片段"不可用，而那是**对话框内部**的选项问题 —— 由
     * `MidiTrackSelectDialog` 按 `canImportMidiAsClip()` 把目标锁到音高曲线。在开启
     * 点整条挡掉，会让一个本来能用的功能消失。
     */
    // setState 本身就是稳定引用：包一层 useCallback 只是无谓的间接层，直接传 setMidiClipDialogOpen。
    const openMidiClipDialog = setMidiClipDialogOpen;

    // playheadSec / selectedTrackId 均只在打开对话框的瞬间需要快照，经
    // store.getState() 读取即可 —— 订阅它们会让外壳随播放头移动 / seek 高频重渲。
    const openMidiImportFromMenu = useCallback(() => {
        const state = store.getState();
        setMidiDialogSource("menu");
        setMidiClipPath(null);
        setMidiClipClipboardGuid(null);
        setMidiClipStartSec(selectPlayheadSec(state) ?? 0);
        setMidiClipTrackId(selectSelectedTrackId(state) ?? null);
        openMidiClipDialog(true);
    }, [openMidiClipDialog]);

    const openMidiImportForFile = useCallback(
        (detail: ImportMidiRequestDetail) => {
            setMidiClipPath(detail.path);
            setMidiClipStartSec(detail.startSec ?? 0);
            setMidiClipTrackId(detail.trackId ?? null);
            setMidiClipClipboardGuid(null);
            openMidiClipDialog(true);
        },
        [openMidiClipDialog],
    );

    return {
        timelinePanelProps: {
            midiClipDialogOpen,
            midiClipPath,
            midiClipStartSec,
            midiClipTrackId,
            midiClipClipboardGuid,
            fillGaps,
            multiTrackMerge,
            importBpmAsProject,
            noteBpmMode,
            specifiedBpm,
            importPosition,
            closeLeadingGap,
            onMidiClipDialogOpenChange: openMidiClipDialog,
            onMidiClipPathChange: setMidiClipPath,
            onMidiClipStartSecChange: setMidiClipStartSec,
            onMidiClipTrackIdChange: setMidiClipTrackId,
            onFillGapsChange,
            onMultiTrackMergeChange,
            onImportBpmAsProjectChange,
            onNoteBpmModeChange,
            onSpecifiedBpmChange,
            onImportPositionChange,
            onCloseLeadingGapChange,
            importTempoMapEnabled,
            onImportTempoMapEnabledChange,
            importTempoMapTempo,
            onImportTempoMapTempoChange,
            importTempoMapTimeSignature,
            onImportTempoMapTimeSignatureChange,
            importTempoMapKeySignature,
            onImportTempoMapKeySignatureChange,
            midiDialogSource,
            onMidiDialogSourceChange: setMidiDialogSource,
            importTargetMenu,
            onImportTargetMenuChange,
            importTargetDragDrop,
            onImportTargetDragDropChange,
        },
        openMidiImportFromMenu,
        openMidiImportForFile,
        autoReloadModifiedMedia,
        onAutoReloadModifiedMediaChange,
        loopNewClips,
        onLoopNewClipsChange,
    };
}
