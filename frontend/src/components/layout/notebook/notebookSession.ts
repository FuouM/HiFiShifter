import { createFieldBundleSelector } from "../../../features/session/selectors/sessionRoot";
import { selectBpm, selectProject } from "../../../features/session/selectors/document";
import type { SessionRoot } from "../../../features/session/selectors/sessionRoot";

/** The session fields the notebook panel subscribes to. */
export const selectNotebookSession = createFieldBundleSelector({
    markdown: (state: SessionRoot) => selectProject(state).notesMarkdown,
    projectPath: (state: SessionRoot) => selectProject(state).path,
    projectName: (state: SessionRoot) => selectProject(state).name,
    baseScale: (state: SessionRoot) => selectProject(state).baseScale,
    dirty: (state: SessionRoot) => selectProject(state).dirty,
    bpm: selectBpm,
});
