/**
 * Plugin session unavailable: full-page notice.
 * Branch on protocol code, never on error text.
 * Design notes: docs/frontend/features/ara/SessionUnavailable.md
 */
import { Flex } from "@radix-ui/themes";
import { useState, useSyncExternalStore } from "react";

import { useI18n } from "../../i18n/I18nProvider";
import { openLogFolder } from "../../services/api/diagnostics";
import {
    ERROR_CODE,
    getSessionGateSnapshot,
    subscribeSessionGate,
} from "../../services/sessionGate";
import { AppButton } from "../../ui";

export function SessionUnavailable() {
    const { t } = useI18n();
    const [opening, setOpening] = useState(false);
    const terminal = useSyncExternalStore(
        subscribeSessionGate,
        getSessionGateSnapshot,
        getSessionGateSnapshot,
    );
    // "宿主从未接入 ARA"与"会话已结束"需要完全不同的下一步：前者关窗重开无用
    //（宿主根本不走 ARA 路径），后者才有用。混用一句会把用户引向必然失败的动作。
    const message =
        terminal?.code === ERROR_CODE.ARA_NOT_BOUND
            ? t("plugin_ara_not_bound")
            : t("plugin_apply_session_ended");

    return (
        <Flex
            role="alert"
            direction="column"
            align="center"
            justify="center"
            gap="3"
            className="h-screen w-screen bg-qt-window px-qt-6 text-center select-none"
        >
            <span className="hs-type-display font-bold">{t("session_unavailable_title")}</span>
            <span className="hs-type-body max-w-prose" style={{ color: "var(--qt-text-muted)" }}>
                {message}
            </span>
            <AppButton
                intent="primary"
                disabled={opening}
                onClick={() => {
                    setOpening(true);
                    // 打不开日志目录不该把这个页面变成另一个错误现场：失败就静默，
                    // 用户仍然可以从「帮助 → 打开日志目录」走同一条路。
                    void openLogFolder()
                        .catch(() => undefined)
                        .finally(() => setOpening(false));
                }}
            >
                {t("session_unavailable_open_log")}
            </AppButton>
        </Flex>
    );
}
