# jsonExport.ts

Source: `frontend/src/services/api/jsonExport.ts`

jsonExportApi — the only frontend entry for "save a piece of JSON as a file".

## Why it must go through backend commands

Tauri's WebView (wry) intercepts page-initiated downloads by default, so the browser approach of Blob + `<a download>` **fails silently** inside the shell — clicking "Export" does nothing. Layout export already moved to the backend for this reason (native save dialog + file write), while appearance-theme export missed that step at the time and so broke on its own: clicking "Export" gave no reaction and no error. Now both share the same implementation in the backend `commands/json_export.rs`.

## Why the backend has two commands and not one generic

The command name is the stable contract of invoke and lets `invoke.wiring.test.ts` check exhaustively; the genuinely duplicated parts (choosing a path / writing bytes / locating / reporting errors) have a single implementation, and only the title and default file name vary with the business.
