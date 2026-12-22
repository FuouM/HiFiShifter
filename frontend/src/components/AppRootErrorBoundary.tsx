/**
 * Root error boundary: catches exceptions thrown outside the panel subtrees.
 * Design notes: docs/frontend/components/AppRootErrorBoundary.md
 */
import { Component, type ErrorInfo, type ReactNode } from "react";

import { reportFrontendError } from "../services/frontendErrorLog";
import { translateOutsideReact } from "../i18n/I18nProvider";

interface AppRootErrorBoundaryProps {
    children: ReactNode;
}

interface AppRootErrorBoundaryState {
    error: Error | null;
}

export class AppRootErrorBoundary extends Component<
    AppRootErrorBoundaryProps,
    AppRootErrorBoundaryState
> {
    state: AppRootErrorBoundaryState = { error: null };

    static getDerivedStateFromError(error: Error): AppRootErrorBoundaryState {
        return { error };
    }

    componentDidCatch(error: Error, info: ErrorInfo): void {
        // 与 `installGlobalErrorReporting` 走同一条上报链路，因此崩溃会进后端日志，
        // 而不是只留在开发者控制台里。
        reportFrontendError(
            `[root] uncaught render error: ${error.message}`,
            `${error.stack ?? ""}\n\ncomponentStack:${info.componentStack ?? ""}`,
        );
    }

    render(): ReactNode {
        const { error } = this.state;
        if (!error) return this.props.children;

        return (
            <div
                role="alert"
                className="flex h-screen w-screen flex-col items-center justify-center gap-4 bg-qt-window p-8 text-center text-qt-text"
            >
                <div className="text-qt-md font-semibold">{error.message || String(error)}</div>
                {error.stack ? (
                    <pre
                        data-hs-selectable="true"
                        className="hs-scroll-gutter-flush max-h-64 w-full max-w-2xl overflow-auto rounded border border-qt-border bg-qt-base p-3 text-left text-qt-xs leading-4 text-qt-text-muted"
                    >
                        {error.stack}
                    </pre>
                ) : null}
                <div className="flex items-center gap-2">
                    <button
                        type="button"
                        className="rounded border border-qt-border px-3 py-1 text-qt-xs hover:bg-qt-hover"
                        onClick={() => {
                            void navigator.clipboard?.writeText(
                                `${error.message}\n\n${error.stack ?? ""}`,
                            );
                        }}
                    >
                        {translateOutsideReact("error_boundary_copy_details")}
                    </button>
                    <button
                        type="button"
                        className="rounded border border-qt-border px-3 py-1 text-qt-xs hover:bg-qt-hover"
                        // 重新加载是这里唯一能真正恢复的手段：出错的组件树无法原地修复，
                        // 而项目数据在后端 / Redux 之外，重载不会丢。
                        onClick={() => window.location.reload()}
                    >
                        {translateOutsideReact("error_boundary_reload")}
                    </button>
                </div>
            </div>
        );
    }
}
