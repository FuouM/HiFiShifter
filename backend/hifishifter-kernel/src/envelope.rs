//! The `{ok, ...}` reply envelope of IPC commands.
//!
//! Most commands answer a JSON object with an `ok` flag:
//!
//! - success: `{"ok": true, ...fields}`;
//! - failure: `{"ok": false, "error": "<code>"}`, where `<code>` is an
//!   [`ErrorCode`](crate::error_code::ErrorCode) string (`tests/fixtures/error-codes.txt`).
//!
//! These helpers build the two shapes, so new code does not spell them out by hand. The
//! frontend mirror is `services/ipc/envelope.ts` (`Envelope<T>`, `isOk`, `failureCode`); both
//! are pinned by the shared fixture `tests/fixtures/ipc/envelopes.json`.
//!
//! Some older replies put other fields beside `ok: false` (`reason`, `canceled`, `code`); they
//! are not failures in this sense and keep their own shapes.
//!
//! Design notes: docs/backend/hifishifter-kernel/envelope.md

use crate::error_code::ErrorCode;
use serde_json::{Map, Value};

/// `{"ok": true}` plus the fields of `fields` (an object; anything else is ignored).
pub fn ok(fields: Value) -> Value {
    let mut object = Map::new();
    object.insert("ok".to_string(), Value::Bool(true));
    if let Value::Object(fields) = fields {
        for (key, value) in fields {
            if key != "ok" {
                object.insert(key, value);
            }
        }
    }
    Value::Object(object)
}

/// `{"ok": false, "error": code}`.
pub fn failure(code: ErrorCode) -> Value {
    code.failure()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ok_adds_the_flag_and_keeps_the_fields() {
        assert_eq!(
            ok(json!({"clipId": "c1", "count": 2})),
            json!({"ok": true, "clipId": "c1", "count": 2})
        );
        assert_eq!(ok(Value::Null), json!({"ok": true}));
    }

    #[test]
    fn ok_cannot_be_overridden_by_a_field() {
        assert_eq!(ok(json!({"ok": false})), json!({"ok": true}));
    }

    #[test]
    fn failure_carries_the_error_code() {
        assert_eq!(
            failure(ErrorCode::ClipNotFound),
            json!({"ok": false, "error": "clip_not_found"})
        );
    }
}
