/**
 * Export dialog section (separated mode): output folder, name pattern, placeholder
 * tokens, example path and the per-track target selection list.
 */
import type { ChangeEvent, Dispatch, MutableRefObject, SetStateAction } from "react";
import { Flex, TextField } from "@radix-ui/themes";
import { useI18n } from "../../../i18n/I18nProvider";
import { AppButton } from "../../../ui";
import { AppField, AppForm, AppSwitchRow } from "../../../ui/Field";
import type { ExportInputKey, TargetGroup, TargetOption } from "./exportTargets";

export function SeparatedOutputSection({
    separatedOutputDir,
    setSeparatedOutputDir,
    browseSeparatedOutputDir,
    separatedNamePattern,
    setSeparatedNamePattern,
    setActiveInputKey,
    activeInputRef,
    applyTokenToActiveInput,
    examplePath,
    targetGroups,
    allTargets,
    selectedTargetIds,
    toggleTarget,
    selectAllTargets,
    clearSelectedTargets,
    selectAllSubTargets,
    selectExcludeMutedTargets,
}: {
    separatedOutputDir: string;
    setSeparatedOutputDir: Dispatch<SetStateAction<string>>;
    browseSeparatedOutputDir: () => Promise<void>;
    separatedNamePattern: string;
    setSeparatedNamePattern: Dispatch<SetStateAction<string>>;
    setActiveInputKey: Dispatch<SetStateAction<ExportInputKey | null>>;
    activeInputRef: MutableRefObject<HTMLInputElement | null>;
    applyTokenToActiveInput: (token: string) => void;
    examplePath: string;
    targetGroups: TargetGroup[];
    allTargets: TargetOption[];
    selectedTargetIds: string[];
    toggleTarget: (targetId: string) => void;
    selectAllTargets: () => void;
    clearSelectedTargets: () => void;
    selectAllSubTargets: () => void;
    selectExcludeMutedTargets: () => void;
}) {
    const { tf } = useI18n();
    return (
        <>
            <Flex align="center" gap="2">
                <span className="hs-type-label shrink-0" style={{ minWidth: 132 }}>
                    {tf("export_dialog_output_dir")}
                </span>
                <TextField.Root
                    size="2"
                    value={separatedOutputDir}
                    onFocus={(event) => {
                        setActiveInputKey("separatedOutputDir");
                        activeInputRef.current = event.target as HTMLInputElement;
                    }}
                    onChange={(event: ChangeEvent<HTMLInputElement>) =>
                        setSeparatedOutputDir(event.target.value)
                    }
                    style={{ flex: 1 }}
                />
                <AppButton size="sm" onClick={() => void browseSeparatedOutputDir()}>
                    {tf("export_dialog_browse")}
                </AppButton>
            </Flex>

            <AppField label={tf("export_dialog_name_pattern")}>
                <TextField.Root
                    size="2"
                    value={separatedNamePattern}
                    onFocus={(event) => {
                        setActiveInputKey("separatedNamePattern");
                        activeInputRef.current = event.target as HTMLInputElement;
                    }}
                    onChange={(event: ChangeEvent<HTMLInputElement>) =>
                        setSeparatedNamePattern(event.target.value)
                    }
                />
            </AppField>

            <Flex gap="2" wrap="wrap" align="center">
                <span className="hs-type-caption">{tf("export_pattern_placeholders")}</span>
                {[
                    "<ExportIndex>",
                    "<TrackIndex>",
                    "<TrackName>",
                    "<TrackType>",
                    "<TrackId>",
                    "<ProjectName>",
                    "<ProjectFolder>",
                ].map((token) => (
                    <AppButton key={token} size="sm" onClick={() => applyTokenToActiveInput(token)}>
                        {token}
                    </AppButton>
                ))}
            </Flex>

            {examplePath ? (
                <span
                    className="hs-type-muted"
                    style={{ userSelect: "text", wordBreak: "break-all" }}
                >
                    {tf("export_dialog_example_path").replace("{path}", examplePath)}
                </span>
            ) : null}

            {/*
             * 外层不滚、内层滚：对话框 body 本身就是
             * `overflow-y-auto`，这里再叠一个 `max-h-[240px]` 的
             * 滚动盒，表单变高时就会出现两条竖直滚动条。改为参与
             * 表单的 flex 布局（AppForm 已是 flex 列），让它吃掉
             * 剩余高度。
             */}
            <div className="hs-scroll-gutter min-h-0 flex-1 overflow-y-auto rounded border border-qt-border bg-qt-base p-2">
                <span className="hs-type-label font-semibold">{tf("export_dialog_targets")}</span>
                <Flex gap="1" mt="2" wrap="wrap">
                    <AppButton size="sm" onClick={selectAllTargets}>
                        {tf("export_dialog_select_all")}
                    </AppButton>
                    <AppButton size="sm" onClick={clearSelectedTargets}>
                        {tf("export_dialog_select_none")}
                    </AppButton>
                    <AppButton
                        size="sm"
                        onClick={selectAllSubTargets}
                        disabled={!allTargets.some((target) => target.kind === "sub")}
                    >
                        {tf("export_dialog_select_all_subtracks")}
                    </AppButton>
                    <AppButton size="sm" onClick={selectExcludeMutedTargets}>
                        {tf("export_dialog_select_exclude_muted")}
                    </AppButton>
                </Flex>
                <Flex direction="column" gap="2" mt="2">
                    {targetGroups.map((group) => (
                        <div
                            key={group.id}
                            className="rounded border border-qt-border bg-qt-window px-2 py-2"
                        >
                            <span className="hs-type-label">{group.title}</span>
                            <AppForm booleanRow="leading">
                                <Flex direction="column" gap="1" mt="1">
                                    {group.options.map((target) => (
                                        <AppSwitchRow
                                            key={target.id}
                                            control="checkbox"
                                            label={target.label}
                                            checked={selectedTargetIds.includes(target.id)}
                                            onCheckedChange={() => toggleTarget(target.id)}
                                        />
                                    ))}
                                </Flex>
                            </AppForm>
                        </div>
                    ))}
                </Flex>
            </div>
        </>
    );
}
