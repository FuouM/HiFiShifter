# config/settings/search.rs

Source: `backend/hifishifter-kernel/src/config/settings/search.rs`

## `SearchSettings`

Why "master switch + mode" are two fields: "I want to turn it off" and "I want to tighten it"
are two different things. One three-state enum would make them interfere: moving the
strictness from fuzzy back to smart would switch the feature on again although the user had
turned it off. With two fields the master switch decides "does the feature exist" and the
mode decides "how wide is the match".

Why `mode` is a string and not an enum: a hand-broken value (`"offf"`) must be normalized back
to the default; a failed enum deserialization would reset the **whole** `UiSettings` and wipe
the user's other settings. Validity is enforced by the frontend (same strategy as
`param_axis_units`).
