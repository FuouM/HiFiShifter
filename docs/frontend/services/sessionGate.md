# sessionGate.ts

Source: `frontend/src/services/sessionGate.ts`

Session gate — the **terminal-state** decision and global stop of the backend edit session.

## Why it is needed, instead of letting each polling point decide on its own

A terminal state ("edit document closed", "host never bound ARA"…) is a **session-level** fact, not a property of each command. The backend already returned `errorKind: "terminal"` with the receipt, but only one polling point, `pluginApplyStore`, adopted it — the App's resident playback polling ignored it completely, so on Cubase the same terminal error was asked 750 times (`get_playback_state` once every 400 ms, for over 5 minutes), each time crossing an IPC and serializing the whole error object (including a stack of up to 4000 characters).

As long as **any one** polling point does not look at `kind`, the defect comes back in another form. So the decision is made once here and takes effect globally: once the gate falls, all later plugin calls **fail locally** and no longer cross IPC.

## Why it is irreversible

A terminal state does not recover on its own — the recovery path is "the user closes the window and reopens", which rebuilds the bootstrap and a brand-new `PluginHostBridge` (see `getPluginHost` in `pluginHost.ts`). Making the gate reversible would only create a UI that "looks usable but fails every time".
