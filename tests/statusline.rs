//! statusline/statusline.sh renders the bar and limits; statusline/install.sh sets statusLine and keeps the rest.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn script(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("statusline").join(name)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("shhtack-statusline-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn strip_ansi(s: &str) -> String {
    regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap().replace_all(s, "").into_owned()
}

/// Render `input` with a fresh /context cache for its folder, so the script never starts `claude`.
fn render(name: &str, input: serde_json::Value, env: &[(&str, &str)]) -> String {
    render_in(name, "project", input, env)
}

fn render_in(name: &str, folder: &str, input: serde_json::Value, env: &[(&str, &str)]) -> String {
    let tmp = scratch(name);
    let cwd = tmp.join(folder);
    std::fs::create_dir_all(&cwd).unwrap();
    let cache = tmp.join("cache/claude-statusline");
    std::fs::create_dir_all(&cache).unwrap();
    let hash = Command::new("sh")
        .arg("-c")
        .arg("printf %s \"$1\" | md5sum | cut -c1-12")
        .arg("sh")
        .arg(&cwd)
        .output()
        .unwrap();
    let hash = String::from_utf8(hash.stdout).unwrap();
    // sysprompt systools mcp mcpinstr agents memory skills buffer
    std::fs::write(cache.join(format!("ctx-{}", hash.trim())), "3000 12000 2000 0 0 1000 4000 33000\n").unwrap();

    let mut input = input;
    input["cwd"] = cwd.to_str().unwrap().into();
    if input["workspace"].is_object() || input["workspace"].is_null() {
        input["workspace"]["current_dir"] = cwd.to_str().unwrap().into();
    }
    let mut cmd = Command::new(script("statusline.sh"));
    cmd.env("XDG_CACHE_HOME", tmp.join("cache"))
        .env_remove("SHHTACK_STATUSLINE_LABEL")
        .env_remove("SHHTACK_STATUSLINE_COLOR")
        .env_remove("CLAUDE_ALT_LABEL")
        .env_remove("CLAUDE_ALT_COLOR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(out.status.success());
    strip_ansi(&String::from_utf8(out.stdout).unwrap())
}

fn session() -> serde_json::Value {
    serde_json::json!({
        "session_id": "test-session",
        "transcript_path": "/nonexistent/transcript.jsonl",
        "model": { "id": "claude-test", "display_name": "Test Model" },
        "workspace": {},
        "context_window": { "used_percentage": 42, "total_input_tokens": 84000 },
        "rate_limits": {
            "five_hour": { "used_percentage": 67.4, "resets_at": now() + 2 * 3600 + 600 },
            "seven_day": { "used_percentage": 55.0, "resets_at": now() + 4 * 86400 }
        }
    })
}

#[test]
fn renders_a_20_cell_bar_the_percent_and_both_limits() {
    let out = render("full", session(), &[]);
    let line = out.lines().next().unwrap();
    let cells = line.chars().filter(|c| *c == '▰' || *c == '▱').count();
    assert_eq!(cells, 20, "{line}");
    assert!(line.contains(" 42% 84k"), "{line}");
    assert!(regex::Regex::new(r"│ 5h 67% ↻2h(09|10)m 7d 55% ↻(3d23h|4d00h)$").unwrap().is_match(line), "{line}");
    assert!(line.starts_with(" CLAUDE  Test Model"), "{line}");
    let legend = out.lines().nth(1).unwrap();
    for cat in ["tools 12k", "sys 3.0k", "skills 4.0k", "msgs 62k", "buf 33k"] {
        assert!(legend.contains(cat), "{cat} missing from {legend}");
    }
}

#[test]
fn shows_the_effort_level_after_the_model_when_claude_code_sends_it() {
    let mut input = session();
    input["effort"] = serde_json::json!({ "level": "xhigh" });
    let line = render("effort", input, &[]).lines().next().unwrap().to_string();
    assert!(line.starts_with(" CLAUDE  Test Model xhigh  "), "{line}");

    let line = render("noeffort", session(), &[]).lines().next().unwrap().to_string();
    assert!(line.starts_with(" CLAUDE  Test Model  "), "{line}");
}

#[test]
fn an_effort_that_is_not_an_object_still_draws_the_line() {
    for effort in [serde_json::json!("high"), serde_json::json!(3)] {
        let mut input = session();
        input["effort"] = effort;
        let line = render("effortshape", input, &[]).lines().next().unwrap_or_default().to_string();
        assert!(line.starts_with(" CLAUDE  Test Model  "), "{line}");
    }
}

#[test]
fn an_empty_display_name_falls_back_to_the_model_id() {
    let mut input = session();
    input["model"]["display_name"] = "".into();
    input["effort"] = serde_json::json!({ "level": "high" });
    let line = render("noname", input, &[]).lines().next().unwrap().to_string();
    assert!(line.starts_with(" CLAUDE  claude-test high  "), "{line}");
}

#[test]
fn a_fractional_context_percent_reads_whole_and_sizes_the_window() {
    let mut input = session();
    input["context_window"]["used_percentage"] = serde_json::json!(12.7);
    let out = render("fraction", input, &[]);
    assert!(out.lines().next().unwrap().contains(" 13% 84k"), "{out}");
    assert!(out.lines().nth(1).unwrap().contains("free 544k"), "{out}");
}

#[test]
fn a_model_or_workspace_that_is_not_an_object_still_draws_the_line() {
    let mut input = session();
    input["model"] = "claude-plain".into();
    input["workspace"] = "elsewhere".into();
    let line = render("shapes", input, &[]).lines().next().unwrap_or_default().to_string();
    assert!(line.starts_with(" CLAUDE  claude-plain  "), "{line}");
    assert!(line.contains("/project │"), "{line}");
}

#[test]
fn a_unit_separator_in_the_folder_name_keeps_the_fields_apart() {
    let line = render_in("unitsep", "a\u{1f}b", session(), &[]).lines().next().unwrap_or_default().to_string();
    assert!(line.starts_with(" CLAUDE  Test Model  "), "{line}");
    assert!(line.contains("a\u{1f}b │") && line.contains(" 42% 84k"), "{line}");
}

#[test]
fn a_newline_in_a_field_stays_on_one_line() {
    let mut input = session();
    input["model"]["display_name"] = "Test\nModel".into();
    let out = render("newline", input, &[]);
    assert!(out.lines().next().unwrap().starts_with(" CLAUDE  Test Model  "), "{out}");
    assert_eq!(out.lines().count(), 2, "{out}");
}

#[test]
fn a_carriage_return_in_a_field_stays_on_one_line() {
    let mut input = session();
    input["model"]["display_name"] = "Test\rModel".into();
    let out = render("carriage", input, &[]);
    assert!(out.lines().next().unwrap().starts_with(" CLAUDE  Test Model  "), "{out:?}");
}

#[test]
fn spaces_around_a_field_are_kept() {
    let mut input = session();
    input["model"]["display_name"] = " Test Model ".into();
    let out = render("spaces", input, &[]);
    assert!(out.lines().next().unwrap().starts_with(" CLAUDE   Test Model   "), "{out:?}");
}

#[test]
fn under_two_percent_used_the_window_reads_as_400k() {
    let mut input = session();
    input["context_window"]["used_percentage"] = serde_json::json!(1);
    input["context_window"]["total_input_tokens"] = serde_json::json!(2000);
    let out = render("small", input, &[]);
    assert!(out.lines().nth(1).unwrap().contains("free 365k"), "{out}");
}

#[test]
fn shows_the_weekly_limit_under_half() {
    let mut input = session();
    input["rate_limits"]["seven_day"]["used_percentage"] = 12.3.into();
    let line = render("weekly", input, &[]).lines().next().unwrap().to_string();
    assert!(line.contains("5h 67%") && line.contains(" 7d 12% ↻"), "{line}");
}

#[test]
fn a_weekly_reset_under_a_day_counts_hours_and_minutes() {
    let mut input = session();
    input["rate_limits"]["seven_day"]["resets_at"] = (now() + 5 * 3600).into();
    let line = render("weekly-soon", input, &[]).lines().next().unwrap().to_string();
    assert!(regex::Regex::new(r" 7d 55% ↻(4h59m|5h00m)$").unwrap().is_match(&line), "{line}");
}

#[test]
fn an_absent_weekly_window_is_not_shown() {
    let mut input = session();
    input["rate_limits"].as_object_mut().unwrap().remove("seven_day");
    let line = render("noweekly", input, &[]).lines().next().unwrap().to_string();
    assert!(line.contains("5h 67%") && !line.contains("7d"), "{line}");
}

#[test]
fn an_absent_five_hour_window_is_not_shown_as_the_weekly_one() {
    let mut input = session();
    input["rate_limits"].as_object_mut().unwrap().remove("five_hour");
    let line = render("nofivehour", input, &[]).lines().next().unwrap().to_string();
    assert!(!line.contains("5h"), "{line}");
    assert!(regex::Regex::new(r"│ 7d 55% ↻(3d23h|4d00h)$").unwrap().is_match(&line), "{line}");
}

#[test]
fn badge_comes_from_the_shhtack_variables_then_the_old_ones() {
    let out = render("badge-old", session(), &[("CLAUDE_ALT_LABEL", "ALT")]);
    assert!(out.starts_with(" ALT  Test Model"), "{out}");
    let out = render("badge-new", session(), &[("CLAUDE_ALT_LABEL", "ALT"), ("SHHTACK_STATUSLINE_LABEL", "NEW")]);
    assert!(out.starts_with(" NEW  Test Model"), "{out}");
}

#[test]
fn installer_sets_status_line_and_keeps_every_other_key() {
    let tmp = scratch("install");
    let settings = tmp.join("settings.json");
    let before = serde_json::json!({
        "model": "opus",
        "permissions": { "allow": ["Bash(ls:*)"] },
        "hooks": { "Stop": [] },
        "statusLine": { "type": "command", "command": "~/old.sh" },
        "enabledPlugins": { "shhtack@shhtack": true }
    });
    std::fs::write(&settings, serde_json::to_string_pretty(&before).unwrap()).unwrap();

    let dry = Command::new(script("install.sh")).arg(&settings).output().unwrap();
    assert!(dry.status.success());
    let after_dry: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    assert_eq!(after_dry, before, "a run without --write must not change the file");

    let out = Command::new(script("install.sh")).arg("--write").arg(&settings).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let mut after: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    let line = after.as_object_mut().unwrap().remove("statusLine").unwrap();
    assert_eq!(line["type"], "command");
    assert_eq!(line["padding"], 0);
    assert_eq!(Path::new(line["command"].as_str().unwrap()), script("statusline.sh").canonicalize().unwrap());
    let mut expected = before.clone();
    expected.as_object_mut().unwrap().remove("statusLine");
    assert_eq!(after, expected);
    let _ = std::fs::remove_dir_all(&tmp);
}
