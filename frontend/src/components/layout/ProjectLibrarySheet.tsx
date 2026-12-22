// Project library: the mobile entry for "open project" (an `AppDialog`; list built from directory metadata only).
// Design notes: docs/frontend/components/layout/ProjectLibrarySheet.md
import { useCallback, useEffect, useState } from "react";

import { webApi } from "../../services/webviewApi";
import { useI18n } from "../../i18n/I18nProvider";
import { frontendLog } from "../../services/frontendLog";
import { AppDialog } from "../../ui";

interface LibraryEntry {
    path: string;
    name: string;
    modifiedAtMs: number;
    sizeBytes: number;
}

export interface ProjectLibrarySheetProps {
    open: boolean;
    onClose: () => void;
    /** 打开某个库内工程（由调用方走既有的 `openProject` 通道）。 */
    onOpenProject: (path: string) => void;
    /** 「从设备导入…」：仍然走 SAF，把外部 `.hshp` 收编进库。 */
    onImportFromDevice: () => void;
}

function formatModified(ms: number): string {
    if (!Number.isFinite(ms) || ms <= 0) return "";
    const date = new Date(ms);
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function formatSize(bytes: number): string {
    if (!Number.isFinite(bytes) || bytes <= 0) return "";
    if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function ProjectLibrarySheet({
    open,
    onClose,
    onOpenProject,
    onImportFromDevice,
}: ProjectLibrarySheetProps) {
    const { t } = useI18n();
    const [entries, setEntries] = useState<LibraryEntry[]>([]);
    const [loading, setLoading] = useState(false);
    const [error, setError] = useState<string | null>(null);

    const refresh = useCallback(async () => {
        setLoading(true);
        setError(null);
        try {
            const result = await webApi.listProjects();
            if (result?.ok === false) {
                setError(result.error ?? "list_projects failed");
                setEntries([]);
                return;
            }
            setEntries(result?.projects ?? []);
        } catch (failure) {
            frontendLog("warn", "[project-library] list failed", failure);
            setError(failure instanceof Error ? failure.message : String(failure));
            setEntries([]);
        } finally {
            setLoading(false);
        }
    }, []);

    // 每次打开都重新取：用户可能刚保存过（保存不经过本组件）。
    useEffect(() => {
        if (!open) return;
        void refresh();
    }, [open, refresh]);

    return (
        <AppDialog
            open={open}
            onOpenChange={(next) => {
                if (!next) onClose();
            }}
            title={t("mobile_project_library")}
            size="lg"
            actions={[
                {
                    id: "import",
                    label: t("mobile_project_import"),
                    onClick: () => {
                        onClose();
                        onImportFromDevice();
                    },
                },
                { id: "close", label: t("close"), align: "end", onClick: onClose },
            ]}
        >
            {loading ? (
                <div className="px-1 py-4 text-center text-qt-text/60">
                    {t("mobile_project_loading")}
                </div>
            ) : null}
            {error !== null ? (
                <div className="px-1 py-4 text-center text-qt-danger">{error}</div>
            ) : null}
            {!loading && error === null && entries.length === 0 ? (
                <div className="px-1 py-4 text-center text-qt-text/60">
                    {t("mobile_project_empty")}
                </div>
            ) : null}
            {entries.map((entry) => (
                <button
                    key={entry.path}
                    type="button"
                    className="hs-menu__item w-full"
                    onClick={() => {
                        onOpenProject(entry.path);
                        onClose();
                    }}
                >
                    <span className="flex min-w-0 flex-col items-start">
                        <span className="hs-menu__label-text truncate">{entry.name}</span>
                        <span className="hs-menu__description">
                            {formatModified(entry.modifiedAtMs)}
                            {entry.sizeBytes > 0 ? ` · ${formatSize(entry.sizeBytes)}` : ""}
                        </span>
                    </span>
                </button>
            ))}
        </AppDialog>
    );
}
