# paramBlockValidate.ts

Source: `frontend/src/components/layout/pianoRoll/paramBlockValidate.ts`

The **frontend** validation port for parameter-block edit sets / views (isomorphic, rule for rule, to Rust `param_blocks/validate.rs`).

## Why it must be implemented again on the frontend

The backend `ParamBlockEditSet::replace` calls `validate()` first, while the frontend's only "validation" is `composeParamBlockView` — which silently trims overlaps with subtract. So "looks normal on the frontend, rejected by the backend with `Invalid:`" becomes a class of **deterministic** failures that users perceive as random. With the rules moved to the frontend, an illegal edit set is blocked before leaving the browser, and a specific code can be given.

## What it does not do

- It does not rewrite the edit set (no trimming, no default filling) — normalization is `normalizeParamBlockEditSet`'s job;
- It does not judge "whether it is reasonable from a business view" (e.g. whether a block overlaps the material) — that belongs to projection.

⚠ When the backend changes this set of rules, this file must be updated in sync (same convention as `paramRanges::clampParamWriteValue`).

## Error code ↔ original Rust text

| code                       | Rust                                          |
| -------------------------- | --------------------------------------------- |
| schema_version             | Invalid: parameter block schema version       |
| block_count                | Invalid: parameter block count exceeded       |
| block_id                   | Invalid: parameter block id                   |
| block_members              | Invalid: parameter block members              |
| block_source_span          | Invalid: parameter block source span          |
| block_member_overlap       | Invalid: parameter block overlapping members  |
| block_root_span            | Invalid: parameter block root span            |
| block_root_base_cover      | Invalid: parameter block root base cover      |
| block_group_members        | Invalid: parameter block group members        |
| block_group_base_cover     | Invalid: parameter block group base cover     |
| block_group_mixed          | Invalid: mixed parameter block group geometry |
| block_deleted_group        | Invalid: deleted grouped block                |
| block_deleted_root         | Invalid: deleted root block                   |
| block_deleted_child        | Invalid: deleted group child                  |
| block_transition           | Invalid: parameter block transition           |
| block_value                | Invalid: parameter block value                |
| block_base_cover           | Invalid: parameter block base cover           |
| block_base_cover_span      | Invalid: parameter block base cover span      |
| block_base_cover_duplicate | Invalid: parameter block base cover duplicate |
| group_depth                | Invalid: parameter block group depth          |
| view_schema                | Invalid: parameter block view schema          |
| view_count                 | Invalid: parameter block view count           |
| view_interval              | Invalid: parameter block view interval        |
| view_transition            | Invalid: parameter block view transition      |
