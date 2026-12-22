/**
 * Confirmation dialog shown when "replace source" picks the clip's current file.
 */

import { AppDialog } from "../../../ui/Dialog";
import type { TimelineStateResult } from "../timeline/hooks/useTimelineState";
import type { useI18n } from "../../../i18n/I18nProvider";

export interface SameSourceReplaceConfirmDialogProps {
    open: boolean;
    setSameSourceConfirmOpen: (open: boolean) => void;
    sameSourceConfirmResolverRef: TimelineStateResult["sameSourceConfirmResolverRef"];
    t: ReturnType<typeof useI18n>["t"];
}

/** Confirm replacing a clip's source with the same file; resolves the pending promise. */
export function SameSourceReplaceConfirmDialog({
    open,
    setSameSourceConfirmOpen,
    sameSourceConfirmResolverRef,
    t,
}: SameSourceReplaceConfirmDialogProps) {
    return (
        <AppDialog
            open={open}
            onOpenChange={(open) => {
                setSameSourceConfirmOpen(open);
                if (!open && sameSourceConfirmResolverRef.current) {
                    sameSourceConfirmResolverRef.current(false);
                    sameSourceConfirmResolverRef.current = null;
                }
            }}
            title={t("ctx_replace")}
            message={t("clip_replace_same_source_confirm")}
            size="sm"
            actions={[
                {
                    id: "cancel",
                    label: t("cancel"),
                    onClick: () => {
                        setSameSourceConfirmOpen(false);
                        if (sameSourceConfirmResolverRef.current) {
                            sameSourceConfirmResolverRef.current(false);
                            sameSourceConfirmResolverRef.current = null;
                        }
                    },
                },
                {
                    id: "ok",
                    label: t("ok"),
                    intent: "primary",
                    onClick: () => {
                        setSameSourceConfirmOpen(false);
                        if (sameSourceConfirmResolverRef.current) {
                            sameSourceConfirmResolverRef.current(true);
                            sameSourceConfirmResolverRef.current = null;
                        }
                    },
                },
            ]}
        />
    );
}
