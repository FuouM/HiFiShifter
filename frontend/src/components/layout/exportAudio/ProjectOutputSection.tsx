/**
 * Export dialog section (project mode): output folder, file name, placeholder tokens
 * and the example output path.
 */
import type { ChangeEvent, Dispatch, MutableRefObject, SetStateAction } from "react";
import { Flex, TextField } from "@radix-ui/themes";
import { useI18n } from "../../../i18n/I18nProvider";
import { AppButton } from "../../../ui";
import { AppField } from "../../../ui/Field";
import type { ExportInputKey } from "./exportTargets";

export function ProjectOutputSection({
    projectOutputDir,
    setProjectOutputDir,
    browseProjectOutputDir,
    projectFileName,
    setProjectFileName,
    setActiveInputKey,
    activeInputRef,
    applyTokenToActiveInput,
    examplePath,
}: {
    projectOutputDir: string;
    setProjectOutputDir: Dispatch<SetStateAction<string>>;
    browseProjectOutputDir: () => Promise<void>;
    projectFileName: string;
    setProjectFileName: Dispatch<SetStateAction<string>>;
    setActiveInputKey: Dispatch<SetStateAction<ExportInputKey | null>>;
    activeInputRef: MutableRefObject<HTMLInputElement | null>;
    applyTokenToActiveInput: (token: string) => void;
    examplePath: string;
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
                    value={projectOutputDir}
                    onFocus={(event) => {
                        setActiveInputKey("projectOutputDir");
                        activeInputRef.current = event.target as HTMLInputElement;
                    }}
                    onChange={(event: ChangeEvent<HTMLInputElement>) =>
                        setProjectOutputDir(event.target.value)
                    }
                    style={{ flex: 1 }}
                />
                <AppButton size="sm" onClick={() => void browseProjectOutputDir()}>
                    {tf("export_dialog_browse")}
                </AppButton>
            </Flex>

            <AppField label={tf("export_dialog_project_file_name")}>
                <TextField.Root
                    size="2"
                    value={projectFileName}
                    onFocus={(event) => {
                        setActiveInputKey("projectFileName");
                        activeInputRef.current = event.target as HTMLInputElement;
                    }}
                    onChange={(event: ChangeEvent<HTMLInputElement>) =>
                        setProjectFileName(event.target.value)
                    }
                />
            </AppField>

            <Flex gap="2" wrap="wrap" align="center">
                <span className="hs-type-caption">{tf("export_pattern_placeholders")}</span>
                {(["<ProjectName>", "<ProjectFolder>"] as const).map((token) => (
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
        </>
    );
}
