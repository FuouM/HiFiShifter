/**
 * Flag that suppresses hover side effects during a file-browser drag.
 * A module-level boolean, set true only after the drag threshold is crossed.
 * Design notes: docs/frontend/features/fileBrowser/fileBrowserDragStore.md
 */

let active = false;

/**
 * 置真 / 置假。只在拖拽越过启动阈值时置真，在所有结束路径
 * （drop / cancel / 失焦）置假。
 */
export function setFileBrowserDragActive(next: boolean): void {
    active = next;
}

/** 当前是否处于"已越过阈值的文件浏览器拖拽"中。 */
export function isFileBrowserDragActive(): boolean {
    return active;
}

/** 仅测试用：把标记复位，避免用例之间互相污染。 */
export function resetFileBrowserDragStoreForTests(): void {
    active = false;
}
