// Session extraReducers 共用的 pending/rejected 状态写入。
import { rejectedMessage } from "../helpersCore";
import type { JobsState } from "../../slices/jobsSlice";

export function setPending(state: JobsState, label: string) {
    state.busy = true;
    state.status = label;
    state.error = undefined;
}

export function setRejected(
    state: JobsState,
    action: { payload?: unknown; error?: { message?: string } },
) {
    state.busy = false;
    state.error = rejectedMessage(action);
    state.status = "Failed";
}
