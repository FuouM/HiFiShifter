/**
 * Backend `import_ready` / `import_stalled`: the host finally claimed a pending
 * import, or took too long to do so.
 */
import { useAppDispatch } from "../../app/hooks";
import { importStalled } from "../../features/session/slices/jobsSlice";
import { completePendingImport } from "../../features/session/thunks/importThunks";
import { useHostEvent } from "./useHostEvent";

// 宿主终于认领了一条待定导入（`import_ready`），或者等太久（`import_stalled`）。
//
// 【为什么必须有这条监听】回执的成功判据是「item 存在」，而宿主建 region 在它之后
// 几百毫秒。这期间「导入后规格化」不能做（那时还拿不到 source_path），做早了就是
// 静默跳过。这条事件是两件事之间唯一的汇合点。
export function useImportReadyEvents(): void {
    const dispatch = useAppDispatch();
    useHostEvent<{ item?: string; clipId?: string }>("import_ready", (event) => {
        const item = event?.payload?.item;
        if (typeof item !== "string" || !item) return;
        void dispatch(completePendingImport({ item, clipId: event.payload?.clipId }));
    });
    useHostEvent<{ item?: string }>("import_stalled", (event) => {
        dispatch(importStalled({ item: event?.payload?.item }));
    });
}
