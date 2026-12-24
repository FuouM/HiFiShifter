// hs-interaction-exempt: 主工具栏是紧凑 chrome（size 1、内联底色、BPM 有手势累加器），能力层原语是表单尺寸；本文件的滚轮与精细调整接线已完备（BPM/节拍器音量/三个下拉均有），故刻意保留。
/**
 * Toolbar group: playhead time slot, metronome (with its menu), BPM, time signature
 * and the project / tempo-point scale selects.
 */
import { isPluginMode } from "../../../../services/hostCapabilities";
import { Flex, Select, TextField, Box } from "@radix-ui/themes";
import { CheckIcon } from "@radix-ui/react-icons";
import { PlayheadTimeReadoutSlot } from "../../transport/PlayheadTimeReadoutSlot";
import { AppAnchoredMenu } from "../../../../ui/Menu";
import { AppToolbarGroup } from "../../../../ui/Toolbar";
import { AppIconButton, AppSlider, AppSliderReadout } from "../../../../ui";
import { setProjectTimelineSettingsRemote } from "../../../../features/session/thunks/projectThunks";
import { updateMetronome } from "../../../../features/session/thunks/transportThunks";
import { TEMPO_DENOMINATORS } from "../../../../utils/tempoMap";
import { SCALE_KEYS, SCALE_LABELS } from "../../../../utils/musicalScales";
import { applySelectWheelChange } from "../../../../utils/selectWheel";
import { MetronomeIcon } from "./toolbarIcons";
import type { ToolbarStripModel } from "../useToolbarStripModel";

export function TempoGroup({ model }: { model: ToolbarStripModel }) {
    const {
        dispatch,
        s,
        t,
        tf,
        setCustomScaleOpen,
        metronomeMenuOpen,
        setMetronomeMenuOpen,
        metronomeMenuAnchorRef,
        metronomeMenuRef,
        formatBpmValue,
        clampBeats,
        bpmText,
        setBpmText,
        setBpmDirty,
        beatsText,
        setBeatsText,
        setBeatsDirty,
        displayBpm,
        displayBeats,
        displayDenominator,
        displayScale,
        tempoCustomScaleName,
        showTempoCustomScaleItem,
        displayScaleSelectValue,
        baseScaleWheelOptions,
        updateTempoPointAtPlayhead,
        applyBaseScale,
        bpmCommitRef,
        beatsCommitRef,
        wheelBeatsBaseRef,
        skipBpmBlurCommitRef,
        skipBeatsBlurCommitRef,
        wheelBpmBaseRef,
        attachBpmWheel,
        commitBpm,
        commitBeats,
        attachBeatsWheel,
    } = model;
    return (
        <AppToolbarGroup>
            {/* 传输时间：由放置策略决定是否出现在本组（见 PlayheadTimeReadoutSlot）。 */}
            <PlayheadTimeReadoutSlot slot="toolbar" />
            {/* Metronome */}
            {/*
             * 【为什么插件里整块不渲染】节拍器由宿主播放（REAPER 自己的 metronome
             * 在主输出上），插件里没有 `set_metronome` 这条命令 —— 点了只会写下一个
             * 没人读的值。此前是"禁用 + 说明原因"，但宿主给的 VST 窗口往往很窄，
             * 一个永远按不动的按钮只会把界面挤满（用户反馈）。
             */}
            {!isPluginMode() && (
                <Box
                    ref={metronomeMenuAnchorRef}
                    style={{ position: "relative" }}
                    data-hs-context-menu
                >
                    <AppIconButton
                        active={s.metronomeEnabled}
                        // 激活时用主题强调色（旧写法不带 color，Radix 回落强调色）
                        emphasis="accent"
                        tooltip={t("action_metronome")}
                        icon={<MetronomeIcon />}
                        onClick={() => {
                            void dispatch(
                                updateMetronome({ metronomeEnabled: !s.metronomeEnabled }),
                            );
                        }}
                        onContextMenu={(event) => {
                            event.preventDefault();
                            setMetronomeMenuOpen(true);
                        }}
                    />
                    <AppAnchoredMenu
                        open={metronomeMenuOpen}
                        anchorRef={metronomeMenuAnchorRef}
                        menuRef={metronomeMenuRef}
                        ariaLabel={t("action_metronome")}
                        onClose={() => setMetronomeMenuOpen(false)}
                        className="hs-menu--no-scroll"
                    >
                        <div className="hs-menu__label">{t("metronome_volume")}</div>
                        <div className="hs-menu__body flex items-center gap-2">
                            {/*
                             * 用 `AppSlider` 而不是裸 `<input type="range">`：滚轮步进
                             * （粗 5% / 精细修饰键 1%）与"滚轮不带动祖先滚动"都由原语
                             * 内建，`percent` 单位语义给出的正是这两个步长。
                             *
                             * 这里**不需要** `onPointerDown` 阻止冒泡：菜单的"点外面
                             * 关闭"由 `AppAnchoredMenu` 在文档捕获阶段处理，且先判
                             * `contains(target)` 直接放行菜单内部的指针事件。
                             *
                             * 拖动期间逐帧 dispatch：节拍器音量必须**边拖边听得见**，
                             * 而增益只经 `webApi.setMetronome` 到达引擎。调用链本身是
                             * 串行的（`metronomeInvokeChain`），因此不会并发压垮 IPC。
                             */}
                            <AppSlider
                                value={Math.round(s.metronomeGain * 100)}
                                unit="percent"
                                min={0}
                                max={100}
                                ariaLabel={t("metronome_volume")}
                                onChange={(next) => {
                                    void dispatch(updateMetronome({ metronomeGain: next / 100 }));
                                }}
                            />
                            <AppSliderReadout>
                                {Math.round(s.metronomeGain * 100)}%
                            </AppSliderReadout>
                        </div>
                        <div className="hs-menu__separator" role="separator" />
                        <div className="hs-menu__label">{t("metronome_mode")}</div>
                        {(
                            [
                                ["grid", "metronome_mode_grid"],
                                ["beat", "metronome_mode_beat"],
                                ["bar", "metronome_mode_bar"],
                            ] as const
                        ).map(([mode, key]) => (
                            <button
                                key={mode}
                                type="button"
                                role="menuitem"
                                className="hs-menu__item"
                                onClick={() => {
                                    void dispatch(updateMetronome({ metronomeMode: mode }));
                                    setMetronomeMenuOpen(false);
                                }}
                                onPointerDown={(e) => e.stopPropagation()}
                            >
                                <span className="hs-menu__label-text">{t(key)}</span>
                                <span className="hs-menu__trail">
                                    {s.metronomeMode === mode ? (
                                        <span className="hs-menu__check">
                                            <CheckIcon />
                                        </span>
                                    ) : null}
                                </span>
                            </button>
                        ))}
                        <div className="hs-menu__separator" role="separator" />
                        <div className="hs-menu__label">{t("metronome_sound")}</div>
                        {(
                            [
                                ["click", "metronome_sound_click"],
                                ["woodblock", "metronome_sound_woodblock"],
                                ["beep", "metronome_sound_beep"],
                            ] as const
                        ).map(([sound, key]) => (
                            <button
                                key={sound}
                                type="button"
                                role="menuitem"
                                className="hs-menu__item"
                                onClick={() => {
                                    void dispatch(updateMetronome({ metronomeSound: sound }));
                                    setMetronomeMenuOpen(false);
                                }}
                                onPointerDown={(e) => e.stopPropagation()}
                            >
                                <span className="hs-menu__label-text">{t(key)}</span>
                                <span className="hs-menu__trail">
                                    {s.metronomeSound === sound ? (
                                        <span className="hs-menu__check">
                                            <CheckIcon />
                                        </span>
                                    ) : null}
                                </span>
                            </button>
                        ))}
                        <div className="hs-menu__separator" role="separator" />
                        <button
                            type="button"
                            role="menuitem"
                            className="hs-menu__item"
                            onClick={() => {
                                void dispatch(
                                    updateMetronome({
                                        metronomeAccent: !s.metronomeAccent,
                                    }),
                                );
                            }}
                            onPointerDown={(e) => e.stopPropagation()}
                        >
                            <span className="hs-menu__label-text">{t("metronome_accent")}</span>
                            <span className="hs-menu__trail">
                                {s.metronomeAccent ? (
                                    <span className="hs-menu__check">
                                        <CheckIcon />
                                    </span>
                                ) : null}
                            </span>
                        </button>
                    </AppAnchoredMenu>
                </Box>
            )}
            {/* BPM 与拍号是**宿主权威读数**，插件里改不了。
                此前是两个禁用输入框 —— 宿主窗口本来就窄，一个按不动的输入框
                既占位又暗示"本来能改"；REAPER 自己的工具栏上就显示着这两个值。 */}
            {!isPluginMode() && (
                <>
                    <span className="hs-type-muted">{t("common_bpm")}:</span>
                    <TextField.Root
                        ref={attachBpmWheel}
                        aria-label={t("common_bpm")}
                        size="1"
                        value={bpmText}
                        data-tooltip={
                            s.tempoMap && s.tempoMap.points.length > 0
                                ? tf("tempo_map_actionbar_tip")
                                : undefined
                        }
                        onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                            setBpmDirty(true);
                            setBpmText(e.target.value);
                        }}
                        onBlur={() => {
                            if (skipBpmBlurCommitRef.current) {
                                skipBpmBlurCommitRef.current = false;
                                return;
                            }
                            commitBpm();
                        }}
                        onKeyDown={(e: React.KeyboardEvent<HTMLInputElement>) => {
                            if (e.key === "Enter") {
                                e.preventDefault();
                                commitBpm();
                                skipBpmBlurCommitRef.current = true;
                                (e.currentTarget as HTMLInputElement).blur();
                            } else if (e.key === "Escape") {
                                e.preventDefault();
                                bpmCommitRef.cancel();
                                wheelBpmBaseRef.current = null;
                                skipBpmBlurCommitRef.current = true;
                                setBpmDirty(false);
                                setBpmText(formatBpmValue(displayBpm));
                                (e.currentTarget as HTMLInputElement).blur();
                            }
                        }}
                        style={{
                            width: 60,
                            textAlign: "center",
                            backgroundColor: "var(--qt-base)",
                        }}
                    />
                </>
            )}
            {/* 拍号同上：宿主权威读数，插件里改不了，REAPER 自己会显示。 */}
            {!isPluginMode() && (
                <>
                    <span className="hs-type-muted">{t("time_signature")}:</span>
                    <Flex align="center" gap="1">
                        <TextField.Root
                            ref={attachBeatsWheel}
                            aria-label={t("a11y_time_signature_numerator")}
                            size="1"
                            type="number"
                            value={beatsText}
                            data-tooltip={
                                s.tempoMap && s.tempoMap.points.length > 0
                                    ? tf("tempo_map_actionbar_tip")
                                    : undefined
                            }
                            onChange={(e: React.ChangeEvent<HTMLInputElement>) => {
                                setBeatsDirty(true);
                                setBeatsText(e.target.value);
                            }}
                            onBlur={() => {
                                if (skipBeatsBlurCommitRef.current) {
                                    skipBeatsBlurCommitRef.current = false;
                                    return;
                                }
                                commitBeats();
                            }}
                            onKeyDown={(e: React.KeyboardEvent<HTMLInputElement>) => {
                                if (e.key === "Enter") {
                                    e.preventDefault();
                                    commitBeats();
                                    skipBeatsBlurCommitRef.current = true;
                                    (e.currentTarget as HTMLInputElement).blur();
                                } else if (e.key === "Escape") {
                                    e.preventDefault();
                                    beatsCommitRef.cancel();
                                    wheelBeatsBaseRef.current = null;
                                    skipBeatsBlurCommitRef.current = true;
                                    setBeatsDirty(false);
                                    setBeatsText(String(clampBeats(displayBeats)));
                                    (e.currentTarget as HTMLInputElement).blur();
                                }
                            }}
                            style={{
                                width: 42,
                                textAlign: "center",
                                backgroundColor: "var(--qt-base)",
                            }}
                        />
                        <span className="hs-type-muted">/</span>
                        <Select.Root
                            size="1"
                            value={String(displayDenominator)}
                            onValueChange={(v) => {
                                const next = Number(v) || 4;
                                if (next === displayDenominator) return;
                                if (s.tempoMap && s.tempoMap.points.length > 0) {
                                    updateTempoPointAtPlayhead({
                                        timeSignature: {
                                            numerator: displayBeats,
                                            denominator: next,
                                        },
                                    });
                                    return;
                                }
                                void dispatch(
                                    setProjectTimelineSettingsRemote({
                                        beatsPerBar: s.beats,
                                        timeSignatureDenominator: next,
                                        gridSize: s.grid,
                                    }),
                                );
                            }}
                        >
                            <Select.Trigger
                                aria-label={t("a11y_time_signature_denominator")}
                                style={{
                                    width: 48,
                                    backgroundColor: "var(--qt-base)",
                                    justifyContent: "center",
                                }}
                                onWheel={(event) => {
                                    applySelectWheelChange({
                                        event,
                                        currentValue: String(displayDenominator),
                                        options: TEMPO_DENOMINATORS.map((d) => String(d)),
                                        onChange: (v) => {
                                            const next = Number(v) || 4;
                                            if (next === displayDenominator) return;
                                            if (s.tempoMap && s.tempoMap.points.length > 0) {
                                                updateTempoPointAtPlayhead({
                                                    timeSignature: {
                                                        numerator: displayBeats,
                                                        denominator: next,
                                                    },
                                                });
                                                return;
                                            }
                                            void dispatch(
                                                setProjectTimelineSettingsRemote({
                                                    beatsPerBar: s.beats,
                                                    timeSignatureDenominator: next,
                                                    gridSize: s.grid,
                                                }),
                                            );
                                        },
                                    });
                                }}
                            />
                            <Select.Content>
                                {TEMPO_DENOMINATORS.map((d) => (
                                    <Select.Item key={d} value={String(d)}>
                                        {d}
                                    </Select.Item>
                                ))}
                            </Select.Content>
                        </Select.Root>
                    </Flex>
                </>
            )}

            <span className="hs-type-muted">{t("common_grid")}:</span>
            <Select.Root
                value={s.grid}
                size="1"
                onValueChange={(v) => {
                    void dispatch(
                        setProjectTimelineSettingsRemote({
                            beatsPerBar: s.beats,
                            timeSignatureDenominator: displayDenominator,
                            gridSize: v,
                        }),
                    );
                }}
            >
                <Select.Trigger
                    aria-label={t("common_grid")}
                    style={{ backgroundColor: "var(--qt-base)" }}
                    onWheel={(event) => {
                        applySelectWheelChange({
                            event,
                            currentValue: s.grid,
                            options: [
                                "1/1",
                                "1/2",
                                "1/4",
                                "1/8",
                                "1/16",
                                "1/32",
                                "1/64",
                                "1/2d",
                                "1/4d",
                                "1/8d",
                                "1/16d",
                                "1/32d",
                                "1/64d",
                                "1/2t",
                                "1/4t",
                                "1/8t",
                                "1/16t",
                                "1/32t",
                                "1/64t",
                            ],
                            onChange: (next) => {
                                void dispatch(
                                    setProjectTimelineSettingsRemote({
                                        beatsPerBar: s.beats,
                                        timeSignatureDenominator: displayDenominator,
                                        gridSize: next,
                                    }),
                                );
                            },
                        });
                    }}
                />
                <Select.Content style={{ maxHeight: "none", overflow: "visible" }}>
                    <Select.Group>
                        <Select.Label>{tf("grid_note_normal")}</Select.Label>
                        <Select.Item value="1/1">1/1</Select.Item>
                        <Select.Item value="1/2">1/2</Select.Item>
                        <Select.Item value="1/4">1/4</Select.Item>
                        <Select.Item value="1/8">1/8</Select.Item>
                        <Select.Item value="1/16">1/16</Select.Item>
                        <Select.Item value="1/32">1/32</Select.Item>
                        <Select.Item value="1/64">1/64</Select.Item>
                    </Select.Group>
                    <Select.Separator />
                    <Select.Group>
                        <Select.Label>{tf("grid_note_dotted")}</Select.Label>
                        <Select.Item value="1/2d">1/2.</Select.Item>
                        <Select.Item value="1/4d">1/4.</Select.Item>
                        <Select.Item value="1/8d">1/8.</Select.Item>
                        <Select.Item value="1/16d">1/16.</Select.Item>
                        <Select.Item value="1/32d">1/32.</Select.Item>
                        <Select.Item value="1/64d">1/64.</Select.Item>
                    </Select.Group>
                    <Select.Separator />
                    <Select.Group>
                        <Select.Label>{tf("grid_note_triplet")}</Select.Label>
                        <Select.Item value="1/2t">1/2t</Select.Item>
                        <Select.Item value="1/4t">1/4t</Select.Item>
                        <Select.Item value="1/8t">1/8t</Select.Item>
                        <Select.Item value="1/16t">1/16t</Select.Item>
                        <Select.Item value="1/32t">1/32t</Select.Item>
                        <Select.Item value="1/64t">1/64t</Select.Item>
                    </Select.Group>
                </Select.Content>
            </Select.Root>
            <span className="hs-type-muted">{t("base_scale")}:</span>
            {/* 【为什么插件里也能改】音阶是 HiFiShifter 自有的设置 —— REAPER
                没有工程调号概念，宿主不提供它。插件把它持久化在用户设置里
                （`set_project_base_scale`），因此这个选择器是真的能用的。
                此前按模式一刀切禁用它，等于把一整套锚定音阶的功能（音高吸附、
                级数渲染、渲染缓存键）一起关掉了。 */}
            <Select.Root
                value={displayScaleSelectValue}
                size="1"
                onValueChange={(v) => {
                    if (v === "__custom_dialog__") {
                        setCustomScaleOpen(true);
                        return;
                    }
                    if (v === "__custom__") {
                        if (s.project?.customScale) {
                            applyBaseScale(s.project.customScale.notes, s.project.customScale.name);
                        }
                        return;
                    }
                    if (v === "__tempo_custom__") {
                        if (Array.isArray(displayScale)) {
                            applyBaseScale(displayScale, tempoCustomScaleName ?? undefined);
                        }
                        return;
                    }
                    if ((SCALE_KEYS as readonly string[]).includes(v)) {
                        applyBaseScale(v as (typeof SCALE_KEYS)[number]);
                    }
                }}
            >
                <Select.Trigger
                    aria-label={t("base_scale")}
                    style={{ backgroundColor: "var(--qt-base)" }}
                    onWheel={(event) => {
                        applySelectWheelChange({
                            event,
                            currentValue: displayScaleSelectValue,
                            options: baseScaleWheelOptions,
                            onChange: (next) => {
                                if (next === "__custom_dialog__") {
                                    setCustomScaleOpen(true);
                                    return;
                                }
                                if (next === "__custom__") {
                                    if (s.project?.customScale) {
                                        applyBaseScale(
                                            s.project.customScale.notes,
                                            s.project.customScale.name,
                                        );
                                    }
                                    return;
                                }
                                if (next === "__tempo_custom__") {
                                    if (Array.isArray(displayScale)) {
                                        applyBaseScale(
                                            displayScale,
                                            tempoCustomScaleName ?? undefined,
                                        );
                                    }
                                    return;
                                }
                                if ((SCALE_KEYS as readonly string[]).includes(next)) {
                                    applyBaseScale(next as (typeof SCALE_KEYS)[number]);
                                }
                            },
                        });
                    }}
                />
                <Select.Content style={{ maxHeight: "none", overflow: "visible" }}>
                    <Select.Group>
                        {SCALE_KEYS.map((k) => (
                            <Select.Item key={k} value={k}>
                                {SCALE_LABELS[k]}
                            </Select.Item>
                        ))}
                    </Select.Group>
                    {showTempoCustomScaleItem ? (
                        <>
                            <Select.Separator />
                            <Select.Group>
                                <Select.Item value="__tempo_custom__">
                                    {tempoCustomScaleName ?? tf("custom_scale_short")}
                                </Select.Item>
                            </Select.Group>
                        </>
                    ) : null}
                    {s.project?.customScale ? (
                        <>
                            <Select.Separator />
                            <Select.Group>
                                <Select.Item value="__custom__">
                                    {`${tf("custom_scale_label")}: ${s.project.customScale.name}`}
                                </Select.Item>
                            </Select.Group>
                        </>
                    ) : null}
                    <Select.Separator />
                    <Select.Group>
                        <Select.Item value="__custom_dialog__">
                            {tf("custom_scale_action")}
                        </Select.Item>
                    </Select.Group>
                </Select.Content>
            </Select.Root>
        </AppToolbarGroup>
    );
}
