# surfaceCapabilities.ts

Source: `frontend/src/services/surfaceCapabilities.ts`

The **only** read entry for surface (form) capabilities.

## Why it is needed

The four facts "mobile has no right click, no wheel, no hover, no modifier keys", if not gathered into one table, will inevitably be judged separately on each interaction surface — and when a new interaction surface is added, one will certainly be missed. The symptom of a miss is "this button does nothing when tapped on a phone", with no error at all.

The shape corresponds item by item to `hostCapabilities.ts` (`CapabilityId` / `{allowed, reason}` / `capabilityDeniedText`): a capability is "can it be done", and a reason is "why not". Without a reason the UI can only degrade into a generic sentence — the plugin side already stepped on this once.

## Why ids are strings and not an enum

They cross the IPC boundary, and the backend `platform/mod.rs` has the same set of string constants. The union type provides compile-time protection here; at runtime they are just those literals.
