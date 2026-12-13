# HostLinkPanel.tsx

Source: `frontend/src/features/hostLink/HostLinkPanel.tsx`

Host link panel (standalone App).

## Why a panel and not a permanent banner

Opening a host session is a long-lived thing: once open, the user repeatedly submits / re-imports / disconnects. But in the standalone App it is a low-frequency entry — most users never connect a host. So it is a **default-closed floating panel**: the entry is in the "View" menu, open it when needed, and it takes no space when unused (the same trade-off as "Appearance settings").

## Why state comes from a module-level store

The session's lifetime should not equal the panel's mount cycle: when the user closes and reopens the panel, the workspace is actually still open. So state lives in `hostLinkStore`, and the panel is just one view of it.

## Why the status readout uses `AppStatusChip`

It is the same kind of information as the revision number, and the app-wide status chip already has a set of semantic colors (see `ui/StatusChip.tsx`); a hand-drawn one would be inconsistent with the other status chips in dark themes.
