# ownership.rs

Source: `backend/hifishifter-plugin/src/render/ownership.rs`

Ownership table from renderer assignment keys to document/region slots, read and written only
on the non-real-time model thread.

## `RegionOwners::reclaimed`

The field exists only in test builds. Its only reader is `reclaimed()`, which tests use to
assert that "a cross-document duplicate is a reclaim, not an error". Production reports the
same fact through the `log::info!` in `register`; keeping the field would only make the lib
build warn "field is never read".

## `RegionOwners::register`

A cross-document duplicate is a reclaim, not an error. The key is a pointer value held by the
host, and addresses are reused inside the host process. If the previous document did not finish
`destroy_document` (when the host does not destroy leaf-first, `PluginRuntime::destroy` drops
everything at once), an ownerless key is left behind; the next document gets the same address
under the same operation sequence. Judging it `DuplicateRegion` would bubble
`create_playback_region` up to the host: the host then never delivers any region, the UI stays
on "waiting for host audio", and only deleting and re-adding the plugin (new pointer value)
fixes it. A duplicate within the **same** document is a real conflict and is still rejected.

### Why there is no hard limit

The table is the **ownership authority**: dropping a live region's entry makes `resolve` judge
it "missing" and turns a normal render into an error. Hard eviction is worse than growth. What
really bounds the table is the two removal paths (region destroy, document destroy); the soft
limit only leaves a trace on obvious anomalies so that a leak like "the host neither destroys
regions nor closes documents" shows in the log.

## `RegionOwners::resolve`

Test-only. The production path does not do batch resolution today: renderer assignment keys
are used directly by `assigned_regions` on the `ExtensionOwner` side and never go through this
table. The implementation stays and tests keep pinning its three rejection rules; deleting it
would leave the invariant "cross-document / unknown / empty assignments are never defaulted to
the full timeline" without its only enforcement point.

## `RegionOwners::owner_of`

`resolve` has **batch** semantics: if one key in a batch is unregistered (cross-document or
destroyed), the whole batch returns `Err`. The host's `addPlaybackRegion` re-sends the current
assignment **as a whole**; after a split it may include the key of the destroyed parent
segment, and the plugin would clear the **whole batch** (including the new region) to empty,
which shows up as a silent "nothing happens after the split". Per-key lookup lets the caller
drop only the bad key.

## `RegionOwners::retain_alive_documents`

The cross-document reclaim in `register` only takes effect on the **next create**. If, after a
reopen, the host creates an audio source / region sequence but never reaches the region step,
the leftover key keeps its slot forever. Sweeping once when a new document registers lets
"reopen the project" clean up the previous leftovers without depending on the later creation
order.

Liveness is asked per document: one process can hold several documents at once (several
project windows), and clearing the whole table would break another project in use.

## `a_dead_documents_key_is_reclaimed_rather_than_rejected`

REAPER's region allocator reuses addresses under the same operation sequence; when the host
does not destroy leaf-first, `destroy_document` does not run and the leftover key stays in the
process-wide table. Treating the cross-document duplicate as an error shows up as "reopening
only displays waiting-for-host-audio; deleting the plugin and adding it again fixes it".
