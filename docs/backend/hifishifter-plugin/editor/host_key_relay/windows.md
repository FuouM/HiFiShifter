# windows.rs

Source: `backend/hifishifter-plugin/src/editor/host_key_relay/windows.rs`

The Windows primitive: reposts a key to the message queue of the host top-level window.

## Why it has to be done this way

Windows keyboard messages do not bubble to the parent window. When focus is on a WebView2
grandchild window, `WM_KEYDOWN` is taken by Chromium and becomes a DOM event; the host message
loop sees `msg.hwnd = WebView2 child window`, and after `DispatchMessage` nothing hands the key
back to the host. The VST3 `IPlugView::onKeyDown` does not help either: it only gets a chance when
the host calls it actively, and keys of an HWND-type view never pass through the host.

## Why `PostMessage` and not `SendInput` (as the default)

`SendInput` needs focus taken to the host window first: pressing Space once moves focus away and
the user must click back to continue editing. Fidelity is not worth trading for focus stability;
`PostMessage` is enough for the host to run the action and does not move focus. The injected path
exists only as an escalation (`Arbiter::escalate`).

## Why the fidelity is only reported as `Synthetic`

Posting a message does not update the thread's async key state and does not guarantee that the host
will handle it (some hosts only look at their own foreground focus window). So the Policy still
probes first and then uses an observation window to decide whether it worked, instead of assuming.

## `escape`

Why the foreground is no longer required to equal the host main window: the plugin usually lives in
its own top-level window (the host FX chain or plugin floating window), and that window is the
foreground. Requiring equality rejected the floating form always, which was the direct reason
relaying "never worked": the target was the main window at the top of the owner chain while the
foreground was the floating window the host opened for the plugin.

The `[relay] target=...` line answers "container or main window" from a single real session instead
of inferring it from "nothing happened".

Choosing the path: injection lends focus (the user may see a brief change), synthetic does not; but
synthetic is doomed in two cases: (1) it was tried once for this key and the host did nothing
(`prefer_injected`), (2) a modifier is held (`PostMessage` does not update thread key state, the
host reads Ctrl+S as S). Otherwise synthetic goes first: use the cheap path and escalate only on
evidence. A chord has no second path because synthetic would send a wrong key.

## `host_window`

Not `GA_ROOT`: in most hosts the parent of the plugin view is itself a top-level window (the REAPER
FX chain window, the VEGAS plugin floating window). `GA_ROOT` stops there, so "hand the keyboard to
the host" would give focus to a window that does not translate shortcuts, and pressing Space would
still do nothing while the feature looks "completely ineffective". `GA_ROOTOWNER` continues up the
owner chain to the real main window; it falls back to `GA_ROOT` and fails honestly if both give
nothing or only the editor itself (the view is not in the host window tree yet).

## `keyboard_target`

Why there is no "Parent" level: an earlier version added a third level that, when focus was inside
our subtree, walked up the parent chain to the first layer outside it (the container window the host
opened for the plugin). Its premise was "the host hangs the key map on the container it gave the
plugin", for which there is no evidence and which can be disproved constructively:

- The editor is `WS_CHILD` (see `gui/windows.rs`), so `GetParent(editor)` and `editor` belong to the
  same top-level window and `belongs_to_host_tree(parent, ...)` is always true.
- So the branch "focus is inside our subtree" always returned Parent, and `RootOwner` was
  unreachable.
- The `Focus` level requires focus outside our subtree, but WebView2 turns keys into DOM events
  only when it has focus (`WM_SETFOCUS` then `port.focus_page()`), so it is unreachable while the
  user presses keys in the plugin.

Together: Space was always posted to the container child window the host built for the plugin view,
whose `WndProc` holds no host key table, so the key went nowhere while the log still said
`relayed`.

Now there are levels with explicit evidence:

1. `Focus`: the host thread focus window (`GetGUIThreadInfo`) not inside our subtree (where the
   user's key would go; we are not the receiver then, so posting to it is most faithful).
2. `PreviousFocus`: the previous host focus window; host shortcut tables usually hang off the window
   the user was using (track view, arranger, mixer), not the main frame. The handle was already
   recorded (`wParam` of `WM_KILLFOCUS`) but no delivery path used it.
3. `RootOwner`: the top of the owner chain, the host main window; `ARAPlugInExtensionInstance` and
   VST3 views hang below it, and the host key table is in the main window procedure. Also the
   fallback when focus is in a window we do not know.

## `window_class`

A log line is worth it because "post to the container or to the main window" can only be answered by
a real session, and the class name (`REAPERwnd`, the WebView container class, `#32770`, ...) is the
most direct fact for it.

## `belongs_to_host_tree`

Not an equality test: the plugin stays in its own top-level window (the host FX chain window or
plugin floating window), which is the foreground, while its root owner is the host main window, the
real target. Equality rejects the floating form always, the most common form. The four conditions
cover the three shapes of "the host's own window" (the main window itself, a child of it, a sibling
floating window on the same owner chain as the editor) plus the plain case that the main window is
top-level. When the foreground belongs to another application all four are false, and posting would
send the key to someone else.

## `hand_focus`

`AttachThreadInput` is needed because `SetFocus` only works on the calling thread's own window
queue. The host main window and the plugin view may be on different threads (bridge forms
especially), and a direct call fails with focus unchanged. Attaching temporarily to the target
thread's input queue is the standard usage of the API; detach immediately after success since
attached threads share input state.

`SetForegroundWindow`: focus cannot land on a window that is not in the foreground; when the host is
in the background the system refuses this step, which is not an error: when the target is already
the foreground host main window it just returns false and the following `SetFocus` still holds.

## `virtual_key` / `key_lparam`

A direct table lookup is possible because `KeyboardEvent.code` is a layout-independent physical key
name and maps one to one to VK; only printable characters would need layout conversion
(`VkKeyScanW`), and they are not in the relayable table (see `strokes`).

`lParam` is assembled in `u32` and then converted to `isize`: with bit 31 set an `i32` calculation
gives a negative number and `as isize` sign-extends the high bits, so the host would receive an
`lParam` with a 0xFFFFFFFF prefix.

## `post_stroke`

Why the modifier down/up are added: `PostMessage` does not update the thread's async key state, so
`GetKeyState(VK_CONTROL)` always says "not pressed". A host that maintains its modifier state from
the message stream sees `Ctrl` correctly. The order is fixed (modifier down, key down, key up,
modifier up) so the host cannot receive half a chord (unless it drops messages, the same risk as a
single-key post).

Known limit: a host that reads `GetKeyState` directly still cannot see the modifier. Only
`SendInput` works for it, and it needs focus taken to the host window first, which this feature
explicitly does not do by default.

## `FocusLoan`

Why borrow: `SendInput` posts to the input queue of the thread owning the focused window. The user's
focus is on the WebView now, so injecting directly would send the key back to the plugin itself. The
borrow is `AttachThreadInput` plus `SetFocus`; the former makes the cross-thread `SetFocus` take
effect.

Why return: this is a lease, not a gift. If it is not returned the user's next key lands in the
host, with no visible abnormality except that the plugin suddenly "ignores" the user.

## `key_input` / `inject_stroke`

The VK is filled instead of the scan code: hosts decide shortcuts by VK, scan codes matter only in a
few games and low-level inputs, and `MapVirtualKeyW` returns 0 for some keys (media keys).

Why `SendInput` is more reliable than `PostMessage`: it goes through the system input queue, so the
host thread's key state, focus window and `TranslateAccelerator` all see it, while `PostMessage`
only puts one message in the target window's queue and bypasses all of those. Hosts such as VEGAS or
Cubase that decide shortcuts by focus in their own message loop recognize only the former.

Why the whole group is submitted at once: modifier down, key down, key up, modifier up must be one
atomic sequence; split into several calls the host could interleave and see half a chord.
