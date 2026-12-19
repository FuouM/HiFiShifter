/**
 * Pitch-snap button with its right-click menu (semitone / scale, and "Settings…").
 * Left click toggles, right click picks the mode; the icon draws the mode only.
 * Design notes: docs/frontend/components/layout/pianoRoll/panel/PitchSnapMenu.md
 */
import { Box } from "@radix-ui/themes";
import { persistUiSettings } from "../../../../features/session/thunks/runtimeThunks";
import {
    setPitchSnapUnit,
    togglePitchSnap,
} from "../../../../features/session/slices/paramEditorPrefsSlice";
import { AppAnchoredMenu, AppIconButton } from "../../../../ui";
import { snapIconFor, TOOL_ICONS } from "./toolIcons";
import type { PianoRollToolbarModel } from "./usePianoRollPanelModel";

/** 本文件用到的模型字段（AST 扫描得出）。 */
type Props = {
    m: Pick<
        PianoRollToolbarModel,
        | "dispatch"
        | "effectivePitchSnapVisual"
        | "pitchSnapMenuAnchorRef"
        | "pitchSnapMenuOpen"
        | "pitchSnapMenuRef"
        | "s"
        | "setPitchSnapMenuOpen"
        | "setPitchSnapOpen"
        | "t"
        | "tf"
    >;
};

export function PitchSnapMenu({ m }: Props) {
    const {
        dispatch,
        effectivePitchSnapVisual,
        pitchSnapMenuAnchorRef,
        pitchSnapMenuOpen,
        pitchSnapMenuRef,
        s,
        setPitchSnapMenuOpen,
        setPitchSnapOpen,
        t,
        tf,
    } = m;

    /** 当前量化单位的本地化名字（tooltip 用它；图标与菜单勾选直接看 `pitchSnapUnit`）。 */
    const unitLabel =
        s.pitchSnapUnit === "semitone"
            ? tf("quantize_semitone")
            : s.pitchSnapUnit === "midi_note"
              ? tf("quantize_midi_note")
              : tf("quantize_scale");

    return (
        // 锚点外壳：菜单贴在这个盒子下方展开（与工具栏上的其它按钮同一种弹出面）。
        <Box ref={pitchSnapMenuAnchorRef} data-hs-context-menu>
            <AppIconButton
                active={effectivePitchSnapVisual}
                // 激活时用主题强调色（与相邻开关同款；不带 color 时 Radix 回落强调色）
                emphasis="accent"
                // 固定「功能名：模式名」—— 它同时是 aria-label，所以必须自带功能名。
                tooltip={`${t("pitch_snap")}: ${unitLabel}`}
                tabIndex={-1}
                // 右下角小三角：提示"右键还有模式可选"（与工具栏其它按钮同一个记号）。
                menuCaret
                onClick={() => {
                    dispatch(togglePitchSnap());
                    void dispatch(persistUiSettings());
                }}
                onContextMenu={(e) => {
                    e.preventDefault();
                    setPitchSnapMenuOpen(true);
                }}
                // 图标画**当前模式**：查表而不是三元式 —— 三元式只有两支，
                // 第三个模式会静默落进第一支（报告 2 的另一半）。
                icon={TOOL_ICONS[snapIconFor(s.pitchSnapUnit)]()}
            />

            <AppAnchoredMenu
                open={pitchSnapMenuOpen}
                anchorRef={pitchSnapMenuAnchorRef}
                menuRef={pitchSnapMenuRef}
                ariaLabel={t("pitch_snap")}
                onClose={() => setPitchSnapMenuOpen(false)}
                items={[
                    {
                        key: "pitch-snap-semitone",
                        // 菜单项只说**模式名**：功能名已经在按钮的 tooltip 里，
                        // 在菜单里再念一遍"音高吸附："只会让两个选项读起来更慢。
                        label: tf("quantize_semitone"),
                        icon: TOOL_ICONS.snapSemitone(),
                        checked: s.pitchSnapUnit === "semitone",
                        onSelect: () => {
                            dispatch(setPitchSnapUnit("semitone"));
                            // 选模式 = 立即生效（与自动滚屏 / 波纹编辑同一条策略）。
                            if (!s.pitchSnapEnabled) dispatch(togglePitchSnap());
                            void dispatch(persistUiSettings());
                        },
                    },
                    {
                        key: "pitch-snap-scale",
                        label: tf("quantize_scale"),
                        icon: TOOL_ICONS.snapScale(),
                        checked: s.pitchSnapUnit === "scale",
                        onSelect: () => {
                            dispatch(setPitchSnapUnit("scale"));
                            if (!s.pitchSnapEnabled) dispatch(togglePitchSnap());
                            void dispatch(persistUiSettings());
                        },
                    },
                    {
                        key: "pitch-snap-midi-note",
                        label: tf("quantize_midi_note"),
                        // 【为什么这里必须是另一枚图标】它此前直接复用了「半音吸附」的
                        // 阶梯图，于是菜单里两个不同模式的图标逐像素相同 —— 用户只能靠
                        // 文字区分它们，而文字在两种语言下都可能被截断。
                        icon: TOOL_ICONS.snapMidiNote(),
                        checked: s.pitchSnapUnit === "midi_note",
                        onSelect: () => {
                            dispatch(setPitchSnapUnit("midi_note"));
                            if (!s.pitchSnapEnabled) dispatch(togglePitchSnap());
                            void dispatch(persistUiSettings());
                        },
                    },
                    {
                        key: "pitch-snap-settings",
                        label: tf("pitch_snap_settings_action"),
                        separatorBefore: true,
                        onSelect: () => setPitchSnapOpen(true),
                    },
                ]}
            />
        </Box>
    );
}
