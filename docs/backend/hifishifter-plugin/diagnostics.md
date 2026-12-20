# diagnostics.rs

Source: `backend/hifishifter-plugin/src/diagnostics.rs`

The single file-log implementation of the plugin, shared by VST3, CLAP and every later format.

## Why there can be only one

The CLAP shell used to write its own in `log_host.rs`: a fixed file name, no timestamps, no session
header, no rotation, hard-coded Info; and the host identity resolution of the shared layer calls this
module's `note_host_application`, so one CLAP process opened an empty session in the VST3 file while
writing unformatted lines in its own file. The user got "logs of all periods mixed together, impossible
to tell which run or which binary". Once logging has two implementations such cross contamination is
inevitable.

So directory, line format, session header, rotation, level and panic hook all come from here and from
`hifishifter_kernel::logfile`; the only difference of a format shell is its own host's log backend (CLAP's
`clap.log`), registered through a format-independent forwarding sink, not by installing another
`log::Log`. The format comes from the single format registration point `crate::log_tag`, so a new format
needs no change to this module.

## `ARA_FACTORY_QUERIED`

Why this reading is in the shared layer: "did the host treat this plug-in as an ARA plug-in" is the most
frequently asked and hardest to prove item in fault reports. The format shell registers here on any ARA
discovery path (ARA SDK 2.3 entry-level factory query or instance-level extension query). The diagnostic
bundle and session log then report it truthfully instead of making the reader guess whether the plug-in
was installed correctly.

## `HOST_SINK`

Why a `OnceLock` and not an overridable pointer: `log::set_logger` can succeed once per process and the
log can be handed to one host instance only; letting a second instance override would redirect the first
instance's diagnostics for no reason.

## `LOG_PATH` / `HOST_NAME_GRACE`

The host name is available only after `setActive` while the log must be writable at DLL init, so the path is
mutable: determined once for "unknown host", rewritten when the name arrives, and the writer rebuilt. The
grace period is needed because pure VST3 (no ARA bound) may not get a name from `IHostApplication` either;
flushing only when the buffer is full, a quiet session might never write one line.

## `volume_tally`

Why in the logger and not a timer: the volume is known only the moment a line is really written (lines get
truncated, dropped by rotation, buffered when the destination is undecided). Counting the file size
afterwards yields only a total and cannot answer "who wrote it". The extra lock costs nothing in
complexity since this path already takes the `WRITER` mutex, and it makes "one module ate the log" report
itself: in a field log of 84 s and 8.3 MB, 57.3% came from one module with not a line saying so.

## `FileLogger::enabled` / `log`

Why Info is not hard-coded: that would silently downgrade `HIFISHIFTER_LOG=debug` to Info; the user thinks
verbose logging is on and nothing extra appears. It follows the configured maximum.

Why an explicit path is not buffered: whoever set `HIFISHIFTER_PLUGIN_LOG` / `HIFISHIFTER_LOG_DIR` wants
that file, and buffering for "wait for the host name" makes the investigator guess in an empty directory.
Measured with a synthetic host: the host name never came, the grace period was not triggered by a new
record, and the whole buffer vanished with the process exit.

Order matters: only enqueue when we really buffer. Enqueueing first and deciding afterwards whether to
write made the same line go into the buffer and also be written by `drain_pending_into`: two identical
lines with the same timestamp, a defect that really happened.

Why GUI freeze diagnostics bypass the buffer: lines made by `gui_log_line` start with `[gui] ` and locate
"the host froze"; a freeze happens within a second or two of start-up, when the writer has not settled
yet, and the whole buffer would vanish with the process. `starts_with` and not `contains`: CLAP's
`[clap][gui] ...` is an ordinary view log and must not bypass the buffer and leave half a session in the
unknown file.

## `explicit_file`

Why only it turns off buffering: whoever set an exact path wants that file. `HIFISHIFTER_LOG_DIR` only
changes the directory; while the host name has not arrived, early lines should stay in memory and be
written into the right file by `note_host_application` in one go, otherwise every host rename would leave
half in the unknown file and half in the real-name file.

## `log_path`

Why it is not cached in a `OnceLock`: the host name is available only after `setActive` /
`clap_host_t.name`, while logging has already started. The path must be able to be renamed once with the
host name, see `note_host_application`.

## `flush_writer_soon`

Why `try_lock`: the caller is not the thread that writes logs. The observed thread may well be stuck in
`FileLogger::log` (holding `WRITER`), and one `lock` would drag the only watchdog thread along, so "the
process is stuck" would never be written down. If it cannot be taken this beat is given up; the 2 s age
gate (see `logfile::FLUSH_MAX_AGE`) covers it.

## `flush_pending`

Why it must exist: the buffer is written only when the next record arrives after the grace period. A
process that is never given a host name and has no later log (a synthetic host, a headless probe, a host
that crashes before `setActive`) loses the whole buffer with its exit, and that is exactly the part most
needed. The unload entry calls it once at the cost of one `write`.

## `note_host_application`

Why it must be called after the logger started: the host name is available only after `setActive` /
`clap_host_t.name`, while the log has to be writable at module load. So lines are buffered and landed in
one go when the name arrives: the session header opens in the correct file and early lines are not lost.

Why idempotent: every CLAP instance `init` resolves the host identity once, and VST3 may first give
`unknown` at load time and a real name later. Rebuilding the writer every time would leave a series of
empty sessions with only a header in the file, which the user sees as "the log keeps being truncated". A
repeated same name returns at once; `unknown` does not record a name and waits for the real one.

## `default_log_dir`

Why a fallback is a must: with `LOCALAPPDATA` missing it is better to use the temp directory than to
keep the plug-in from starting; a session that runs with an imperfect log beats a window that cannot open.

## `log_file`

Why the opened path is preferred: `log_path()` is "the path that should be used for the current host
name", while an opened writer is authoritative (the host name may change again but the file is already
there). The two differ while "the name has not arrived", and the user must be told the one that is
really being written.

## `init`

Why the policy is read before `set_logger`: file logging may not be installable at all (the host already
installed a global logger), but the four tiers, the session header and the zero-output semantics of the
"none" tier must still be decided by one policy. Why a call is reported: with a host logger installed,
file logging and level control are all disabled, which used to leave no hint at all (G5).

## `install_panic_hook`

Why the plug-in needs it too: the plug-in runs inside the host process, a panic can break the whole DAW
session, and the only scene the user can get is the log. The App always had this hook; the plug-in did
not, so after a plug-in crash nothing was left in the log at exactly the time it was needed most.

Why `try_lock` and not `lock`: the hook runs on the panic of any thread, including a panic happening
inside `FileLogger::log` with `WRITER` already held; `lock` would then deadlock itself. If it cannot be
taken this line is given up (`previous(info)` still runs and the host / standard error still shows the
panic); logging must never turn a panic into a deadlock.
