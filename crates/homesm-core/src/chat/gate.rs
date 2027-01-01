//! What every chat route and topic asks first (docs/contracts/api.md, "Chat
//! kept in HomeSM"): a person's session, never a token of the kinds `tool`,
//! `ai_assistant` or `home_link`; chat on in the request's home, and
//! never in a demo whose home was not made from a story. The access check every request passes (hours,
//! the home network only, an ended session) is behind it already.

use crate::api::{ApiError, Principal};
use crate::core::{Core, lock};

use super::rights::{self, Chat};

/// A person's session: a signed-in browser or the phone app.
pub fn session(p: &Principal) -> Result<(), ApiError> {
    if p.is_person() {
        Ok(())
    } else {
        Err(ApiError::forbidden("chat takes a person's session, not a token"))
    }
}

/// Chat is on in the request's home; off in a demo without chat whatever is
/// stored.
pub fn on(core: &Core, p: &Principal) -> Result<(), ApiError> {
    if core.demo_without_chat() || !lock(&core.model).chat.on(&p.home) {
        return Err(ApiError::chat_off());
    }
    Ok(())
}

/// `Session.chat`: chat is on in the home and the person's chat there is
/// not `none`; never in a demo without chat.
pub fn has_chat(core: &Core, m: &crate::model::Model, home: &str, person: &str) -> bool {
    !core.demo_without_chat() && m.chat.on(home) && rights::of(m, home, person).has_chat()
}

/// A person's session, chat on, and the asker's chat in the home, which is
/// not `none`.
pub fn person(core: &Core, p: &Principal) -> Result<Chat, ApiError> {
    session(p)?;
    on(core, p)?;
    let c = rights::of(&lock(&core.model), &p.home, &p.person);
    if !c.has_chat() {
        return Err(ApiError::forbidden("you have no chat in this home"));
    }
    Ok(c)
}
