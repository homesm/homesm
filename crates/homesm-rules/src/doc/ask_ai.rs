//! Reading the step `ask_ai`: the AI model asked (a device's part, or a
//! recipe's blank), the question as text with values in it, at most how
//! many words the answer may have, the text variable it goes into, how long
//! the run waits, and the steps for when no answer comes.

use super::{Do, Obj, Ps, Target, flip, is_var, ptr};

/// The fields of the step besides those every step has.
pub(super) const FIELDS: &[&str] = &["ai", "prompt", "max_words", "tools", "into", "timeout", "failed"];

/// The most words an answer may be asked for.
pub const MAX_WORDS: u64 = 300;
/// MCP servers one question may use.
pub const MAX_TOOLS: usize = 4;

fn is_device(s: &str) -> bool {
    s.strip_prefix("d_").is_some_and(|r| {
        (1..=62).contains(&r.len())
            && r.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

impl Ps {
    pub(super) fn ask_ai(&mut self, m: &Obj, at: &str, depth: u32) -> Option<Do> {
        let ai = self.req(m, at, "ai").and_then(|x| {
            let at = ptr(at, "ai");
            match self.target(x, &at)? {
                t @ (Target::Part { .. } | Target::Blank { .. }) => Some(t),
                _ => {
                    self.bad(
                        at,
                        "an AI model is one device's part, not a group or the part that fired",
                    );
                    None
                }
            }
        });
        let prompt = self
            .req(m, at, "prompt")
            .and_then(|x| self.text_parts(x, &ptr(at, "prompt")));
        let max_words = self.opt_int(m, at, "max_words", 1, MAX_WORDS);
        let mut tools = Vec::new();
        let mut tools_ok = true;
        if let Some(v) = m.get("tools") {
            let at = ptr(at, "tools");
            match v.as_array() {
                Some(list) if list.len() <= MAX_TOOLS => {
                    for x in list {
                        match x.as_str() {
                            Some(d) if is_device(d) && !tools.iter().any(|t| t == d) => {
                                tools.push(d.to_owned())
                            }
                            _ => {
                                self.bad(at.clone(), "MCP servers by their device ids, each once");
                                tools_ok = false;
                            }
                        }
                    }
                }
                _ => {
                    self.bad(
                        at,
                        format!("a list of at most {MAX_TOOLS} MCP servers by their device ids"),
                    );
                    tools_ok = false;
                }
            }
        }
        let into = self.req_pat(m, at, "into", is_var, "a variable name");
        let timeout = self.opt_dur(m, at, "timeout");
        let failed = m
            .get("failed")
            .map(|x| self.steps(x, &ptr(at, "failed"), depth + 1));
        if m.contains_key("max_words") && max_words.is_none() || !tools_ok {
            return None;
        }
        Some(Do::AskAi {
            ai: ai?,
            prompt: prompt?,
            max_words,
            tools,
            into: into?,
            timeout: timeout?,
            failed: flip(failed)?,
        })
    }
}
