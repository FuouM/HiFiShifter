# inspect.rs

Source: `backend/hifishifter-host-link/examples/inspect.rs`

Diagnostic tool: reads a workspace and prints all its readings.

A handoff is files, so the answer to "what should I look at when the user has a problem" changes from
"reproduce a connection" to "send this directory to the maintainer". This tool turns that directory
into a readable report.

Run:

```text
cargo run -p hifishifter-host-link --example inspect -- <workspace directory> [--audio]
```
