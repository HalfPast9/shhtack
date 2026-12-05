//! The JSON shapes Claude Code reads back from a hook.

use serde_json::{json, Value};

/// PreToolUse: refuse the tool call, telling the agent why.
pub fn deny(reason: &str) -> Value {
    json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": reason,
    }})
}

/// SessionStart, SubagentStart, UserPromptSubmit or PostToolUse: add text to the agent's context.
pub fn context(event_name: &str, text: &str) -> Value {
    json!({"hookSpecificOutput": {"hookEventName": event_name, "additionalContext": text}})
}

/// The Bash command a PreToolUse event carries, or "".
pub fn bash_command(event: &Value) -> &str {
    event.pointer("/tool_input/command").and_then(Value::as_str).unwrap_or("")
}

/// A string field of the event, or `default`.
pub fn field<'a>(event: &'a Value, key: &str, default: &'a str) -> &'a str {
    event.get(key).and_then(Value::as_str).unwrap_or(default)
}
