# useTimelineDragDrop.ts

Source: `frontend/src/components/layout/timeline/hooks/useTimelineDragDrop.ts`

Tauri native drag-drop + custom drag from the file browser panel.

Split out of TimelinePanel.tsx. Responsible for:

- Tauri `onDragDropEvent` (enter / over / leave / drop)
- the `hifi-file-drag` custom event (file browser panel)
- management of `tauriDraggedPathRef` / `tauriLastDropPathRef` / `tauriDropHandledAtRef`

## The viewport source must be mode-agnostic

Converting the drop point needs "container rectangle + horizontal scroll amount". The old implementation read the native scroller directly, but in render-kernel mode the old container is not mounted (`scrollRef.current === null`), which silently disabled **all** drag-in paths (the drop point fell back to the playhead and the preview disappeared). So this hook accepts only `TimelineViewportAccess`, which internally distinguishes "native scroller / kernel self-drawn scrolling".
