/** File browser preferences that still live in the session slice. Every read of these session fields goes through here. */
import type { SessionRoot } from "./sessionRoot";

export const selectFileBrowserView = (state: SessionRoot) => state.session.fileBrowserView;
export const selectFileBrowserFavorites = (state: SessionRoot) =>
    state.session.fileBrowserFavorites;
export const selectFolderImportOptions = (state: SessionRoot) => state.session.folderImportOptions;
