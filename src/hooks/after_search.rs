//! PostToolUse (WebSearch): a search result is a lead, not a source. Agents cite result links and
//! snippet figures without opening the page; the mode says not to, but this reminder lands at the
//! moment it matters. Ported from arc-monorepo's tools/agents/after-search.mjs, where the rule alone
//! passed 2 of 5 eval runs and the rule plus this reminder passed 6 of 6.

use serde_json::Value;

use crate::out;

pub const REMINDER: &str = "These are search results, not sources. Before you cite a link or a figure from them, open the page (WebFetch) and check it says that. Cite only pages you opened. If none of them gives the fact, say so and give no figure.";

pub fn run(_event: &Value) -> Option<Value> {
    Some(out::context("PostToolUse", REMINDER))
}
