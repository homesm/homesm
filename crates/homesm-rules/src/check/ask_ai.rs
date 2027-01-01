//! Checking the step `ask_ai`: the AI model is one part with
//! `language_model` (or a recipe's blank of one), every value in the
//! question checks, its own text fits the question's limit, the run waits
//! at most a command's longest timeout, and the answer goes into a text
//! variable (made by the step, or declared as text).

use super::{Ck, MAX_COMMAND_TIMEOUT_MS, Scope, idx, ptr};
use crate::ProblemCode;
use crate::doc::{BlankType, Dur, Target, TextPart};

/// The capability an AI model's part has.
pub(crate) const LANGUAGE_MODEL: &str = "language_model";
/// Its command, and what that command's result carries.
pub(crate) const ASK: &str = "ask";
pub(crate) const ANSWER: &str = "answer";
/// The capability of an MCP server's part, whose tools a question may use.
pub(crate) const MCP_TOOLS: &str = "mcp_tools";
/// The longest question, in characters, with its values filled in.
pub const MAX_PROMPT: usize = 4000;

impl Ck<'_> {
    pub(super) fn ask_ai(
        &mut self,
        ai: &Target,
        prompt: &[TextPart],
        tools: &[String],
        timeout: Option<&Dur>,
        at: &str,
        scope: Scope,
    ) {
        let pt = ptr(at, "tools");
        if self.portable && !tools.is_empty() {
            self.prob(
                pt.clone(),
                ProblemCode::WrongType,
                "a recipe names no MCP servers: the home that uses it adds them to its own rule",
            );
        } else if !self.portable {
            for (i, d) in tools.iter().enumerate() {
                let has = self
                    .home
                    .device(d)
                    .map(|x| x.parts.iter().any(|p| p.capability(MCP_TOOLS).is_some()));
                match has {
                    None => self.prob(
                        idx(&pt, i),
                        ProblemCode::UnknownId,
                        format!("there is no device {d}"),
                    ),
                    Some(false) => self.prob(
                        idx(&pt, i),
                        ProblemCode::WrongType,
                        format!("{d} is not an MCP server: it has no {MCP_TOOLS}"),
                    ),
                    Some(true) => {}
                }
            }
        }
        let pa = ptr(at, "ai");
        match ai {
            Target::Blank { blank } => {
                if let Some(def) = self.blank_use(blank, &pa, &[BlankType::Part])
                    && let Some(c) = def.capability.as_deref().filter(|c| *c != LANGUAGE_MODEL)
                {
                    self.prob(
                        pa,
                        ProblemCode::WrongType,
                        format!("the blank {blank} offers parts with {c}, but the step asks an AI model"),
                    );
                }
            }
            // A group or the part that fired is refused as the step is read.
            _ => {
                self.target(ai, &pa, Some(LANGUAGE_MODEL), scope, ProblemCode::WrongType);
            }
        }
        let mut chars = 0;
        for (i, tp) in prompt.iter().enumerate() {
            match tp {
                TextPart::Expr { expr } => {
                    self.root(expr, &ptr(&idx(&ptr(at, "prompt"), i), "expr"), scope);
                }
                TextPart::Text { text } => chars += text.chars().count(),
            }
        }
        if chars > MAX_PROMPT {
            self.prob(
                ptr(at, "prompt"),
                ProblemCode::Limit,
                format!("the question is {chars} characters long without its values, at most {MAX_PROMPT}"),
            );
        }
        self.duration_field(timeout, &ptr(at, "timeout"), MAX_COMMAND_TIMEOUT_MS);
    }
}
