//! Checking the step `web_request`: the service is one part with
//! `web_request` (or a recipe's blank of one), every value in its address,
//! headers and body checks, its own text fits their limits, and the run
//! waits at most a command's longest timeout.

use super::{Ck, MAX_COMMAND_TIMEOUT_MS, Scope, idx, ptr};
use crate::ProblemCode;
use crate::doc::{BlankType, Dur, Header, Target, TextPart};

/// The capability a web service's part has, its command, and what the
/// command's result carries.
pub(crate) const WEB_REQUEST: &str = "web_request";
pub(crate) const REQUEST: &str = "request";
pub(crate) const BODY: &str = "body";
/// The longest address after the service's own, and the longest body, in
/// characters, with their values filled in.
pub const MAX_PATH: usize = 1000;
pub const MAX_BODY: usize = 8000;

impl Ck<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn web_request(
        &mut self,
        service: &Target,
        path: Option<&[TextPart]>,
        headers: &[Header],
        body: Option<&[TextPart]>,
        timeout: Option<&Dur>,
        at: &str,
        scope: Scope,
    ) {
        let pa = ptr(at, "service");
        match service {
            Target::Blank { blank } => {
                if let Some(def) = self.blank_use(blank, &pa, &[BlankType::Part])
                    && let Some(c) = def.capability.as_deref().filter(|c| *c != WEB_REQUEST)
                {
                    self.prob(
                        pa,
                        ProblemCode::WrongType,
                        format!("the blank {blank} offers parts with {c}, but the step sends a web request"),
                    );
                }
            }
            _ => {
                self.target(service, &pa, Some(WEB_REQUEST), scope, ProblemCode::WrongType);
            }
        }
        let mut parts = |list: &[TextPart], at: String, max: usize, what: &str| {
            let mut chars = 0;
            for (i, tp) in list.iter().enumerate() {
                match tp {
                    TextPart::Expr { expr } => {
                        self.root(expr, &ptr(&idx(&at, i), "expr"), scope);
                    }
                    TextPart::Text { text } => chars += text.chars().count(),
                }
            }
            if chars > max {
                self.prob(
                    at,
                    ProblemCode::Limit,
                    format!("the {what} is {chars} characters long without its values, at most {max}"),
                );
            }
        };
        if let Some(p) = path {
            parts(p, ptr(at, "path"), MAX_PATH, "address");
        }
        if let Some(b) = body {
            parts(b, ptr(at, "body"), MAX_BODY, "body");
        }
        for (i, h) in headers.iter().enumerate() {
            parts(
                &h.value,
                ptr(&idx(&ptr(at, "headers"), i), "value"),
                500,
                "header",
            );
        }
        self.duration_field(timeout, &ptr(at, "timeout"), MAX_COMMAND_TIMEOUT_MS);
    }
}
