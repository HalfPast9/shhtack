//! Port of hooks/no_merge.py (in progress).

use serde_json::Value;

pub fn run(_event: &Value) -> Option<Value> {
    None
}
