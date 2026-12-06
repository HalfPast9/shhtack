//! Hook dispatch. Each hook module exposes `pub fn run(event: &Value) -> Option<Value>`.

use serde_json::Value;

use crate::out;

pub mod after_search;
pub mod heavy_commands;
pub mod no_attribution;
pub mod no_merge;
pub mod prompt_nudges;
pub mod session_start;

pub const GUARDS: [&str; 3] = ["no_attribution", "no_merge", "heavy_commands"];

pub fn run(name: &str, event: &Value) -> Option<Value> {
    match name {
        "session_start" => session_start::run(event),
        "subagent_start" => session_start::run_subagent(event),
        "prompt_nudges" => prompt_nudges::run(event),
        "no_attribution" => no_attribution::run(event),
        "no_merge" => no_merge::run(event),
        "heavy_commands" => heavy_commands::run(event),
        "after_search" => after_search::run(event),
        other => panic!("no hook named {other:?}"),
    }
}

/// What a crashed hook prints: guards deny (fail closed), the others stay silent.
pub fn on_crash(name: &str, what: &str) -> Option<Value> {
    GUARDS.contains(&name).then(|| {
        out::deny(&format!("shhtack: the {name} hook crashed ({what}), so this command is blocked until it's fixed. Report it; don't work around the guard."))
    })
}

/// What a hook prints for an event it can't read: guards deny (Claude Code runs them only on Bash
/// commands), the others stay silent.
pub fn on_unreadable_event(name: &str, what: &str) -> Option<Value> {
    GUARDS.contains(&name).then(|| {
        out::deny(&format!("shhtack: the {name} hook couldn't read the event ({what}), so this command is blocked. Report it; don't work around the guard."))
    })
}
