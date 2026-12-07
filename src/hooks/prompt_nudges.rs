//! UserPromptSubmit: log corrections and suggest pstack skills only Shri can run.
//! Ported from the Python hook prompt_nudges.py, removed in 0.8.0.

use regex::Regex;
use serde_json::{Number, Value};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::out;
use py::Json;

const CORRECTION_WINDOW: f64 = 14.0 * 24.0 * 3600.0;
const KETCHUP_GAP: f64 = 3.0 * 3600.0;
const SESSION_TTL: f64 = 30.0 * 24.0 * 3600.0;
const KETCHUP_MIN_AGENT_WORK: f64 = 15.0 * 60.0;
const REFLECT_PROMPTS: f64 = 40.0;
const REFLECT_CORRECTIONS: f64 = 3.0;
const LOCK_WAIT: Duration = Duration::from_secs(2);
const COMMAND_LINES_KEPT: usize = 32;

#[derive(Clone, Copy, PartialEq)]
enum Scope {
    FirstPrompt,
    LaterPrompt,
    AnyPrompt,
}

struct Phrase {
    skill: &'static str,
    scope: Scope,
    when: &'static str,
    unless: Option<&'static str>,
    why: &'static str,
}

const PHRASES: [Phrase; 7] = [
    Phrase {
        skill: "recall",
        scope: Scope::FirstPrompt,
        when: r"where were we|left off|pick (it |this |back |things )?up|continue (the|where|from|on)|(new|last|previous|prev|other|old) chats?|keep going|carry on|been a (bit|while)|resume (the|from)|what (have|was) i (been )?working on|recall my work|catch me up",
        unless: None,
        why: "rebuilds your working context from earlier chats before picking the work back up",
    },
    Phrase {
        skill: "ketchup",
        scope: Scope::LaterPrompt,
        when: r"waiting on me\b|\bwhat (do|does) (u|you) need (me|from me)\b|\beverything i need to (answer|do|decide)\b|\bcatch me up\b|\bwhat did i miss\b|\bwhere are we at\b|\bwhats (being worked on|going on)\W*$|\b(dont understand|missed) what (just )?happened\b",
        unless: None,
        why: "catches you up on what changed and lists every call waiting on you",
    },
    Phrase {
        skill: "teach",
        scope: Scope::AnyPrompt,
        when: r"\bteach me\b|\bhelp me (really )?understand\b|\bexplain (this|it|that|everything|the \w+)( \w+)? to me\b|\bi (dont|didnt|barely|still dont) (really |fully )?(understand (it|this|that|ts|slide|the|how|why|\d)|get (it|this|that|ts)( (at all|lol|tbh|still|tho|though|either))*([,.!?\n]|$)|get (this|that) (part|bit|step|line|one)\b|get (how|why|what)\b)|\b(need|want|give me) a mental model\b|\bi need to (be able to )?(explain|understand)\b|\bwalk me through\b",
        unless: None,
        why: "explains what this is, how it works and why, at your pace",
    },
    Phrase {
        skill: "how",
        scope: Scope::AnyPrompt,
        when: r"\bhow (does|do) (it|this|that|these|those) ([a-z]+ )?work\b|\bhow (does|do) (the|this|that|our|a|an|these|those) \S.{0,50}? work\b|\bhow (is|are) .{1,40}? (decided|handled|implemented|wired|structured)\b|\bwhere should (this|it|that) live\b|\bwhich (package|module|crate|layer|file) owns\b|\bis (this|it) the right layer\b",
        unless: None,
        why: "walks through how this works in the code, for a solid mental model",
    },
    Phrase {
        skill: "why",
        scope: Scope::AnyPrompt,
        when: r"\bwhy (does|do|is|are|was|were) .{1,40}? ((this|that) way|(work|look) like (this|that))\b|\bwhy (do|did|does) (we|it|this|the \w+) (need|use|pick|choose|go with|have)\b|\bwhy (did )?we (pick|picked|chose|choose|went with|go with)\b|\bwhy (is|are|was|were) .{1,40}? (written|built|designed|chosen|structured|done) (in|this|that|like)\b|\b(was|is) there a (specific )?(reason|rationale)( (we|for|behind|the|this)\b| ?\?|[.!]*$)",
        unless: None,
        why: "finds why it was built this way, from the commits and PR discussions",
    },
    Phrase {
        skill: "reframe",
        scope: Scope::AnyPrompt,
        when: r"^new project\b|\b(a|my|our|another) new project\b|\bstart(ing)? (a )?new (project|repo|build)\b|\blets start working on \w{3,}|\bi (want|wanna) (to )?((build|design) (a|an|my|our) |make (a|an|my|our) ([a-z]+ )?(game|app|website|site|tool|bot|robot|drone|rover|plugin|extension|library|cli|dashboard|engine|simulator)( (for|that|to|which|where|like|in|with|using)\b|[,.!?\n]|$))|\bwhat (the )?(field|industry|others|pros) (alr|already) (does|do)\b",
        unless: Some(
            r"\blets start working on (it|this|that|them|the (tests?|fix(es)?|bugs?|prs?|reviews?|comments?|docs|issues?|ci|todos?|tasks?|next (one|step|task|item|thing)|rest|feedback|findings?))\b|\bnew project (board|tab|view|column|card|field|page|settings)s?\b",
        ),
        why: "gives you the expert words for what you're building, so agents build the right thing",
    },
    Phrase {
        skill: "interrogate",
        scope: Scope::AnyPrompt,
        when: r"\binterrogate (this|it|the)\b|\badversarial review\b|\bmulti-?model review\b|\bchallenge this\b|\bstress test (this|the) code\b|\bfind (the )?blind spots\b|\btear (this|it) apart\b",
        unless: None,
        why: "adversaries try to break it, and only findings a run proves survive",
    },
];

const SKILLS_AGENTS_RUN_THEMSELVES: [&str; 5] = ["architect", "blast-radius", "interrogate", "show-me-your-work", "no-comments"];

struct Nudge {
    skill: &'static str,
    context: String,
    why: String,
}

// First match wins. Tune these from corrections.jsonl, not from guesses.
const CORRECTION_CLASSES: [(&str, &str); 5] = [
    (
        "acted before go",
        r"\b(no ?one said|nobody (said|asked)|only read|dont (make|change|edit|touch|do anything|implement)|didnt (say|ask)|research,? not implement)",
    ),
    ("stopped early", r"\b(keep going|dont stop|why did (u|you) stop|dont hand (it )?off|not blocked by me|run as long)"),
    (
        "guessed",
        r"\b(stop inferring|dont (guess|infer|assume)|lay out (the )?facts|made (that|this|it) up|where did (u|you) get|thats not true)",
    ),
    ("wrong runner", r"\b(disregarding nx|use nx|use just|through nx)\b"),
    (
        "general",
        r"\bwhy (did|are|would) (u|you)\b|\bthats (wrong|not what)|\bnot what i (said|asked|meant)|\bi (said|told (u|you))\b|^(undo|revert)\b",
    ),
];
const INJECTED_TAGS: [&str; 21] = [
    "agent-message",
    "task-notification",
    "system-reminder",
    "teammate-message",
    "cross-session-message",
    "channel",
    "tick",
    "mcp-resource-update",
    "mcp-polling-update",
    "fork-boilerplate",
    "command-name",
    "command-message",
    "command-args",
    "local-command-caveat",
    "local-command-stdout",
    "local-command-stderr",
    "bash-input",
    "bash-stdout",
    "bash-stderr",
    "bash-exit-code",
    "artifact-content-authored-by-others",
];
const INJECTED_TEXTS: [&str; 7] = [
    "Another Claude session sent a message",
    "A peer session sent a message",
    "This session is being continued from a previous conversation that ran out of context.",
    "# Autonomous loop check",
    "# Autonomous loop tick",
    "# /loop tick \u{2014}",
    "[SCHEDULED TASK - AUTOMATED FIRING OF A CONFIGURED PROMPT]",
];

/// The characters Python's re.IGNORECASE lets match `c`: an ASCII letter's two cases and the non-ASCII letters
/// that lowercase (or case-fold) to it.
fn case_variants(c: char) -> String {
    if !c.is_ascii_alphabetic() {
        return c.to_string();
    }
    let lower = c.to_ascii_lowercase();
    let extra = match lower {
        'i' => "\u{130}\u{131}",
        'k' => "\u{212a}",
        's' => "\u{17f}",
        _ => "",
    };
    format!("{lower}{}{extra}", lower.to_ascii_uppercase())
}

/// A prompt Claude Code wrote, not Shri: after whitespace (Python's, `\x1c`-`\x1f` included), a listed text, or a
/// listed tag name after `<` and ended by whitespace, `/` or `>`, each matched under that case rule.
fn injected(prompt: &str) -> bool {
    let start = prompt.trim_start_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c));
    let after = |literal: &str| {
        let mut rest = start.chars();
        literal.chars().all(|l| rest.next().is_some_and(|c| case_variants(l).contains(c))).then(|| rest.as_str())
    };
    let tag_end = |rest: &str| rest.chars().next().is_some_and(|c| c.is_whitespace() || matches!(c, '/' | '>'));
    INJECTED_TEXTS.iter().any(|text| after(text).is_some())
        || INJECTED_TAGS.iter().any(|tag| after(&format!("<{tag}")).is_some_and(tag_end))
}

fn classes() -> &'static [(&'static str, Regex)] {
    static CLASSES: OnceLock<Vec<(&str, Regex)>> = OnceLock::new();
    CLASSES.get_or_init(|| {
        CORRECTION_CLASSES.iter().map(|(name, p)| (*name, Regex::new(p).expect("valid regex"))).collect()
    })
}

fn classify(text: &str) -> Option<&'static str> {
    classes().iter().find(|(_, re)| re.is_match(text)).map(|(name, _)| *name)
}

fn phrases(text: &str, first_prompt: bool) -> impl Iterator<Item = &'static Phrase> + '_ {
    static COMPILED: OnceLock<Vec<Regex>> = OnceLock::new();
    let compile = |p: &str| Regex::new(p).expect("valid regex");
    let compiled = COMPILED.get_or_init(|| PHRASES.iter().map(|p| compile(p.when)).collect());
    PHRASES.iter().zip(compiled).filter_map(move |(p, when)| {
        let in_scope = match p.scope {
            Scope::FirstPrompt => first_prompt,
            Scope::LaterPrompt => !first_prompt,
            Scope::AnyPrompt => true,
        };
        let fits = in_scope && when.is_match(text) && !p.unless.is_some_and(|u| compile(u).is_match(text));
        fits.then_some(p)
    })
}

fn slash_command(prompt: &str) -> Option<(&str, &str)> {
    let line = prompt.strip_prefix('/')?;
    let (name, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let is_name = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '-'));
    is_name.then_some((name, args))
}

/// The lines a `/loop` (or its alias `/proactive`) typed with these arguments may fire, by Claude Code 2.1.337's
/// loop skill. It trims the input. A self-paced loop re-arms with `/loop <input>`. A fixed loop fires its prompt:
/// the rest after a leading `^\d+[smhd]$` token, or the input before a trailing `every <N><unit>` or
/// `every <unit-word>` clause and any `,` or `;` ahead of it. Haiku also read a leading `every 1m` as an
/// interval in one live run, outside the skill's rules, so that loop's line is kept both ways.
///
/// The clauses are parsed by hand, not by a regex: each hook run is a new process, and compiling one cost every
/// `/loop` about 1 ms.
fn loop_firings(args: &str) -> Vec<String> {
    let args = args.trim();
    let is_interval = |token: &str| {
        token.strip_suffix(['s', 'm', 'h', 'd']).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let space = char::is_whitespace;
    let leading = || {
        after_every(args).into_iter().find_map(|rest| Some(rest.trim_start_matches(space)).filter(|prompt| prompt.len() < rest.len()))
    };
    let ends_clause = |rest: &str| {
        rest.trim_start_matches(space).trim_start_matches(|c: char| c.is_ascii_punctuation()).is_empty()
    };
    // A trailing clause is made of these characters and nothing after it spells `every`, so only the last `every`
    // in the run of them that ends the input can start it.
    let clause_char = |c: char| {
        space(c) || c.is_ascii_punctuation() || c == 'ſ' || "everysecondminuthad".contains(c.to_ascii_lowercase()) || is_decimal_digit(c)
    };
    let trailing = || {
        let start = args.trim_end_matches(clause_char).len();
        let at = start + args[start..].to_ascii_lowercase().rfind("every")?;
        if !args[..at].ends_with(space) || !after_every(&args[at..]).into_iter().any(ends_clause) {
            return None;
        }
        let prompt = args[..at].trim_end_matches(space);
        Some(prompt.strip_suffix([',', ';']).map_or(prompt, |p| p.trim_end_matches(space)))
    };
    let fixed = match args.split_once(space) {
        Some((interval, rest)) if is_interval(interval) => Some(rest.trim_start()),
        _ => leading().or_else(trailing),
    };
    [format!("/loop {args}")].into_iter().chain(fixed.map(str::to_string)).collect()
}

/// What can follow an `every <N><unit>` or `every <unit-word>` clause at the start of `text`, one entry per unit
/// that fits. The units nest (`m`, `min`, `mins`), so at most one entry starts with a non-letter. It matches as the
/// regex `(?i)every\s+(?:\d+\s*(?:[smhd]|<words>)|<words>)` did: whitespace is Unicode's, a digit is any Unicode
/// decimal digit, and a letter matches either ASCII case, or `ſ` for `s`.
fn after_every(text: &str) -> Vec<&str> {
    const WORDS: [&str; 14] = ["sec", "secs", "second", "seconds", "min", "mins", "minute", "minutes", "hr", "hrs", "hour", "hours", "day", "days"];
    let Some(spaced) = without_word(text, "every") else { return Vec::new() };
    let rest = spaced.trim_start_matches(char::is_whitespace);
    if rest.len() == spaced.len() {
        return Vec::new();
    }
    let number = rest.trim_start_matches(is_decimal_digit);
    let (unit, letters) = if number.len() < rest.len() {
        (number.trim_start_matches(char::is_whitespace), ["s", "m", "h", "d"].as_slice())
    } else {
        (rest, [].as_slice())
    };
    letters.iter().chain(&WORDS).filter_map(|word| without_word(unit, word)).collect()
}

/// `text` after a leading `word` of lowercase ASCII letters, matched as the regex crate's `(?i)` matches them: either
/// case, and `ſ` for `s` (the only other match for the letters `loop_firings` uses).
fn without_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let mut rest = text.chars();
    word.chars().all(|w| rest.next().is_some_and(|c| c.eq_ignore_ascii_case(&w) || (w == 's' && c == 'ſ'))).then_some(rest.as_str())
}

/// The regex crate's `\d`: Unicode's decimal digits. Only a non-ASCII number pays for the regex.
fn is_decimal_digit(c: char) -> bool {
    static DIGIT: OnceLock<Regex> = OnceLock::new();
    let unicode_digit = || DIGIT.get_or_init(|| Regex::new(r"\A\d\z").expect("valid regex")).is_match(c.encode_utf8(&mut [0; 4]));
    c.is_ascii_digit() || (!c.is_ascii() && c.is_numeric() && unicode_digit())
}

fn fnv1a(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    format!("{hash:016x}")
}

fn fnv1a_hex(prompt: &str) -> Json {
    Json::Leaf(Value::String(fnv1a(prompt)))
}

/// A chat's recent command lines live in their own file, so an ordinary prompt never reads or rewrites them.
fn command_lines_path(base: &Path, session_id: &str) -> PathBuf {
    base.join("commands").join(command_lines_name(session_id))
}

fn command_lines_name(session_id: &str) -> String {
    format!("{}.json", fnv1a(session_id))
}

/// Drop the command-line files of chats that are no longer in the store.
fn remove_expired_command_lines(base: &Path, sessions: &[(String, Json)]) {
    let kept: HashSet<OsString> = sessions.iter().map(|(sid, _)| command_lines_name(sid).into()).collect();
    let Ok(entries) = fs::read_dir(base.join("commands")) else { return };
    for entry in entries.filter_map(Result::ok).filter(|e| !kept.contains(&e.file_name())) {
        let _ = fs::remove_file(entry.path());
    }
}

/// Claude Code puts a collapsed paste between a `<pasted_content id="…">` line and a
/// `</pasted_content id="…">` line.
fn without_pastes_or_quotes(prompt: &str) -> String {
    let lines: Vec<&str> = prompt.lines().collect();
    let mut kept = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if let Some(end) = paste_end(&lines, i) {
            i = end + 1;
            continue;
        }
        if !lines[i].trim_start().starts_with('>') {
            kept.push(lines[i]);
        }
        i += 1;
    }
    kept.join("\n")
}

fn paste_end(lines: &[&str], open: usize) -> Option<usize> {
    let attrs = lines[open].strip_prefix("<pasted_content").filter(|a| a.starts_with([' ', '>']) && a.ends_with('>'))?;
    let closing = format!("</pasted_content{attrs}");
    lines[open + 1..].iter().rposition(|line| *line == closing).map(|n| open + 1 + n)
}

fn normalize(prompt: &str) -> String {
    let lowered: String = prompt.to_lowercase().chars().filter(|c| !matches!(c, '’' | '\'')).collect();
    lowered.trim_matches(py::is_space).to_string()
}

/// A string field the way Python's `event.get(key, default)` feeds it on: a non-string value would
/// crash the Python hook, so it panics here (no output either way).
fn str_field<'a>(event: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    event.get(key).map(|v| v.as_str().unwrap_or_else(|| panic!("{key} is not a string")))
}

pub fn run(event: &Value) -> Option<Value> {
    // Python crashes (prints nothing, writes nothing) on stdin that isn't a JSON object.
    let event = event.as_object()?;
    let prompt = str_field(event, "prompt").unwrap_or("");
    if injected(prompt) {
        return None;
    }
    // "now" lets tests pin the clock.
    let now = match event.get("now") {
        Some(v) => v.clone(),
        None => {
            let secs = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock after 1970").as_secs_f64();
            Value::Number(Number::from_f64(secs).expect("finite"))
        }
    };
    let now_f = py::num(&now);
    let session_id = str_field(event, "session_id").unwrap_or("unknown").to_string();
    let command = slash_command(prompt);
    let typed = command.is_none().then(|| normalize(&without_pastes_or_quotes(prompt)));
    let fills_first_words = match command {
        Some((_, args)) => !args.trim().is_empty(),
        None => typed.as_ref().is_some_and(|words| !words.is_empty()),
    };
    let cwd = match str_field(event, "cwd") {
        Some(cwd) => PathBuf::from(cwd),
        None => std::env::current_dir().expect("cwd"),
    };
    let repo = repo_key(&cwd);

    let base = data_dir();
    let state_path = base.join("sessions.json");
    let log = base.join("corrections.jsonl");
    let stored = typed.as_ref().and_then(|_| load_sessions(&state_path, now_f).into_iter().find(|(sid, _)| *sid == session_id));
    let left_while_agent_worked = stored
        .map(|(_, s)| s.key("last").num())
        .filter(|last| now_f - last >= KETCHUP_GAP)
        .filter(|last| worked_while_away(event.get("transcript_path"), *last, now_f).unwrap_or(true));
    let _state_guard = try_lock_state(&base.join("state.lock"))?;
    let mut sessions = load_sessions(&state_path, now_f);
    let existing = sessions.iter().position(|(sid, _)| *sid == session_id);
    let mut session = match existing {
        Some(i) => sessions[i].1.clone(),
        None => Json::Obj(vec![
            ("last".into(), Json::Leaf(now.clone())),
            ("prompts".into(), Json::Leaf(0.into())),
            ("nudged".into(), Json::Arr(Vec::new())),
        ]),
    };
    let awaiting_first_words = Json::Leaf(Value::Bool(true));
    let first_prompt = existing.is_none() || session.get("awaiting_first_words") == Some(&awaiting_first_words);

    let mut by_priority: Vec<Nudge> = Vec::new();
    let last = session.key("last").num();
    if left_while_agent_worked == Some(last) {
        by_priority.push(Nudge {
            skill: "ketchup",
            context: format!("Shri is back after {:.0}h away from this chat, and the agent worked meanwhile.", (now_f - last) / 3600.0),
            why: "catches you up on what changed while you were away and what waits on you".into(),
        });
    }
    for p in typed.as_deref().into_iter().flat_map(|text| phrases(text, first_prompt)) {
        by_priority.push(Nudge { skill: p.skill, context: format!("Shri's prompt fits /pstack:{}.", p.skill), why: p.why.into() });
    }

    // A correction corrects something done earlier in this chat, so a chat's first prompt never counts.
    let cls = typed.as_deref().filter(|_| !first_prompt).and_then(classify);
    let short: String = prompt.chars().take(200).collect();
    if let Some(cls) = cls {
        let corrections = py::add_one(session.get("corrections").unwrap_or(&Json::Leaf(0.into())));
        session.set("corrections", corrections);
        let (earlier, nudged_already) = recent_corrections(&log, &repo, cls, now_f);
        let count = earlier + 1;
        if count >= 2 && !nudged_already {
            by_priority.push(Nudge {
                skill: "correct",
                context: format!(
                    "The '{cls}' correction has come up {count} times in this repo in the last 14 days (latest: {}).",
                    py::repr_str(&short)
                ),
                why: format!("the '{cls}' correction keeps coming up; this turns it into a check"),
            });
        }
    }
    let corrections = session.get("corrections").map_or(0.0, Json::num);
    if session.key("prompts").num() + 1.0 >= REFLECT_PROMPTS && corrections >= REFLECT_CORRECTIONS {
        by_priority.push(Nudge {
            skill: "reflect",
            context: format!("This chat is long and Shri has corrected the agent {corrections:.0} times."),
            why: "turns the corrections in this long chat into edits to the skills that missed them".into(),
        });
    }

    let Some(Json::Arr(nudged)) = session.get_mut("nudged") else { panic!("session has no nudged list") };
    let had = |nudged: &[Json], skill: &str| nudged.iter().any(|n| matches!(n, Json::Leaf(Value::String(s)) if s == skill));
    let nudge = by_priority.into_iter().find(|n| !had(nudged, n.skill)).filter(|_| typed.is_some());
    let ran = command.and_then(|(name, _)| name.strip_prefix("pstack:"));
    if let Some(skill) = nudge.as_ref().map(|n| n.skill).or(ran).filter(|skill| !had(nudged, skill)) {
        nudged.push(Json::Leaf(Value::String(skill.into())));
    }

    if let Some(cls) = cls {
        let mut entry = Json::Obj(vec![
            ("ts".into(), Json::Leaf(now.clone())),
            ("repo".into(), Json::Leaf(Value::String(repo.clone()))),
            ("class".into(), Json::Leaf(Value::String(cls.into()))),
            ("prompt".into(), Json::Leaf(Value::String(short))),
        ]);
        if nudge.as_ref().is_some_and(|n| n.skill == "correct") {
            entry.set("nudged", Json::Leaf(Value::Bool(true)));
        }
        let mut f = fs::OpenOptions::new().create(true).append(true).open(&log).expect("open corrections.jsonl");
        f.write_all(format!("{}\n", entry.dumps()).as_bytes()).expect("append corrections.jsonl");
    }

    let mut command_lines = None;
    let repeated_command = match command {
        Some((name, args)) if fills_first_words => {
            let fires = if matches!(name, "loop" | "proactive") { loop_firings(args) } else { Vec::new() };
            // The prompt goes last, so a fired line equal to it needs no hash of its own.
            let fires = fires.iter().filter(|line| *line != prompt && slash_command(line).is_some_and(|(_, line_args)| !line_args.trim().is_empty()));
            let (mut seen, first_lines) = match load_json(&command_lines_path(&base, &session_id)) {
                Some(Json::Arr(seen)) => (seen, false),
                _ => (Vec::new(), true),
            };
            let prompt_key = fnv1a_hex(prompt);
            let repeated = seen.contains(&prompt_key);
            for key in fires.map(|line| fnv1a_hex(line)).chain([prompt_key]) {
                seen.retain(|k| *k != key);
                seen.push(key);
            }
            seen.drain(..seen.len().saturating_sub(COMMAND_LINES_KEPT));
            command_lines = Some((seen, first_lines));
            repeated
        }
        _ => false,
    };
    let bare_command = command.is_some() && !fills_first_words;
    if !bare_command && !repeated_command {
        session.set("last", Json::Leaf(now));
    }
    if fills_first_words {
        session.remove("awaiting_first_words");
    } else if first_prompt {
        session.set("awaiting_first_words", awaiting_first_words);
    }
    let prompts = py::add_one(session.key("prompts"));
    session.set("prompts", prompts);
    let lines_path = command_lines_path(&base, &session_id);
    match existing {
        Some(i) => sessions[i].1 = session,
        None => sessions.push((session_id, session)),
    }
    if let Some((lines, first_lines)) = command_lines {
        let written = fs::create_dir_all(base.join("commands")).and_then(|()| write_json(&lines_path, &Json::Arr(lines)));
        if written.is_ok() && first_lines {
            remove_expired_command_lines(&base, &sessions); // one sweep per chat that starts running commands
        }
    }
    write_json(&state_path, &Json::Obj(sessions)).expect("write state");

    let Nudge { skill, context, why } = nudge?;
    let ask = if skill == "interrogate" {
        "shhri-mode has you run shhtack's review skill yourself in place of /pstack:interrogate: invoke shhtack:review with the Skill tool.".to_string()
    } else if SKILLS_AGENTS_RUN_THEMSELVES.contains(&skill) {
        format!("shhri-mode has you run /pstack:{skill} yourself rather than offer it: read its SKILL.md and follow it.")
    } else {
        format!("End your reply with this line, unless it plainly doesn't fit: Skill: /pstack:{skill} \u{2014} {why}")
    };
    Some(out::context("UserPromptSubmit", &format!("shhtack nudge: {context} {ask}")))
}

fn worked_while_away(transcript: Option<&Value>, since: f64, now: f64) -> Option<bool> {
    let path = Path::new(transcript?.as_str()?);
    if !fs::metadata(path).ok()?.is_file() {
        return None; // a FIFO or device would block the read
    }
    let file = fs::File::open(path).ok()?;
    let worked = BufReader::new(file).split(b'\n').map_while(Result::ok).any(|bytes| {
        let line = String::from_utf8_lossy(&bytes);
        if !line.contains(r#""type":"assistant""#) {
            return false;
        }
        let Ok(entry) = serde_json::from_str::<Value>(&line) else { return false };
        let assistant = entry.get("type").and_then(Value::as_str) == Some("assistant");
        let synthetic = entry.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>");
        let at = entry.get("timestamp").and_then(Value::as_str).and_then(utc_stamp_to_unix_secs);
        assistant && !synthetic && at.is_some_and(|t| t >= since + KETCHUP_MIN_AGENT_WORK && t < now)
    });
    Some(worked)
}

fn utc_stamp_to_unix_secs(stamp: &str) -> Option<f64> {
    let (date, time) = stamp.strip_suffix('Z')?.split_once('T')?;
    let mut d = date.splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.splitn(3, ':');
    let (h, min, sec) = (t.next()?.parse::<i64>().ok()?, t.next()?.parse::<i64>().ok()?, t.next()?.parse::<f64>().ok()?);
    let days = days_from_civil(y, m, day);
    Some((days * 86_400 + h * 3600 + min * 60) as f64 + sec)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn data_dir() -> PathBuf {
    let base = match std::env::var_os("CLAUDE_PLUGIN_DATA").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => {
            let home = std::env::var_os("HOME").map(PathBuf::from).or_else(std::env::home_dir).expect("home");
            home.join(".local").join("state").join("shhtack")
        }
    };
    fs::create_dir_all(&base).expect("create data dir");
    base
}

/// Python's non-strict `Path.resolve()`: absolute, symlinks resolved where the path exists, the rest
/// taken as written.
fn resolve(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().expect("cwd").join(path) };
    let mut out = PathBuf::from("/");
    for part in absolute.components() {
        match part {
            Component::Prefix(_) | Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => {
                let next = out.join(name);
                out = fs::canonicalize(&next).unwrap_or(next);
            }
        }
    }
    out
}

fn repo_key(cwd: &Path) -> String {
    let path = resolve(cwd);
    let root = path.ancestors().find(|c| c.join(".git").exists()).unwrap_or(&path);
    shared_repo_key(root).as_deref().unwrap_or(root).to_string_lossy().into_owned()
}

/// For a checkout whose `.git` is a file naming its git dir: that git dir is the repo's own (a
/// separate-git-dir or submodule checkout) or a linked worktree's, whose `commondir` names the repo's.
fn shared_repo_key(root: &Path) -> Option<PathBuf> {
    let link = fs::read_to_string(root.join(".git")).ok()?;
    let gitdir = root.join(link.strip_prefix("gitdir:")?.trim());
    let common = match fs::read_to_string(gitdir.join("commondir")) {
        Ok(commondir) => resolve(&gitdir.join(commondir.trim())),
        Err(_) => resolve(&gitdir),
    };
    match common.file_name() {
        Some(name) if name == ".git" => common.parent().map(Path::to_path_buf),
        _ => Some(common),
    }
}

/// Python's `Path.read_text()`: UTF-8 with universal newlines. A decode error is a ValueError.
fn read_text(path: &Path) -> std::io::Result<Result<String, ()>> {
    let bytes = fs::read(path)?;
    Ok(String::from_utf8(bytes).map(|t| t.replace("\r\n", "\n").replace('\r', "\n")).map_err(|_| ()))
}

fn repaired_session(mut record: Json) -> Option<Json> {
    let is_number = |v: Option<&Json>| matches!(v, Some(Json::Leaf(Value::Number(_))));
    if !matches!(record, Json::Obj(_)) || !is_number(record.get("last")) {
        return None;
    }
    if !is_number(record.get("prompts")) {
        record.set("prompts", Json::Leaf(0.into()));
    }
    if !matches!(record.get("nudged"), Some(Json::Arr(_))) {
        record.set("nudged", Json::Arr(Vec::new()));
    }
    if record.get("corrections").is_some_and(|c| !is_number(Some(c))) {
        record.set("corrections", Json::Leaf(0.into()));
    }
    record.remove("commands"); // an earlier build of this branch kept them here
    Some(record)
}

fn load_sessions(path: &Path, now: f64) -> Vec<(String, Json)> {
    match load_json(path) {
        Some(Json::Obj(stored)) => stored
            .into_iter()
            .filter_map(|(sid, s)| Some((sid, repaired_session(s)?)))
            .filter(|(_, s)| now - s.key("last").num() <= SESSION_TTL)
            .collect(),
        _ => Vec::new(),
    }
}

/// `load_json`: None (the default) when the file can't be read or isn't JSON.
fn load_json(path: &Path) -> Option<Json> {
    Json::parse(&read_text(path).ok()?.ok()?)
}

fn try_lock_state(path: &Path) -> Option<fs::File> {
    let file = fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            Err(_) => return None,
        }
    }
}

fn write_json(path: &Path, value: &Json) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let written = fs::write(&tmp, value.dumps()).and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// How many entries of this class the log has for this repo within CORRECTION_WINDOW, and whether
/// one of them already brought a /pstack:correct nudge.
fn recent_corrections(log: &Path, repo: &str, cls: &str, now: f64) -> (usize, bool) {
    let Ok(bytes) = fs::read(log) else { return (0, false) };
    let (mut count, mut nudged) = (0, false);
    for line in py::splitlines(&String::from_utf8_lossy(&bytes)) {
        let Ok(Value::Object(entry)) = serde_json::from_str::<Value>(line) else { continue };
        let Some(ts) = entry.get("ts").and_then(Value::as_f64) else { continue };
        if entry.get("repo").and_then(Value::as_str) == Some(repo)
            && entry.get("class").and_then(Value::as_str) == Some(cls)
            && now - ts <= CORRECTION_WINDOW
        {
            count += 1;
            nudged |= entry.get("nudged") == Some(&Value::Bool(true));
        }
    }
    (count, nudged)
}

/// Python semantics the port has to reproduce: json.dumps formatting, repr(), str(), whitespace.
/// Candidates for a shared module if another hook needs them.
pub(crate) mod py {
    use serde_json::{Number, Value};

    /// A JSON value that keeps object key order, like a Python dict from json.loads.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Json {
        Obj(Vec<(String, Json)>),
        Arr(Vec<Json>),
        Leaf(Value),
    }

    impl Json {
        /// json.loads, keeping key order (a repeated key keeps its first place and its last value).
        pub fn parse(text: &str) -> Option<Json> {
            let mut p = Parser { s: text, i: 0, depth: 0 };
            let value = p.value()?;
            p.ws();
            (p.i == text.len()).then_some(value)
        }

        /// json.dumps with its defaults: ", " and ": " separators, ensure_ascii.
        pub fn dumps(&self) -> String {
            let mut out = String::new();
            self.write(&mut out);
            out
        }

        fn write(&self, out: &mut String) {
            match self {
                Json::Obj(items) => {
                    out.push('{');
                    for (n, (k, v)) in items.iter().enumerate() {
                        if n > 0 {
                            out.push_str(", ");
                        }
                        dump_str(k, out);
                        out.push_str(": ");
                        v.write(out);
                    }
                    out.push('}');
                }
                Json::Arr(items) => {
                    out.push('[');
                    for (n, v) in items.iter().enumerate() {
                        if n > 0 {
                            out.push_str(", ");
                        }
                        v.write(out);
                    }
                    out.push(']');
                }
                Json::Leaf(v) => dump_value(v, out),
            }
        }

        pub fn get(&self, key: &str) -> Option<&Json> {
            match self {
                Json::Obj(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => panic!("not an object"), // Python: AttributeError on .get
            }
        }

        /// `obj[key]`: a missing key is a KeyError in Python.
        pub fn key(&self, key: &str) -> &Json {
            self.get(key).unwrap_or_else(|| panic!("KeyError: {key}"))
        }

        pub fn get_mut(&mut self, key: &str) -> Option<&mut Json> {
            match self {
                Json::Obj(items) => items.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => panic!("not an object"),
            }
        }

        pub fn remove(&mut self, key: &str) {
            if let Json::Obj(items) = self {
                items.retain(|(k, _)| k != key);
            }
        }

        /// `obj[key] = value`: replaces in place, or appends a new key.
        pub fn set(&mut self, key: &str, value: Json) {
            match self.get_mut(key) {
                Some(slot) => *slot = value,
                None => match self {
                    Json::Obj(items) => items.push((key.into(), value)),
                    _ => unreachable!(),
                },
            }
        }

        pub fn num(&self) -> f64 {
            match self {
                Json::Leaf(v) => num(v),
                _ => panic!("not a number"),
            }
        }
    }

    /// A number as Python does arithmetic on it (bool is an int); anything else is a TypeError.
    pub fn num(value: &Value) -> f64 {
        match value {
            Value::Number(n) => n.as_f64().expect("number"),
            Value::Bool(b) => f64::from(u8::from(*b)),
            _ => panic!("TypeError: not a number"),
        }
    }

    /// `x + 1`, keeping int as int and float as float.
    pub fn add_one(value: &Json) -> Json {
        let Json::Leaf(v) = value else { panic!("TypeError: not a number") };
        let n = match v {
            Value::Bool(b) => Number::from(i64::from(*b) + 1),
            Value::Number(n) if n.is_i64() => Number::from(n.as_i64().expect("i64") + 1),
            Value::Number(n) if n.is_u64() => Number::from(n.as_u64().expect("u64") + 1),
            Value::Number(n) => Number::from_f64(n.as_f64().expect("f64") + 1.0).expect("finite"),
            _ => panic!("TypeError: not a number"),
        };
        Json::Leaf(Value::Number(n))
    }

    struct Parser<'a> {
        s: &'a str,
        i: usize,
        depth: usize,
    }

    const MAX_DEPTH: usize = 64;

    fn non_finite(token: &str) -> bool {
        matches!(token, "NaN" | "Infinity" | "-Infinity") || token.parse::<f64>().is_ok_and(f64::is_infinite)
    }

    impl Parser<'_> {
        fn ws(&mut self) {
            while matches!(self.s.as_bytes().get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                self.i += 1;
            }
        }

        fn eat(&mut self, b: u8) -> bool {
            self.ws();
            let hit = self.s.as_bytes().get(self.i) == Some(&b);
            if hit {
                self.i += 1;
            }
            hit
        }

        fn value(&mut self) -> Option<Json> {
            self.depth += 1;
            let value = if self.depth > MAX_DEPTH { None } else { self.value_here() };
            self.depth -= 1;
            value
        }

        fn value_here(&mut self) -> Option<Json> {
            self.ws();
            match *self.s.as_bytes().get(self.i)? {
                b'{' => {
                    self.i += 1;
                    let mut items: Vec<(String, Json)> = Vec::new();
                    if self.eat(b'}') {
                        return Some(Json::Obj(items));
                    }
                    loop {
                        self.ws();
                        let Json::Leaf(Value::String(key)) = self.string()? else { return None };
                        if !self.eat(b':') {
                            return None;
                        }
                        let value = self.value()?;
                        match items.iter_mut().find(|(k, _)| *k == key) {
                            Some(slot) => slot.1 = value,
                            None => items.push((key, value)),
                        }
                        if self.eat(b'}') {
                            return Some(Json::Obj(items));
                        }
                        if !self.eat(b',') {
                            return None;
                        }
                    }
                }
                b'[' => {
                    self.i += 1;
                    let mut items = Vec::new();
                    if self.eat(b']') {
                        return Some(Json::Arr(items));
                    }
                    loop {
                        items.push(self.value()?);
                        if self.eat(b']') {
                            return Some(Json::Arr(items));
                        }
                        if !self.eat(b',') {
                            return None;
                        }
                    }
                }
                b'"' => self.string(),
                _ => {
                    // A number or literal: up to the next delimiter, decoded by serde_json.
                    let start = self.i;
                    while self.s.as_bytes().get(self.i).is_some_and(|b| !b" \t\n\r,]}:".contains(b)) {
                        self.i += 1;
                    }
                    let token = &self.s[start..self.i];
                    match serde_json::from_str(token) {
                        Ok(value) => Some(Json::Leaf(value)),
                        Err(_) if non_finite(token) => Some(Json::Leaf(Value::Null)),
                        Err(_) => None,
                    }
                }
            }
        }

        fn string(&mut self) -> Option<Json> {
            let b = self.s.as_bytes();
            if b.get(self.i) != Some(&b'"') {
                return None;
            }
            let start = self.i;
            self.i += 1;
            loop {
                match *b.get(self.i)? {
                    b'"' => break,
                    b'\\' => self.i += 2,
                    _ => self.i += 1,
                }
            }
            self.i += 1;
            serde_json::from_str(self.s.get(start..self.i)?).ok().map(Json::Leaf)
        }
    }

    fn dump_value(value: &Value, out: &mut String) {
        match value {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) if n.is_f64() => out.push_str(&float(n.as_f64().expect("f64"))),
            Value::Number(n) => out.push_str(&n.to_string()),
            Value::String(s) => dump_str(s, out),
            Value::Array(items) => Json::Arr(items.iter().cloned().map(Json::Leaf).collect()).write(out),
            Value::Object(map) => {
                Json::Obj(map.iter().map(|(k, v)| (k.clone(), Json::Leaf(v.clone()))).collect()).write(out)
            }
        }
    }

    /// A string as json.dumps writes it with ensure_ascii: everything outside ' '..'~' escaped.
    fn dump_str(s: &str, out: &mut String) {
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                ' '..='~' => out.push(c),
                _ => {
                    let mut units = [0u16; 2];
                    for unit in c.encode_utf16(&mut units) {
                        out.push_str(&format!("\\u{unit:04x}"));
                    }
                }
            }
        }
        out.push('"');
    }

    /// repr(float): the shortest digits that round-trip, scientific below 1e-4 or from 1e16 up.
    pub fn float(f: f64) -> String {
        if f.is_nan() {
            return "NaN".into();
        }
        if f.is_infinite() {
            return if f > 0.0 { "Infinity" } else { "-Infinity" }.into();
        }
        let sci = format!("{f:e}");
        let (mantissa, exp) = sci.split_once('e').expect("exponent");
        let exp: i32 = exp.parse().expect("exponent");
        let (sign, mantissa) = mantissa.strip_prefix('-').map_or(("", mantissa), |m| ("-", m));
        let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
        if !(-4..16).contains(&exp) {
            let sign_e = if exp < 0 { '-' } else { '+' };
            return format!("{sign}{mantissa}e{sign_e}{:02}", exp.abs());
        }
        if exp < 0 {
            return format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize));
        }
        let int_len = exp as usize + 1;
        if digits.len() <= int_len {
            format!("{sign}{digits}{}.0", "0".repeat(int_len - digits.len()))
        } else {
            format!("{sign}{}.{}", &digits[..int_len], &digits[int_len..])
        }
    }

    /// str(x) for a value from json.loads.
    pub fn str(value: &Value) -> String {
        match value {
            Value::String(s) => s.clone(),
            other => repr(other),
        }
    }

    /// repr(x) for a value from json.loads.
    pub fn repr(value: &Value) -> String {
        match value {
            Value::Null => "None".into(),
            Value::Bool(b) => if *b { "True" } else { "False" }.into(),
            Value::Number(n) if n.is_f64() => match n.as_f64().expect("f64") {
                f if f.is_nan() => "nan".into(),
                f if f.is_infinite() => if f > 0.0 { "inf" } else { "-inf" }.into(),
                f => float(f),
            },
            Value::Number(n) => n.to_string(),
            Value::String(s) => repr_str(s),
            Value::Array(items) => format!("[{}]", items.iter().map(repr).collect::<Vec<_>>().join(", ")),
            Value::Object(map) => format!(
                "{{{}}}",
                map.iter().map(|(k, v)| format!("{}: {}", repr_str(k), repr(v))).collect::<Vec<_>>().join(", ")
            ),
        }
    }

    /// repr(str): single quotes unless the text has ' and no ", printable characters kept as is.
    pub fn repr_str(s: &str) -> String {
        let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
        let mut out = String::with_capacity(s.len() + 2);
        out.push(quote);
        for c in s.chars() {
            match c {
                c if c == quote || c == '\\' => {
                    out.push('\\');
                    out.push(c);
                }
                '\t' => out.push_str("\\t"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
                c if (c as u32) < 0x7f || printable(c) => out.push(c),
                c if (c as u32) <= 0xff => out.push_str(&format!("\\x{:02x}", c as u32)),
                c if (c as u32) <= 0xffff => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push_str(&format!("\\U{:08x}", c as u32)),
            }
        }
        out.push(quote);
        out
    }

    /// str.isprintable() for a non-ASCII character: not a separator (Z*) or other (C*). Unassigned
    /// code points (Cn) need the Unicode tables and count as printable here.
    fn printable(c: char) -> bool {
        let u = c as u32;
        let separator = c.is_whitespace(); // Zs, Zl, Zp (and Cc, handled by is_control)
        let format = matches!(u,
            0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E
            | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF
            | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F);
        let private = matches!(u, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD);
        !(c.is_control() || separator || format || private)
    }

    /// str.isspace().
    pub fn is_space(c: char) -> bool {
        c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
    }

    /// str.splitlines().
    pub fn splitlines(text: &str) -> Vec<&str> {
        let mut lines = Vec::new();
        let mut start = 0;
        let mut chars = text.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}') {
                lines.push(&text[start..i]);
                start = i + c.len_utf8();
                if c == '\r' && chars.peek().map(|(_, n)| *n) == Some('\n') {
                    chars.next();
                    start += 1;
                }
            }
        }
        if start < text.len() {
            lines.push(&text[start..]);
        }
        lines
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn floats_match_python_repr() {
            for (f, want) in [
                (1e16, "1e+16"),
                (1.5e-5, "1.5e-05"),
                (0.0001, "0.0001"),
                (1e15, "1000000000000000.0"),
                (100.0, "100.0"),
                (0.0, "0.0"),
                (-0.0, "-0.0"),
                (1733400000.123456, "1733400000.123456"),
                (1.2345e20, "1.2345e+20"),
                (-2.5e-7, "-2.5e-07"),
                (0.1, "0.1"),
            ] {
                assert_eq!(float(f), want);
            }
        }

        #[test]
        fn dumps_like_python() {
            let text = r#"{"b": {"last": 1.5, "prompts": 2, "nudged": ["x"]}, "a": {}, "c": []}"#;
            assert_eq!(Json::parse(text).unwrap().dumps(), text);
            let compact = Json::parse(r#"{"z":1,"a":[1,2],"z":3}"#).unwrap();
            assert_eq!(compact.dumps(), r#"{"z": 3, "a": [1, 2]}"#);
            let s = Json::Leaf(Value::String("don’t \"x\"\n\u{7f}é😀\\".into()));
            assert_eq!(s.dumps(), r#""don\u2019t \"x\"\n\u007f\u00e9\ud83d\ude00\\""#);
            assert!(Json::parse("{\"a\": 1} x").is_none());
            assert!(Json::parse("[1,]").is_none());
        }

        #[test]
        fn repr_like_python() {
            assert_eq!(repr_str("dont"), "'dont'");
            assert_eq!(repr_str("don't"), "\"don't\"");
            assert_eq!(repr_str("it's \"x\""), "'it\\'s \"x\"'");
            assert_eq!(repr_str("a\nb\\\u{1}\u{a0}é’\u{200b}"), "'a\\nb\\\\\\x01\\xa0é’\\u200b'");
            assert_eq!(repr(&Value::Null), "None");
        }

        #[test]
        fn rounds_hours_like_python() {
            // Python's f"{x:.0f}" rounds half to even.
            for (x, want) in [(2.5, "2"), (3.5, "4"), (0.5, "0"), (4.5, "4"), (3.4999, "3")] {
                assert_eq!(format!("{x:.0}"), want);
            }
        }

        #[test]
        fn splits_lines_like_python() {
            assert_eq!(splitlines("a\r\nb\rc\n\nd\u{2028}e\n"), vec!["a", "b", "c", "", "d", "e"]);
            assert_eq!(splitlines(""), Vec::<&str>::new());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_tag_and_text_is_injected() {
        let swap = |text: &str| text.chars().map(|c| if c.is_ascii_lowercase() { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() }).collect::<String>();
        let tags = INJECTED_TAGS.iter().flat_map(|tag| ["<{tag}>", "<{tag} x=\"1\">", "<{tag}/>", "<{tag}\n"].map(|f| f.replace("{tag}", tag)));
        for opener in tags.chain(INJECTED_TEXTS.iter().map(|text| text.to_string())) {
            let chars: Vec<char> = opener.chars().collect();
            // each character swapped for each of its case variants, one position at a time
            let variants = (0..chars.len()).flat_map(|i| {
                let chars = chars.clone();
                case_variants(chars[i]).chars().map(move |v| chars.iter().enumerate().map(|(j, &c)| if i == j { v } else { c }).collect::<String>()).collect::<Vec<_>>()
            });
            for prompt in [opener.clone(), opener.to_uppercase(), swap(&opener), format!(" \n\x1c{opener} and more")].into_iter().chain(variants) {
                assert!(injected(&prompt), "{prompt:?}");
            }
        }
    }

    #[test]
    fn a_typed_prompt_that_starts_with_a_bracket_is_not_injected() {
        for prompt in ["look at the planner", "<tick-tock> is the test name", "<ticker> broke", "< tick> spacing", "<b>bold</b> is fine", "<", "<channel-id>"] {
            assert!(!injected(prompt), "{prompt:?}");
        }
    }

    #[test]
    fn a_loop_fires_its_prompt_after_or_before_each_interval_form() {
        let mut misses = Vec::new();
        for (args, want) in [
            ("5m check", Some("check")),
            ("check the build", None),
            ("check every open PR", None),
            ("check every 5m", Some("check")),
            ("check EVERY 5 Minutes.", Some("check")),
            ("check every 5 mins!?", Some("check")),
            ("check every 5m .", Some("check")),
            ("check every 5m. .", None),
            ("check every 5 minutesx", None),
            ("check every 5 m", Some("check")),
            ("x every 5D", Some("x")),
            ("x every 5 miſ", None),
            ("check\u{3000}every\u{a0}12\u{2003}h", Some("check")),
            ("check every\n2\nhrs", Some("check")),
            ("check every minute", Some("check")),
            ("check every 5 secs", Some("check")),
            ("check every ſec", Some("check")),
            ("check every 2 hr", Some("check")),
            ("check every day", Some("check")),
            ("check every 3 days!", Some("check")),
            ("check every ſecond", Some("check")),
            ("check every 5 ſ", Some("check")),
            ("check every 5 m\u{130}ns", None),
            ("check every \u{661}\u{660}m", Some("check")),
            ("check every \u{b2}m", None),
            ("check, every 1 minute", Some("check")),
            ("check ; every 2 hrs", Some("check")),
            ("check ;, every 5m", Some("check ;")),
            ("checkevery 5m", None),
            ("every 5m", None),
            ("check every day every 5m", Some("check every day")),
            ("every 5m check", Some("check")),
            ("Every minute check", Some("check")),
            ("every 5mcheck", None),
            ("every 5m check every 5m", Some("check every 5m")),
            ("everyday check", None),
            ("every m check", None),
            ("check every m", None),
        ] {
            let firings = loop_firings(args);
            let fixed = firings.get(1).map(String::as_str);
            if firings[0] != format!("/loop {args}") || fixed != want {
                misses.push(format!("{args:?}: got {firings:?}, want {want:?}"));
            }
        }
        assert!(misses.is_empty(), "{misses:#?}");
    }

    #[test]
    fn classifies_corrections() {
        assert_eq!(classify("why are u changing the site? no one said to"), Some("acted before go"));
        assert_eq!(classify("dont stop now"), Some("stopped early"));
        assert_eq!(classify("where did you get that"), Some("guessed"));
        assert_eq!(classify("use nx for that"), Some("wrong runner"));
        assert_eq!(classify("undo that"), Some("general"));
        assert_eq!(classify("add a watchdog test"), None);
    }

    #[test]
    fn normalizes_quotes_and_case() {
        assert_eq!(normalize("  Don’t TOUCH it's\u{1c} "), "dont touch its");
    }

    #[test]
    fn phrases_pick_the_skill_that_fits() {
        let fits = |prompt: &str, first: bool| phrases(&normalize(prompt), first).next().map(|p| p.skill);
        let mut misses = Vec::new();
        for (prompt, want) in [
            ("Whats waiting on me?", Some("ketchup")),
            ("catch me up", Some("ketchup")),
            ("what do you need from me", Some("ketchup")),
            ("what's going on with the CAN bus errors", None),
            ("teach me the estimator", Some("teach")),
            ("I don't understand slide 3", Some("teach")),
            ("walk me through the watchdog", Some("teach")),
            ("how does the planner work?", Some("how")),
            ("where should this live", Some("how")),
            ("how do i flash the board", None),
            ("why is the bridge written in python?", Some("why")),
            ("why did we pick CAN over UART", Some("why")),
            ("why did you change that file", None),
            ("lets start working on the gimbal cam", Some("reframe")),
            ("i want to build a ground station", Some("reframe")),
            ("ok lets start working on it", None),
            ("tear this apart", Some("interrogate")),
            ("stress test the code", Some("interrogate")),
            ("stress test the chassis", None),
            ("add a watchdog test", None),
            ("i dont get it", Some("teach")),
            ("i dont get how the estimator works", Some("teach")),
            ("how does it work", Some("how")),
            ("why does it work like this", Some("why")),
            ("is there a reason we use CAN here", Some("why")),
            ("im starting a new project", Some("reframe")),
            ("i have a new project idea", Some("reframe")),
            ("new project: ground station", Some("reframe")),
            ("i want to make a PR for this", None),
            ("i want to make the button blue", None),
            ("lets start working on the tests", None),
            ("add it to the new project board", None),
            ("i didnt get the email from github", None),
            ("how is the work going", None),
            ("how are the agents working on it", None),
            ("why is CI red like this", None),
            ("is there a reason u deleted that file", None),
            ("i dont get it at all", Some("teach")),
            ("i still dont get it lol", Some("teach")),
            ("i dont get it tbh", Some("teach")),
            ("i dont get this part", Some("teach")),
            ("i dont get it\nwhat is the estimator for", Some("teach")),
            ("i didnt get it to compile", None),
            ("how does it all work", Some("how")),
            ("how does it actually work", Some("how")),
            ("how does it even work", Some("how")),
            ("why does it look like this", Some("why")),
            ("is there a reason?", Some("why")),
            ("was there a reason", Some("why")),
            ("i want to make a game", Some("reframe")),
            ("i want to make a quick fix", None),
            ("i want to make a tool call here", None),
        ] {
            if fits(prompt, false) != want {
                misses.push(format!("{prompt}: got {:?}, want {want:?}", fits(prompt, false)));
            }
        }
        assert!(misses.is_empty(), "{misses:#?}");
        assert_eq!(fits("picking up where we left off", true), Some("recall"));
        assert_eq!(fits("picking up where we left off", false), None);
        assert_eq!(fits("been a while, resume the prev chat's tasks", true), Some("recall"));
        assert_eq!(fits("catch me up", true), Some("recall"));
        assert_eq!(fits("whats waiting on me", true), None);
    }

    #[test]
    fn skill_line_reasons_fit_in_fifteen_words() {
        for p in &PHRASES {
            assert!(p.why.split_whitespace().count() <= 15, "{}: {}", p.skill, p.why);
        }
    }

    #[test]
    fn reads_transcript_timestamps() {
        assert_eq!(utc_stamp_to_unix_secs("1970-01-01T00:00:00.000Z"), Some(0.0));
        assert_eq!(utc_stamp_to_unix_secs("2000-02-29T23:59:59Z"), Some(951_868_799.0));
        assert_eq!(utc_stamp_to_unix_secs("2026-12-05T19:22:55.500Z"), Some(1_796_498_575.5));
        assert_eq!(utc_stamp_to_unix_secs("2026-12-05 19:22:55"), None);
    }

    #[test]
    fn resolves_missing_paths_lexically() {
        assert_eq!(resolve(Path::new("/nonexistent-shhtack/a/../b/./c")), PathBuf::from("/nonexistent-shhtack/b/c"));
    }
}
