# mod.rs

Source: `backend/src-tauri/src/platform/mod.rs`

The platform convergence layer: answers "what device is this" and "which capabilities hold
because of it", in **one place**, so business code contains no `cfg(target_os = ...)`.

## Why the module exists

The real risk of the mobile port is not being unable to write mobile branches, but the same
decision being copied a dozen times and drifting by one notch each, at which point "zero
desktop regression" can no longer be verified by one reading.

## Three disciplines (design document 5.3)

1. **`cfg` may appear only inside this directory.** Business code asks for the form with
   `form` / `is_mobile` and for capabilities with `profile`.
   `scripts/checks/check-platform-boundary.py` blocks violations.
2. **This directory implements no business logic.** It does three things only: answers the
   form, answers capabilities, and wraps platform differences in facades with the same
   signatures as desktop (`dialog` / `share` / `trash` / `resources`).
3. **The desktop path is byte-for-byte unchanged.** The desktop branch of every facade is
   "forward to the call that existed before", with no extra branch, log or allocation.

## Why capabilities are data and not predicates

"Mobile has no right click": writing `if (isMobile)` at every interaction surface means a
new surface will certainly miss one. As a table, a new surface just **reads the table**,
and the table exists once, so a missed read can be found by static gates and tests. The
frontend counterpart is `services/surfaceCapabilities.ts`; the ids on both sides must be
identical, pinned by the `surfaceProfileContract` test.

## `Form`

Why not reuse `hostMode()`: `HostMode` answers "who is the host" (standalone app / ARA
plugin), while this answers "how small is the window and what is the input". They are
orthogonal: the plugin runs on desktop (keyboard and mouse, multiple windows), mobile is a
standalone app (no keyboard/mouse, single window). Merging them into one enum would require
changing the enum for every new combination.

## `OsId`

Why not `std::env::consts::OS`: it is a run-time string (typos do not error, comparison is
case sensitive), and `"android"` / `"ios"` hold only for the **target**; with cross
compilation host and target are two different answers. The compile-time constant is the
only correct source.

## `CapabilityDecision`

Why `reason` and not only a bool: every disabled control in the UI owes the user a
sentence. A boolean answers "can it" but not "why", and the UI would degrade to a generic
message, the same trap plugin-side `hostCapabilities` already fell into, so the reason is
carried from the start.

## `InputSurface`

- `two_finger_gesture`: whether the canvas implements **two-finger pinch zoom + pan**
  (a software fact). It is separate from `multi_touch`, which says whether the screen can
  report two fingers at once (a hardware fact; desktop touch screens have it too). This bit
  is a **product decision**: true on mobile, false on desktop. The frontend touch input
  layer only reads this bit, so desktop registers no gesture listener and its interaction
  path stays byte-for-byte unchanged.
- `long_press_menu`: whether a long press equals right click (object menu). True on mobile.
  It needs its own bit because the long-press to `contextmenu` implementation already exists
  (`utils/useLongPress.ts`), but "does a long press count as right click" is a form
  convention rather than an implementation detail: on desktop a long left press is a drag
  and must never open a menu.

## `ViewportSurface::insets`

Real safe-area insets (CSS px). Why the backend must supply them instead of CSS
`env(safe-area-inset-*)`: Android WebView `env()` reflects only the **display cutout**, not
the status bar and navigation bar heights. After `enableEdgeToEdge()` the WebView extends
under the system bars while CSS still sees zero insets, so the hamburger menu, drawer
close buttons and dialog titles all sit under the status bar, neither visible nor
tappable. The real values can only come from `WindowInsets` (see `native`). Desktop and iOS
are always zero: desktop has no system bars and iOS `env()` is accurate.

## `SurfaceProfile`

Why everything at once instead of command by command: the frontend needs it at mount time
(to decide shell, tokens, docking profile), and per-item queries would become N IPC calls
where someone would certainly read "no value yet" before the N-th. Handing it over whole
means the frontend waits once.

## Capability ids and reasons

The ids match the frontend `SurfaceCapabilityId` of `services/surfaceCapabilities.ts` one to
one; renaming requires both sides to change, checked by `surfaceProfileContract.test.ts`.
Reason keys have same-named entries (`surface_reason_*`) in the frontend `messages.ts`.

## `profile`

Why ask the native layer: only it knows the real height of the status and navigation bars
(see `native`). Desktop and iOS get zero values directly because `env(safe-area-inset-*)`
is already accurate there.

## `profile_fallback`

Why it exists: `profile()` asks the native side, and the native bridge must not be called
on the main thread (thread constraint in `native`). The command that fetches the profile
therefore runs in the blocking pool; if that task panics the return value must still be a
**complete profile** rather than leaving a field missing on the startup path.

## `profile_with_insets`

- Input: mobile has three hard facts, no hover, no wheel, no right click. Modifier keys do
  not exist either: an external keyboard may have them but that is not a default to rely on
  (the "modifier row" of P3 exists for this reason).
- Pressure: desktop tablets have it, mobile screens do not (iOS 3D Touch was removed from
  new models). The `pressure` field stays `true` for both so the frontend keeps its existing
  "device self-report" check (`penInput.ts`) and does not decide twice here.
- Multi-touch: mobile **has** it, and it is the only zoom channel on mobile.
- Storage: the mobile sandbox makes "read/write any absolute path" false; files come from
  content URIs of the system picker and must be materialised into copies first. When this
  capability is false the frontend file browser degrades to a "workspace browser" (design
  document 5.10) and imports use the WebView file picker.
- Export delivery: share is "allowed" on both sides but implemented differently. Desktop
  "locates in the file manager", mobile "writes into the app documents directory and tells
  the user where to find it". Both are "put the output into the user's hands", hence one
  capability bit; the difference is in the implementation, not the capability.
- Audio focus is false on both sides: desktop has no "audio focus" concept (Windows ducking
  is a one-way system behaviour without a subscribable callback); mobile **has** the
  mechanism but wiring it to the engine needs a native channel (see the boundary notes in
  `audio_session.rs`). With both false the frontend need not connect an event stream that
  does not exist yet; the table reflects the present, not wishes.
- Native file picker: mobile does not use `rfd` (it **does not compile** on mobile targets,
  see `dialog.rs`) but SAF (`ACTION_OPEN_DOCUMENT` / `ACTION_CREATE_DOCUMENT`) launched by
  the native bridge of `native`. Both forms have a real system picker, so the capability is
  true on both: it answers "does this form have a system picker", not "is it rfd".
- Pressure channel in `InputSurface`: tablets on desktop and mobile do not count as
  **required** capabilities; `true` keeps the frontend's existing device self-report check.
- The touch input layer (pan / pinch / long-press menu) is mounted only on the mobile form.

## `init`

Why it is called in `setup` and not at the start of `run`: the audio session, window and
resource materialisation need the `AppHandle`, while logging init must come before the
`Builder` (so it is in place before the first Tauri log line). The two therefore have two
entry points: `logging::init` and this one.
