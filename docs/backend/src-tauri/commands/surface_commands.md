# surface_commands.rs

Source: `backend/src-tauri/src/commands/surface_commands.rs`

Surface (form-factor) commands, moved out of the `commands.rs` facade.

## `get_surface_profile`

Why one command instead of several predicates: the frontend needs the profile at mount time
(to decide shell, tokens and dock profile). Querying piece by piece would turn into N IPC calls,
and someone would inevitably read "no value yet" before the N-th call returned. Handing over
everything at once means the frontend waits only once.

Why there is no panic guard: it only reads compile-time constants, two static tables and one
synchronous native query (safe-area insets). There is no fallible branch and no lock that can
panic, and a guard would only hide the impossible event "the profile cannot be computed".

Why it now needs `app`: `viewport.insets` must come from the real `WindowInsets` (see
`platform::native`), which is a runtime fact that a compile-time constant cannot supply.

Why it must be async + blocking pool: the safe-area insets are asked from the native bridge, and
`run_mobile_plugin` blocks the calling thread and queues the work onto the main thread. A sync
command runs on the main thread itself, which would wait for itself. See the thread constraints
in `platform::native`.

## `get_surface_insets`

It is separate from `get_surface_profile` because the profile is fixed once at startup (the form
factor does not change), while the insets change with rotation, split screen and foldable
unfolding. Letting the frontend re-read only these four numbers on `resize` is much cheaper than
re-fetching a whole profile, and it does not make something that should be stable (the form
factor) jitter.

## `set_system_bars`

It is driven by the frontend because "is it dark or light now" is the app's own theme (the user
can choose it in settings) and has nothing to do with the system night mode. The native side
cannot know it; only the WebView that renders the theme does.
