//! Every limit of Remote Link, in one place. The protocol's own limits
//! (a control message's size, the pauses before connecting again, the
//! token's lifetime, how often the account service is asked) are the named
//! constants of `homesm-remote-link-proto`; these are the home's own.
//!
//! Memory. What the link holds grows with the visitors' connections open at
//! once: each has a TLS session (two buffers of up to 16 KiB while data
//! moves) and a yamux stream, whose window lets a relay send up to 256 KiB
//! that the home has not read yet. [`MAX_VISITORS`] bounds them. How long a
//! connection that sends nothing keeps its place is the core's (its
//! `remote_link.rs`: the first request, the next ones, a request's body). The target
//! of 3 MiB of the link's own memory on an SMHUB is not measured here.

use std::time::Duration;

/// The time a server has to accept a connection and finish TLS: the account
/// service, a certificate authority, a relay.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The time a call to the account service may take, the held wait apart.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// What a held wait may take beyond the time the service said it holds it.
pub const WAIT_MARGIN: Duration = Duration::from_secs(10);
/// The largest answer of the account service that is read: the signed list
/// of keys is the largest (the protocol's `api::MAX_ANSWER`).
pub const MAX_ANSWER: usize = homesm_remote_link_proto::api::MAX_ANSWER;
/// The time one request to a certificate authority may take.
pub const ACME_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest answer of a certificate authority that is read (a chain).
pub const MAX_ACME_ANSWER: usize = 256 * 1024;

/// The time a relay has to answer `hello`.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Visitors' connections open at one time, over all tunnels together. A
/// stream beyond them is closed at once.
pub const MAX_VISITORS: usize = 64;
/// Of them, the connections open at one time from one address as the relay
/// names it (an IPv4 address, or the first 64 bits of an IPv6 address): a
/// few browsers behind one address, each with its six connections. One
/// beyond them is closed, so one address never holds every place.
pub const MAX_FROM_ONE_ADDRESS: usize = 24;
/// Visitors' connections that are being started at one time: their `stream`
/// line read and their TLS handshake made. One beyond them is closed.
pub const MAX_STARTING: usize = 16;
/// The time a visitor's connection has to send its `stream` line and finish
/// its TLS handshake.
pub const VISITOR_START: Duration = Duration::from_secs(10);
/// Streams a relay opened that the tunnel has not taken yet (yamux's accept
/// backlog); one beyond them is reset.
pub const STREAM_BACKLOG: usize = 16;
/// TLS sessions of visitors kept for resumption.
pub const TLS_SESSIONS: usize = 32;
/// A tunnel that stayed open this long starts its pauses from the first
/// again when it is lost; a shorter one goes on doubling, so that two
/// machines that take a name from each other do not do so every second.
pub const STEADY_AFTER: Duration = Duration::from_secs(60);
/// The pause before a relay that speaks none of this program's versions is
/// asked again, unless it names one: only a new HomeSM or a new relay
/// changes its answer.
pub const VERSION_PAUSE: Duration = Duration::from_secs(3600);
/// What a tunnel may tell the link and the link has not handled yet.
pub const EVENTS: usize = 64;
/// What the core may ask of the link and the link has not handled yet.
pub const COMMANDS: usize = 16;

/// The first pause after a token renewal that failed; it doubles to
/// [`RENEWAL_MAX_RETRY`]. A renewal has failed when the account service was
/// not reached, answered an error, or answered a token the home does not
/// accept. Whatever the cause and whatever pause the service names, the
/// account service is never asked for a token sooner than the protocol's
/// minute (`ASK_AGAIN_S`) after it was last asked. A relay that refuses the
/// home's token makes the home ask for a fresh one after that minute; while
/// no tunnel opens, every such ask doubles the wait after the last call, up
/// to [`RENEWAL_MAX_RETRY`]. A person who opens the Remote Link page ends a pause
/// of the home's own, never a wait the account service named
/// (`retry_after_s`: not before this many seconds). Without such a wait the
/// service is asked at once, or, less than that minute after the last call,
/// once when the minute is over, whether the home can connect with what it
/// holds or not. While a wait stands that the service named with its last
/// answer to the call for a token or for the home's services, the call a
/// look brings is made when the wait and the minute are both over. One
/// call is planned, however many look, and none when nobody looks. A look's
/// call asks for the token first; when that answer names a wait, the
/// home's services are not asked for after it, and the look stays kept for
/// the call at the end of the wait. Turning the link on keeps such a wait
/// as a look does; a relay's ask for a fresh token does not. A wait the
/// service names counts up to [`RENEWAL_MAX_RETRY`], for the next renewal
/// and for a look alike, and stands until the service's next answer to the
/// same call: an answer that is not the contract's ends none.
pub const RENEWAL_FIRST_RETRY: Duration = Duration::from_secs(5 * 60);
pub const RENEWAL_MAX_RETRY: Duration = Duration::from_secs(6 * 3600);
/// The first pause after a failed call while a link code is open; it doubles
/// to a minute.
pub const WAIT_FIRST_RETRY: Duration = Duration::from_secs(1);
pub const WAIT_MAX_RETRY: Duration = Duration::from_secs(60);

/// A certificate is ordered again this long before it expires: the
/// protocol's 30 days.
pub const RENEW_BEFORE: Duration =
    Duration::from_secs(homesm_remote_link_proto::api::CERTIFICATE_RENEWAL_BEFORE_S);
/// How long an order may take to become ready, and its certificate to be
/// issued, each: the authority is asked as RFC 8555 has it, after the pauses
/// it names, only while an order is open.
pub const ORDER_WAIT: Duration = Duration::from_secs(120);
/// The first pause after an order that failed; it doubles to
/// [`ORDER_MAX_RETRY`]. Three failed orders in the first hour and a quarter
/// stay under Let's Encrypt's five failed validations an hour for a name.
pub const ORDER_FIRST_RETRY: Duration = Duration::from_secs(15 * 60);
pub const ORDER_MAX_RETRY: Duration = Duration::from_secs(24 * 3600);
/// The pause after an authority said its limit is reached, at least.
pub const ORDER_LIMITED_RETRY: Duration = Duration::from_secs(3600);
/// Failed orders in a row at one authority before the other one is asked.
pub const ORDERS_BEFORE_FALLBACK: u32 = 2;
/// Accounts at certificate authorities that are kept: the first authority's
/// and the fallback's.
pub const MAX_ACME_ACCOUNTS: usize = 2;

/// The bytes the home counted are written down at most this often while
/// visitors come and go.
pub const USAGE_SAVE_EVERY: Duration = Duration::from_secs(10 * 60);
