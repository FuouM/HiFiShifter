# RenderCacheDialog.tsx

Source: `frontend/src/components/layout/RenderCacheDialog.tsx`

Render cache management dialog.

Features:

- Shows cache usage / entry count / per-category usage / this session's hit rate and the **reasons for not persisting to disk**
- Edits render cache settings (switch, capacity limit, age-based cleanup, minimum segment duration, minimum segment size, per-entry limit, reserved disk space, write mode, cache location, integrity verification, hit statistics)
- Scoped cleanup (all / current project only / expired / other sample rates) with immediate feedback of freed space
- Opens the cache directory in the system file manager

Design points:

- Cleanup only deletes disk files and does not touch the in-memory cache — content being played is unaffected;
- "Clear all" needs a second confirmation (an inline confirmation row), to avoid accidental clicks causing rebuild cost;
- Settings are edited as a draft and persisted only when "Save" is clicked (same as the auto-backup / recording settings dialogs).
