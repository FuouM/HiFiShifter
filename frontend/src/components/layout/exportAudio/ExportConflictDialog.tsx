/**
 * Export conflict prompt: target exists / target is a project source file; asks
 * overwrite / skip / cancel with an "apply to all" switch.
 */
import type { Dispatch, MutableRefObject, SetStateAction } from "react";
import { useI18n } from "../../../i18n/I18nProvider";
import { AppDialog } from "../../../ui/Dialog";
import { AppForm, AppSwitchRow } from "../../../ui/Field";

/** State of the conflict prompt. */
export interface ExportConflictDialogState {
    open: boolean;
    path: string;
    applyAll: boolean;
    kind: "exists" | "source-path";
}

/** The user's answer for one conflicting path. */
export interface ExportConflictResolution {
    choice: "overwrite" | "skip" | "cancel";
    applyAll: boolean;
}

export function ExportConflictDialog({
    conflictDialog,
    setConflictDialog,
    conflictResolverRef,
}: {
    conflictDialog: ExportConflictDialogState;
    setConflictDialog: Dispatch<SetStateAction<ExportConflictDialogState>>;
    conflictResolverRef: MutableRefObject<((value: ExportConflictResolution) => void) | null>;
}) {
    const { tf } = useI18n();
    return (
        <AppDialog
            open={conflictDialog.open}
            onOpenChange={(open) => {
                if (!open) {
                    const resolver = conflictResolverRef.current;
                    conflictResolverRef.current = null;
                    setConflictDialog((prev) => ({ ...prev, open: false }));
                    resolver?.({ choice: "cancel", applyAll: false });
                }
            }}
            title={
                conflictDialog.kind === "source-path"
                    ? tf("export_conflict_source_title")
                    : tf("export_conflict_exists_title")
            }
            message={
                <span
                    style={{
                        userSelect: "text",
                        wordBreak: "break-all",
                        whiteSpace: "pre-wrap",
                    }}
                >
                    {conflictDialog.kind === "source-path"
                        ? tf("export_conflict_source_desc")
                        : tf("export_conflict_exists_desc")}
                    {"\n"}
                    {conflictDialog.path}
                </span>
            }
            /*
             * 只有 source-path 那一类是**不可逆的数据丢失**（导出目标与工程
             * 媒体同路径，覆写不可逆），给它 danger；"目标已存在"用 skip 就能
             * 绕开，属于可恢复情形，保持默认样式 —— 到处报警等于没有报警。
             */
            tone={conflictDialog.kind === "source-path" ? "danger" : "default"}
            size="lg"
            /*
             * Enter 的默认动作必须显式指定。
             *
             * 壳的默认规则是"最后一个非危险动作"，即 overwrite。但 source-path
             * 一类的文案是**数据丢失警告**（导出目标与工程媒体同路径，覆写不可
             * 逆）—— 那种情形下让 Enter 直接覆写是危险的默认值。这一类把默认
             * 动作钉在 skip 上。
             */
            defaultActionId={conflictDialog.kind === "source-path" ? "skip" : "overwrite"}
            actions={[
                {
                    id: "skip",
                    label: tf("export_conflict_skip"),
                    intent: conflictDialog.kind === "source-path" ? "primary" : undefined,
                    autoClose: false,
                    onClick: () => {
                        const resolver = conflictResolverRef.current;
                        conflictResolverRef.current = null;
                        setConflictDialog((prev) => ({ ...prev, open: false }));
                        resolver?.({ choice: "skip", applyAll: conflictDialog.applyAll });
                    },
                },
                {
                    id: "cancel",
                    label: tf("export_conflict_cancel"),
                    intent: "danger",
                    autoClose: false,
                    onClick: () => {
                        const resolver = conflictResolverRef.current;
                        conflictResolverRef.current = null;
                        setConflictDialog((prev) => ({ ...prev, open: false }));
                        resolver?.({ choice: "cancel", applyAll: false });
                    },
                },
                {
                    id: "overwrite",
                    label: tf("export_conflict_overwrite"),
                    intent: conflictDialog.kind === "source-path" ? undefined : "primary",
                    autoClose: false,
                    onClick: () => {
                        const resolver = conflictResolverRef.current;
                        conflictResolverRef.current = null;
                        setConflictDialog((prev) => ({ ...prev, open: false }));
                        resolver?.({
                            choice: "overwrite",
                            applyAll: conflictDialog.applyAll,
                        });
                    },
                },
            ]}
        >
            <AppForm booleanRow="leading">
                <AppSwitchRow
                    control="checkbox"
                    label={tf("export_conflict_apply_all")}
                    checked={conflictDialog.applyAll}
                    onCheckedChange={(applyAll) =>
                        setConflictDialog((prev) => ({
                            ...prev,
                            applyAll,
                        }))
                    }
                />
            </AppForm>
        </AppDialog>
    );
}
