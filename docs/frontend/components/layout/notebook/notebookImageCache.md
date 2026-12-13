# notebookImageCache.ts

Source: `frontend/src/components/layout/notebook/notebookImageCache.ts`

Resolution and caching of image `src`.

The `src` in the body has four forms, and each must become a URL the WebView can load before rendering:

| `src` in the body        | How it is resolved                                                                                                                                                                                                                                   |
| ------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `hifi-asset://<id>`      | backend `readAsset` fetches the bytes → blob URL (CSP allows `blob:`)                                                                                                                                                                                |
| `data:image/...`         | used directly (CSP allows `data:`)                                                                                                                                                                                                                   |
| `https://...`            | controlled by the `allowRemoteImages` switch; **the current app's CSP lets no remote image source through** (`img-src` has only `self`/`data:`/`blob:`/`asset:`), so even with the switch on, the engine blocks it — see `src-tauri/tauri.conf.json` |
| relative / absolute path | relative to the project directory, resolved to an absolute path → backend reads the file → blob URL                                                                                                                                                  |

The fourth form lets a hand-written `![](./素材/截图.png)` display too — the notebook is first of all Markdown, and cannot recognise only the one kind of reference that it generates itself.

## Notification model (this once crashed the whole window; read to the end before changing)

The cache notifies subscribers only when **invalidated** (cleared as a whole / a single entry invalidated), and **does not notify when a new entry is successfully written**. Reasons:

- Callers that need a new entry already get the URL from the promise of `resolveImage`, and need no extra notification;
- A `src` that "failed to resolve" does not enter the cache; if subscribers were notified when resolution ends, a subscriber would immediately resolve again → fail again → notify again … forming **unbounded recursion**. For branches that fail synchronously (remote image disabled, a relative path in a project not yet saved to disk) this is synchronous recursion, throwing a `RangeError` straight out of `useEffect` and taking down the whole React tree; for branches that go through IPC (attachment missing) it becomes an unbounded storm of IPC + setState.

In one sentence: **a notification is a "cache invalidated" signal, not a "resolution finished" signal**.
