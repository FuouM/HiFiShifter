# security_config.rs

Source: `backend/src-tauri/tests/security_config.rs`

Security-config guard: pins security criteria that would otherwise break without any symptom.

## Why this test exists

The security review of 2026-10-26 tightened the CSP from "good enough to run" to an explicit set of
directives (`object-src` / `base-uri` / `frame-src` / `form-action`) and confirmed that
`script-src` contains **no** `data:` / `blob:`, which is the precondition of the Tauri "CSP nonce
bypassed via scheme sources" issue (CVE-2026-95626). What these criteria share: delete one
directive and the app starts as usual and tests stay green, until someone exploits it with an
injection chain. Hence a test.

## The three layers

1. Release config `tauri.conf.json`: CSP non-empty, script sources only `'self'`, the four
   containment directives present, and the dangerous switches
   (`dangerousDisableAssetCspModification` / `dangerousRemoteDomainIpcAccess`) not enabled.
2. Plugin page `frontend/plugin.html` (the WebView has no Tauri injection; the page carries its
   own meta): `frame-src` / `object-src` must stay `'none'`.
3. Dev config `tauri.conf.dist-dev.json`: must carry a CSP and must **not** be used by any build
   script or workflow to package; it hardcodes `devUrl` (localhost:5173), so a package built from
   it points at an empty page.

## `collect_references`

The version manifest is `.json`; it took over the path table once hardcoded in a PowerShell
script, so the scan surface must include json or "who references the dev config" misses it.
