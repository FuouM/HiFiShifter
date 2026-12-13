/*
 * Error boundary for the notebook panel.
 * Isolates a notebook crash from the rest of the app and offers a Markdown source-mode fallback.
 * Design notes: docs/frontend/components/layout/notebook/NotebookErrorBoundary.md
 */

import { Component, type ErrorInfo, type ReactNode } from "react";

import { useAppDispatch } from "../../../app/hooks";
import { setNotebookMode } from "../../../features/notebook/notebookSlice";
import { closeFormById } from "../../../features/dock/dockApi";
import { PANEL_NOTEBOOK } from "../../dock/registerBuiltinPanels";
import { store } from "../../../app/store";
import { useI18n } from "../../../i18n/I18nProvider";
import { reportFrontendError } from "../../../services/frontendErrorLog";

interface Props {
    children: ReactNode;
    /** 出错后切到源码模式（由外层注入，边界本身不碰 store）。 */
    onOpenSourceMode: () => void;
    onClose: () => void;
    labels: {
        title: string;
        hint: string;
        source: string;
        close: string;
    };
}

interface State {
    error: Error | null;
}

class NotebookErrorBoundaryInner extends Component<Props, State> {
    state: State = { error: null };

    static getDerivedStateFromError(error: Error): State {
        return { error };
    }

    componentDidCatch(error: Error, info: ErrorInfo): void {
        reportFrontendError("notebook_panel_crashed", {
            message: error.message,
            stack: error.stack,
            componentStack: info.componentStack,
        });
    }

    private handleSourceMode = () => {
        this.setState({ error: null });
        this.props.onOpenSourceMode();
    };

    render(): ReactNode {
        const { error } = this.state;
        if (!error) return this.props.children;

        return (
            <div className="flex h-full min-h-0 flex-col items-center justify-center gap-3 bg-qt-window p-4 text-center">
                <div className="text-qt-xs font-medium text-qt-text">{this.props.labels.title}</div>
                <div className="max-w-[280px] text-qt-xs text-qt-text-muted">
                    {this.props.labels.hint}
                </div>
                <div className="max-w-[280px] overflow-hidden text-ellipsis whitespace-nowrap text-qt-micro text-qt-text-muted opacity-70">
                    {error.message}
                </div>
                <div className="flex gap-2">
                    <button
                        type="button"
                        className="rounded border border-qt-border px-2 py-1 text-qt-xs hover:bg-qt-hover"
                        onClick={this.handleSourceMode}
                    >
                        {this.props.labels.source}
                    </button>
                    <button
                        type="button"
                        className="rounded border border-qt-border px-2 py-1 text-qt-xs hover:bg-qt-hover"
                        onClick={this.props.onClose}
                    >
                        {this.props.labels.close}
                    </button>
                </div>
            </div>
        );
    }
}

/** 连接 store / i18n 的外壳（类组件里用不了 hook）。 */
export function NotebookErrorBoundary({ children }: { children: ReactNode }) {
    const dispatch = useAppDispatch();
    const { t } = useI18n();
    return (
        <NotebookErrorBoundaryInner
            onOpenSourceMode={() => dispatch(setNotebookMode("source"))}
            onClose={() => closeFormById(dispatch, store.getState, PANEL_NOTEBOOK)}
            labels={{
                title: t("notebook_crash_title"),
                hint: t("notebook_crash_hint"),
                source: t("notebook_crash_open_source"),
                close: t("close"),
            }}
        >
            {children}
        </NotebookErrorBoundaryInner>
    );
}
