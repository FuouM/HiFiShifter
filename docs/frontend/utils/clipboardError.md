# clipboardError.ts

Source: `frontend/src/utils/clipboardError.ts`

Mapping from clipboard error codes → status-bar message text (i18n key).

The application follows a single-clipboard discipline: timeline Clip and parameter-line payloads share the same slot and overwrite each other, with the last copy winning; when the slot content cannot be parsed as a timeline payload (overwritten by a parameter-line copy / corrupted / unknown version), timeline paste uniformly reports `timeline_clipboard_empty`.

Backend errors may carry a fallback-chain suffix (such as "timeline_clipboard_empty; Reaper clipboard: clipboard_empty"), so matching is exact on the **first error-code token**, not on the whole string or a fuzzy prefix — to avoid mis-mapping a write-time error such as "clipboard_empty_failed" to "clipboard is empty". An unlisted error code returns an empty string, and the caller falls back to showing the raw error text (keeping the diagnostic information).
