//! The inside layer: the preface line, then the Noise handshake
//! `Noise_NNpsk0_25519_ChaChaPoly_SHA512` with the phone as the initiator,
//! then [`Framed`].
//!
//! 1. The phone sends one line of JSON in the TLS connection ([`Preface`]):
//!    `{"link":1,"phone":"<id>","gen":<number>}` for a paired phone,
//!    `{"link":1,"pair":"<the code's p>"}` when pairing; at most
//!    [`MAX_PREFACE`] bytes with its line feed. The home answers nothing to
//!    one it does not know and closes.
//! 2. Each handshake message is sent as a two-byte big-endian length and
//!    the message, as the transport messages are. The phone's first
//!    message carries no payload (48 bytes: its ephemeral key and the
//!    tag), and neither does the home's answer.
//! 3. The prologue is [`crate::prologue`]: `homesm-link-v1` or
//!    `homesm-link-pair-v1`, a line feed, the TLS connection's exporter
//!    value. A connection whose TLS was ended by someone in the middle has
//!    another exporter value on each side, so its first message fails.
//!
//! On a pairing connection two lines of JSON follow inside, one each way
//! ([`Hello`], then [`Welcome`]), each at most [`MAX_PAIRING_LINE`] bytes.

use homesm_noise::{DH_LEN, Hash, Initiator, Responder, TAG_LEN};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::framed::Framed;
use crate::{Error, Secret};

/// The inside layer's hash.
pub const HASH: Hash = Hash::Sha512;
/// The version the preface names.
pub const VERSION: u64 = 1;
/// The longest preface line, with its line feed.
pub const MAX_PREFACE: usize = 256;
/// The longest line of pairing, with its line feed.
pub const MAX_PAIRING_LINE: usize = 1024;
/// The longest name and model a phone gives, in characters.
pub const MAX_NAME: usize = 64;
/// A handshake message without payload: an ephemeral key and a tag.
const HANDSHAKE_LEN: usize = DH_LEN + TAG_LEN;

/// What the first line names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preface {
    /// A paired phone and the generation of its secret it uses.
    Phone { id: String, generation: u64 },
    /// A phone that pairs with a code: the code's `p`.
    Pair { code: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrefaceLine {
    link: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<String>,
    #[serde(rename = "gen", skip_serializing_if = "Option::is_none")]
    generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pair: Option<String>,
}

impl Preface {
    /// Whether this is a pairing connection.
    pub fn pairing(&self) -> bool {
        matches!(self, Preface::Pair { .. })
    }

    /// The line, with its line feed.
    pub fn to_line(&self) -> Vec<u8> {
        let line = match self {
            Preface::Phone { id, generation } => PrefaceLine {
                link: VERSION,
                phone: Some(id.clone()),
                generation: Some(*generation),
                pair: None,
            },
            Preface::Pair { code } => PrefaceLine {
                link: VERSION,
                phone: None,
                generation: None,
                pair: Some(code.clone()),
            },
        };
        let mut v = serde_json::to_vec(&line).unwrap_or_default();
        v.push(b'\n');
        v
    }

    /// Reads a line (without its line feed).
    pub fn parse(line: &[u8]) -> Result<Preface, Error> {
        let bad = |why: &str| Error::Preface(why.to_owned());
        let p: PrefaceLine = serde_json::from_slice(line).map_err(|_| bad("not the link's JSON"))?;
        if p.link != VERSION {
            return Err(bad("another version of the link"));
        }
        match (p.phone, p.generation, p.pair) {
            (Some(id), Some(generation), None) if crate::code::valid_id(&id) => {
                Ok(Preface::Phone { id, generation })
            }
            (None, None, Some(code)) if crate::code::valid_id(&code) => Ok(Preface::Pair { code }),
            _ => Err(bad("names neither a phone with its generation nor a code")),
        }
    }
}

/// Reads one line of at most `max` bytes, with its line feed, a byte at a
/// time so that nothing after it is taken: the line without its line feed.
async fn read_line<S: AsyncRead + Unpin>(s: &mut S, max: usize) -> Result<Vec<u8>, Error> {
    let mut line = Vec::with_capacity(64);
    loop {
        let b = s.read_u8().await.map_err(|e| Error::Io(e.to_string()))?;
        if b == b'\n' {
            return Ok(line);
        }
        line.push(b);
        if line.len() >= max {
            return Err(Error::Preface("a line longer than the link allows".into()));
        }
    }
}

/// The home reads the preface line.
///
/// # Errors
/// No line, a line too long, or one that is not a preface.
pub async fn read_preface<S: AsyncRead + Unpin>(s: &mut S) -> Result<Preface, Error> {
    let line = read_line(s, MAX_PREFACE).await?;
    Preface::parse(&line)
}

async fn read_handshake<S: AsyncRead + Unpin>(s: &mut S) -> Result<Vec<u8>, Error> {
    let len = usize::from(s.read_u16().await.map_err(|e| Error::Io(e.to_string()))?);
    if len != HANDSHAKE_LEN {
        return Err(Error::Framing(format!(
            "a handshake message of {len} bytes, not {HANDSHAKE_LEN}"
        )));
    }
    let mut msg = vec![0u8; len];
    s.read_exact(&mut msg)
        .await
        .map_err(|e| Error::Io(e.to_string()))?;
    Ok(msg)
}

async fn write_handshake<S: AsyncWrite + Unpin>(s: &mut S, msg: &[u8]) -> Result<(), Error> {
    let len = u16::try_from(msg.len()).map_err(|_| Error::Framing("a message too long".into()))?;
    let mut out = len.to_be_bytes().to_vec();
    out.extend_from_slice(msg);
    s.write_all(&out).await?;
    s.flush().await?;
    Ok(())
}

fn ephemeral() -> Result<[u8; 32], Error> {
    let mut e = [0u8; 32];
    getrandom::fill(&mut e).map_err(|_| Error::Random)?;
    Ok(e)
}

/// The home's side of the handshake, after the preface: reads the phone's
/// first message, answers, and gives the connection inside. A first
/// message that does not decrypt (another key, another prologue) is
/// [`Error::Inside`]: the caller counts it as a failed attempt.
///
/// # Errors
/// The handshake failed or the connection broke.
pub async fn respond<S: AsyncRead + AsyncWrite + Unpin>(
    mut s: S,
    key: &Secret,
    prologue: &[u8],
) -> Result<Framed<S>, Error> {
    let m1 = read_handshake(&mut s).await?;
    let mut responder = Responder::new(HASH, key.expose(), prologue, ephemeral()?);
    let payload = responder.read_message(&m1).map_err(|_| Error::Inside)?;
    if !payload.is_empty() {
        return Err(Error::Framing("the first message carries a payload".into()));
    }
    let (m2, transport) = responder.write_message(&[]).map_err(|_| Error::Inside)?;
    write_handshake(&mut s, &m2).await?;
    Ok(Framed::new(s, transport, Vec::new()))
}

/// The phone's side: sends the preface and the first message, reads the
/// home's answer, and gives the connection inside.
///
/// # Errors
/// The home closed (it does not know the phone or the code), the answer
/// does not decrypt, or the connection broke.
pub async fn initiate<S: AsyncRead + AsyncWrite + Unpin>(
    mut s: S,
    preface: &Preface,
    key: &Secret,
    prologue: &[u8],
) -> Result<Framed<S>, Error> {
    let mut initiator = Initiator::new(HASH, key.expose(), prologue, ephemeral()?);
    let m1 = initiator.write_message(&[]).map_err(|_| Error::Inside)?;
    let mut out = preface.to_line();
    out.extend_from_slice(&u16::try_from(m1.len()).unwrap_or(0).to_be_bytes());
    out.extend_from_slice(&m1);
    s.write_all(&out).await?;
    s.flush().await?;
    let m2 = match read_handshake(&mut s).await {
        Ok(m) => m,
        Err(Error::Io(_)) => {
            return Err(Error::Refused(
                "the home closed the link: it does not know this phone or code, or the key is not its".into(),
            ));
        }
        Err(e) => return Err(e),
    };
    let (payload, transport) = initiator.read_message(&m2).map_err(|_| Error::Inside)?;
    if !payload.is_empty() {
        return Err(Error::Framing("the answer carries a payload".into()));
    }
    Ok(Framed::new(s, transport, Vec::new()))
}

// ------------------------------------------------------------ pairing

/// What the phone says on a pairing connection: its name and model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub name: String,
    pub model: String,
}

/// The home's answer on a pairing connection, its last line: the phone's
/// id, the generation of its first secret and the addresses of its later
/// links (the code carries only the home network's), or why the pairing
/// ended without a phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Welcome {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(rename = "gen", skip_serializing_if = "Option::is_none")]
    pub generation: Option<u64>,
    /// The home's addresses for the link, as the code writes them: the home
    /// network's, and the public name with port 443 when Remote Link gives
    /// the home one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<String>>,
    /// Why no phone was paired: `refused` (the person refused), `expired`
    /// (the code's five minutes ended first), `taken` (another device tried
    /// the same code: the pairing ended for everyone, and the person starts
    /// again).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// The generation of a phone's first secret.
pub const FIRST_GENERATION: u64 = 1;

/// The punctuation a name or a model may hold, beside letters, digits and
/// the space.
pub const NAME_PUNCTUATION: &str = ".,:;!?'’\"-_()[]/&+#@*";

/// A name or a model as a phone may give it, trimmed: 1 to [`MAX_NAME`]
/// characters, each a letter, a digit, a space (U+0020) or one of
/// [`NAME_PUNCTUATION`]. Nothing else: no control, format, bidirectional or
/// zero-width character, no combining mark, no other space, so the page
/// shows a name as it is and nothing can hide in it.
pub fn clean_name(text: &str) -> Option<String> {
    let t = text.trim_matches(' ');
    let fine = |c: char| c.is_alphabetic() || c.is_numeric() || c == ' ' || NAME_PUNCTUATION.contains(c);
    (!t.is_empty() && t.chars().count() <= MAX_NAME && t.chars().all(fine)).then(|| t.to_owned())
}

/// The comparison code of a pairing connection: six digits that the phone
/// and the page both show, so that the person confirms the phone they hold
/// and not another that read the code. HKDF-SHA-512 of the inside layer's
/// handshake hash (the same on both ends of one connection, another on
/// each side of someone in the middle), empty salt, the info
/// [`crate::labels::COMPARE`], 64 bytes read as 16 big-endian 32-bit
/// numbers; the first below 4,294,000,000 (the largest multiple of
/// 1,000,000 under 2^32), modulo 1,000,000, so every code is equally
/// likely. Written with six digits, leading zeros kept.
///
/// # Errors
/// None of the 16 numbers is below the bound (about one chance in 10^58).
pub fn comparison(handshake_hash: &[u8]) -> Result<String, Error> {
    let bytes = crate::hkdf_sha512_n::<64>(handshake_hash, &[], crate::labels::COMPARE)?;
    for chunk in bytes.as_chunks::<4>().0 {
        let n = u32::from_be_bytes(*chunk);
        if n < COMPARE_BOUND {
            return Ok(format!("{:06}", n % 1_000_000));
        }
    }
    Err(Error::Derive)
}

/// The largest multiple of 1,000,000 that fits below 2^32.
pub const COMPARE_BOUND: u32 = 4_294_000_000;

/// Writes one line of JSON inside the link.
///
/// # Errors
/// The connection broke.
pub async fn write_json<S: AsyncWrite + Unpin, T: Serialize>(s: &mut S, value: &T) -> Result<(), Error> {
    let mut line = serde_json::to_vec(value).map_err(|e| Error::Framing(e.to_string()))?;
    line.push(b'\n');
    if line.len() > MAX_PAIRING_LINE {
        return Err(Error::Framing("a line of pairing too long".into()));
    }
    s.write_all(&line).await?;
    s.flush().await?;
    Ok(())
}

/// Reads one line of JSON inside the link.
///
/// # Errors
/// No line, one too long, or not the JSON asked for.
pub async fn read_json<S: AsyncRead + Unpin, T: for<'de> Deserialize<'de>>(s: &mut S) -> Result<T, Error> {
    let line = read_line(s, MAX_PAIRING_LINE).await?;
    serde_json::from_slice(&line).map_err(|_| Error::Framing("a line of pairing that is not one".into()))
}
