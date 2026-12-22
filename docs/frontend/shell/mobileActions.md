# mobileActions.ts

Source: `frontend/src/shell/mobileActions.ts`

Item source of the mobile drawer.

## Why not copy `MenuBar`'s menu definition

`MenuBar` has a hand-written menu tree of 700+ lines, each item carrying its own onClick, disabled condition and icon. Copying another one for mobile means **every new feature must be registered in two places**, and the place that gets missed only shows up as "can't find this feature on the phone" — with no error at all.

Here it is generated from `ACTION_META` instead: the **only** action registry in the repo (135 entries), read by shortcuts, the settings page and the shortcut hints in the menu bar. Mobile reads the same one, so "adding an action" only needs one new `ACTION_META` record.

## Why sections by `group`

`ACTION_META.group` is already "grouped by usage scenario" (playback / mode / edit / clip / project…), consistent with the grouping of the settings page. The mobile drawer reuses this grouping directly, so users see the same mental model in both places.

## Why there is an exclusion list

Some actions are **structurally impossible** on mobile, not "not wired up yet": pasting from the VocalShifter clipboard (mobile has no system clipboard channel yet), handing the keyboard to the host (there is no host). Showing them would only give the user a failure or a silent no-op when tapped — a shape this repo explicitly forbids.

## Why "import from any path" is no longer in the exclusion list

It was excluded because "mobile has no browsable directory tree". Now import goes through the system picker (SAF), the chosen file is absorbed into the workspace, and the path is fully valid downstream — continuing to exclude it would hide a feature that already works.
