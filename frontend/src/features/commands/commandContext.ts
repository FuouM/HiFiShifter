/**
 * Shared context type for the app command table (`appCommands.ts`).
 * A command receives everything it needs through this object, so it never
 * imports the store singleton or App-local React state directly.
 */
import type { AppDispatch, RootState } from "../../app/store";
import type { MessageKey } from "../../i18n/messages";
import type { HostKeyStroke } from "../../services/hostKeyRelay";
import type { ProcessorParamDescriptor } from "../../types/api";
import type { AppStatusTone } from "../../ui/StatusChip";
import { beginHoldRepeat } from "../keybindings/holdRepeat";
import { selectMergedKeybindings } from "../keybindings/keybindingsSlice";
import type { ActionId } from "../keybindings/types";
import type { DrawToolMode, ToolMode } from "../session/sessionTypes";
import type { EditSurfaceId } from "../uiFocus/focusSurface";

/** App-shell callbacks and refs that commands need (owned by `AppInner`). */
export interface AppCommandUi {
    showNotice: (text: string, holdMs?: number, tone?: AppStatusTone, tooltip?: string) => void;
    t: (key: MessageKey) => string;
    newProject: () => void;
    openProject: () => void;
    importMidi: () => void;
    importProject: () => Promise<void>;
    openQuickSearch: () => void;
    openCommandPalette: () => void;
    /** Tool modes as of the last committed render (mirrors the old `runtimeRef`). */
    getToolModes: () => { toolMode: ToolMode; drawToolMode: DrawToolMode };
    /**
     * 参数线上移/下移的长按重复：上一拍尚未完成（后端请求仍在途中）时
     * 跳过本拍，避免 50ms 节奏下 IPC 与历史检查点堆积。
     */
    paramShiftBusy: { current: boolean };
    processorParamCache: Map<string, ProcessorParamDescriptor[]>;
}

/** Long-lived dependencies of the command table. */
export interface AppCommandDeps {
    dispatch: AppDispatch;
    getState: () => RootState;
    ui: AppCommandUi;
}

/** Per-invocation context handed to one command. */
export interface AppCommandContext extends AppCommandDeps {
    actionId: ActionId;
    stroke: HostKeyStroke;
    activeSurface: EditSurfaceId | null;
    /**
     * 【长按重复只属于真键盘】合成派发（菜单 / 抽屉 / 快捷面板 / 独立窗口）
     * 没有 `keyup` 可等，一旦布防就永不停止。
     */
    allowHoldRepeat: boolean;
}

export type AppCommand = (ctx: AppCommandContext) => void;

/**
 * Fires once, then arms hold-repeat on the binding of `bindingId` when the
 * first beat succeeded and the dispatch came from a real keyboard.
 */
export function fireWithHoldRepeat(
    ctx: AppCommandContext,
    bindingId: ActionId,
    fire: () => boolean,
): void {
    if (fire() && ctx.allowHoldRepeat) {
        beginHoldRepeat(selectMergedKeybindings(ctx.getState())[bindingId], fire);
    }
}

/** Dispatches a window `CustomEvent` (the contract between commands and panels). */
export function emitWindowCommand(name: string, detail?: unknown): void {
    window.dispatchEvent(
        detail === undefined ? new CustomEvent(name) : new CustomEvent(name, { detail }),
    );
}
