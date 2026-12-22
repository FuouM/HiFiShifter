# AboutDialog.tsx

Source: `frontend/src/components/layout/AboutDialog.tsx`

About dialog.

Shows the project description, version number and build Commit, and provides an entry to the GitHub repository.

Data source (`get_about_info`, baked into the binary at build time by each crate's `build.rs`):

- `commit`: null for non-git builds (source zip etc.) → show the sentence "this build contains no Commit" instead (see the note on the `showCommit` branch below: if the whole row disappeared, users could not tell "not built in" from "failed to load");
- `repoUrl`: the GitHub link normalized from `remote.origin.url`; null when the upstream is not GitHub or for non-git builds → falls back to `FALLBACK_REPO_URL`.

## Why a row is still reserved when the commit is missing

"About" is the only place users screenshot when reporting bugs. Not rendering the row would hide the fact "this build has no identity information" — and that is exactly what developers look at first: the same "something is wrong" report has completely different starting points for git builds and non-git builds.

## Why the plugin form needs a different presentation

The plugin runs inside the host process; WebView2 cancels any navigation to an external domain (`NavigationStarting` in `editor/webview.rs`), and there is no native channel to open a URL. So `openExternal` **silently does nothing** in the plugin — a button that does nothing when clicked is worse than a button that is explicitly replaced. In the plugin it becomes "copy link": the data is already there (`get_about_info` has the same per-field shape as the standalone app), and being able to get it is enough for the user.
