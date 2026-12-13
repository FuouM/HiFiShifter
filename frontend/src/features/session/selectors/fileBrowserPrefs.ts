/** File browser preferences (persisted with the UI settings) in the `fileBrowser` slice. */
import type { SessionRoot } from "./sessionRoot";

export const selectFileBrowserView = (state: SessionRoot) => state.fileBrowser.fileBrowserView;
export const selectFileBrowserFavorites = (state: SessionRoot) =>
    state.fileBrowser.fileBrowserFavorites;
export const selectFolderImportOptions = (state: SessionRoot) =>
    state.fileBrowser.folderImportOptions;
