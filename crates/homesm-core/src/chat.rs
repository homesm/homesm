//! Chat kept in HomeSM (docs/contracts/api.md, "Chat kept in HomeSM";
//! architecture.md, "Chat" and "Inside a chat file"): a conversation
//! between the people of a home in which the home takes part. Part of the
//! core, off in every home until an administrator turns it on, and costing
//! nothing while off: a home that never turned it on has no chat file, no
//! row, no task and no timer.
//!
//! One file for each concern, so that each step adds a file:
//! - [`state`]: what chat holds in memory for each home (`Model::chat`):
//!   the home's settings, and what it holds while chat is on, `None` while
//!   it is off.
//! - [`settings`]: the home's chat settings (`chat_home` in `home.db`),
//!   `GET` and `PUT /chat`, the record of changes (`chat.changed`).
//! - [`family`]: what turning chat on writes into a new chat file: Family,
//!   its members and its first line.
//! - [`rights`]: `Rights.chat`, how it joins, and who may talk to whom.
//! - [`people`]: `GET /chat/people`.
//! - [`gate`]: what every chat route and topic asks first: a person's
//!   session, and chat on in the home.
//! - [`read`]: reading a chat file off the writer.
//! - [`idle`]: the core's minute: closing the files nothing used.
//! - [`ids`]: the ids chat makes.
//! - [`may`]: the one function that decides every chat action.
//! - [`roster`]: the home's people as conversations' members are worked
//!   out from them.
//! - [`store`]: conversations, members and the conversation's own lines in
//!   the chat file.
//! - [`held`]: what the writer holds with an open file: the counters.
//! - [`members`]: who is in each conversation, worked out after every
//!   change of people, groups and rights.
//! - [`header`]: a conversation as the API answers it.
//! - [`conversations`]: the routes of conversations and members.
//! - [`pace`]: counts of pace, in memory.
//! - [`live`]: what the steps tell the event connection, from the writer:
//!   one event on the bus for each change of a conversation, and beside
//!   it, through the installation's registry of connections and each
//!   one's short queue ([`inbox`]), a person's overview, badge, read marks
//!   and what settles alerts; [`conn`]: chat's part of one event connection
//!   (its topics, `since`, `resync`, writing marks).
//! - [`body`]: a message's parts, checked at the door, and their words for
//!   each reader; [`things`]: the home's own things a message links, by
//!   name only for who sees them; [`fold`]: the fold of words that search
//!   compares.
//! - [`message`]: a message's row, and as one reader is answered it.
//! - [`write`]: writing a message, through each home's queue of messages
//!   stored together; [`todo`]: what is still to do for one.
//! - [`change`]: editing, removing, "Remove for me", reactions, pins and
//!   buttons' answers; [`pins`], [`buttons`] and [`attach`] (where the
//!   pictures' part takes over) their parts.
//! - [`pictures`]: a message's picture: uploads read as a stream
//!   ([`form`]) and scanned for their kind, size and the data that must
//!   not be in them ([`scan`]), a camera's still that follows a message of
//!   the home, serving them, and the uploads the minute deletes.
//! - [`sync`]: order and catching up, the pages of messages.
//! - [`marks`]: read marks; [`overview`]: a person's overview, unread and
//!   mentions; [`kept`]: their counts kept with the open file, moved by each
//!   change.
//! - [`search`]: searching one's conversations.
//! - [`night`]: chat's one timer on the core's deadlines: the night's
//!   keeping times and limits, a pin's end, an erase falling due, and the
//!   installation's cap of the disk; [`erase`]: removing a message with the
//!   home's that hold its words, erasing one's own messages, and erasing
//!   the home's chat.
//! - [`save`]: saving a conversation, or all of one's own, as a ZIP file
//!   made as it streams ([`zip`]).
//! - [`gone`]: what leaving does to chat: a person removed, whose messages
//!   stay under their name or go; a home removed or a flat moved out, whose
//!   chat goes whole.
//! - [`person`]: a person's own chat settings, `/people/{id}/chat`.
//! - [`route`]: chat's routes as three entries of the API's router, each
//!   concern's table of routes, and the ids of a path.
//! - [`words`]: the few words the core says itself, in the reader's
//!   language.
//! - [`alerts`]: whom a stored message alerts, `chat_alert` to their
//!   connections, and an outside channel told without the words;
//!   [`rules`]: every place chat meets the
//!   automations, which the rules' side fills, and the message of the home
//!   it writes.
//!
//! The chat files themselves are opened by the writer (`db::Dbs::chat`),
//! with their tables in `db::CHAT_TABLES`.

use std::sync::Arc;

use axum::Router;
use axum::routing::any;

use crate::core::Core;

pub mod alerts;
pub mod attach;
pub mod body;
pub mod buttons;
pub mod change;
pub mod conn;
pub mod conversations;
pub mod erase;
pub mod events;
pub mod family;
pub mod fold;
pub mod form;
pub mod gate;
pub mod gone;
pub mod header;
pub mod held;
pub mod idle;
pub mod ids;
pub mod inbox;
pub mod kept;
pub mod live;
pub mod marks;
pub mod may;
pub mod members;
pub mod message;
pub mod night;
pub mod overview;
pub mod pace;
pub mod people;
pub mod person;
pub mod pictures;
pub mod pins;
pub mod read;
pub mod rights;
pub mod roster;
pub mod route;
pub mod rules;
pub mod save;
pub mod scan;
pub mod search;
pub mod settings;
pub mod state;
pub mod store;
pub mod sync;
pub mod things;
pub mod todo;
pub mod words;
pub mod write;
pub mod zip;

pub use state::Chat;

/// How long a chat file stays open with nothing reading or writing it: an
/// open subscription is not a use (architecture.md, "Inside a chat file").
pub const IDLE_MS: i64 = 5 * homesm_base::time::MINUTE;

/// Every route of chat, by concern: each concern adds its own table
/// ([`route::Route`]).
pub const ROUTES: route::Tables = &[
    settings::ROUTES,
    people::ROUTES,
    person::ROUTES,
    conversations::ROUTES,
    write::ROUTES,
    change::ROUTES,
    marks::ROUTES,
    search::ROUTES,
    pictures::ROUTES,
    erase::ROUTES,
    save::ROUTES,
];

/// Chat's three entries in the API's router, which [`route::dispatch`]
/// answers from [`ROUTES`].
pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/chat", any(route::entry))
        .route("/chat/{*rest}", any(route::entry))
        .route("/people/{id}/chat", any(route::entry))
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_budget;
#[cfg(test)]
mod tests_conversations;
#[cfg(test)]
mod tests_erase;
#[cfg(test)]
mod tests_join;
#[cfg(test)]
mod tests_keep;
#[cfg(test)]
mod tests_live;
#[cfg(test)]
mod tests_may;
#[cfg(test)]
mod tests_messages;
#[cfg(test)]
mod tests_night;
#[cfg(test)]
mod tests_person;
#[cfg(test)]
mod tests_pictures;
#[cfg(test)]
mod tests_rights;
#[cfg(test)]
mod tests_rules;
#[cfg(test)]
mod tests_things;
