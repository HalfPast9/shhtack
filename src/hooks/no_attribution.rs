//! Port of hooks/no_attribution.py (in progress).

use serde_json::Value;

pub fn run(_event: &Value) -> Option<Value> {
    None
}
