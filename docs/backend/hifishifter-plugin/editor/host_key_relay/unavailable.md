# unavailable.rs

Source: `backend/hifishifter-plugin/src/editor/host_key_relay/unavailable.rs`

A platform without a way to hand a key back to the host.

## Which platforms land here

Wayland (VST3 3.7.x has no Wayland view type and there is no public protocol to inject keys into
another client), and combinations where the view exists but the relay seam is not wired: the
macOS / Linux editor views have landed (`gui/macos.rs` / `gui/linux.rs`), but the relay has a
native implementation only on Windows. On Linux the Fidelity is `Unavailable` (through the
`not(windows)` branch of `escape_for_platform`), not "no view".

## Why `Unavailable` still takes the key

Answering "I do not take it" would make the frontend fall back to "the current host provides no
such interface", pointing the user at a dead end. After taking it nothing is done except one log
line: this platform has no relay primitive, a capability fact and not an operation failure.

## How to add a new platform

Add a `cfg` branch in `escape_for_platform` in `mod.rs`, write a `HostKeyEscape` implementation and
report `Fidelity::PassThrough` (can yield beforehand, such as the macOS responder chain) or
`Fidelity::Synthetic` (can only repost afterwards, such as X11 synthetic events). The Policy needs
no change: that is the whole gain of separating "how to yield" from "when to yield".

## `UnavailableEscape`

It counts as unconstructed on Windows too but is kept: cfg-ing it out would silence the warning at
the cost of this file no longer being compiled on Windows, and a file compiled only on other
platforms is usually rotten by the time that platform is built. A compiling file is worth more than
a clean build log.
