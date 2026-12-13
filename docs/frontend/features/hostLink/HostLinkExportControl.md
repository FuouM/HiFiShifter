# HostLinkExportControl.tsx

Source: `frontend/src/features/hostLink/HostLinkExportControl.tsx`

The "Export to HiFiShifter" control in the plugin (status bar).

## Why the entry is in the status bar

After exporting, the user goes to edit in the **standalone App** — that is, leaves this plugin window. It does not belong to the editing workflow; it is a statement of "where I put the workspace". The right side of the status bar is already the plugin's own readout slot (`PluginApplyStatus` is there).

## Why it is mounted only in Capture mode

In an ARA document the timeline, geometry and PCM are owned by the host, and this repo explicitly does not adapt this hand-off for ARA. The parent gates on `plugin_get_apply_state.mode`, so this control never starts polling or issues an export command in an ARA session.

## Why state comes from a store and not useState

This readout hangs on `AppInner`; putting a 750 ms polling `setState` there would re-render the whole application tree every round (see `hostLinkPluginStore`).

## Why the directory path is shown

This is the only step in this path that the user must complete by hand: the exported workspace is on disk, and the user must hand its **path** to the standalone App. So the path is put in plain view, with a copy button.
