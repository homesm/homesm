//! A home's name under the homes' domain (`k7f2q9` in
//! `k7f2q9.mybrand.example`), a relay group's id (`eu1`), and the host
//! names made of them. The account service picks a name at random; this
//! module turns random bytes the caller supplies into one. A name is given
//! once over all groups, never once per group: the licence token names the
//! home and not its group, so a token of one group must not be able to take
//! the place of another home at a relay of another group.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::text::is_lower_alnum;

/// The fewest characters of a home's name.
pub const NAME_MIN: usize = 6;
/// The most characters of a home's name.
pub const NAME_MAX: usize = 12;
/// The fewest characters of a group's id.
pub const GROUP_MIN: usize = 2;
/// The most characters of a group's id.
pub const GROUP_MAX: usize = 16;

/// The characters a name is made of.
const ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// Why a name or a group id was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    /// Shorter or longer than the contract allows.
    Length,
    /// A character other than a lower-case letter or a digit, or a group id
    /// that does not start with a letter.
    Character,
}

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NameError::Length => "wrong length",
            NameError::Character => "only lower-case letters and digits are allowed",
        })
    }
}

impl std::error::Error for NameError {}

/// A home's name: 6 to 12 lower-case letters and digits.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HomeName(String);

impl HomeName {
    /// From its text, checked against the contract's pattern.
    pub fn parse(text: &str) -> Result<Self, NameError> {
        if !(NAME_MIN..=NAME_MAX).contains(&text.len()) {
            return Err(NameError::Length);
        }
        if !is_lower_alnum(text) {
            return Err(NameError::Character);
        }
        Ok(HomeName(text.to_string()))
    }

    /// A name of `len` characters from 16 random bytes: the bytes read as one
    /// number, written in base 36. Every name is as likely as every other to
    /// within one part in 2^64. The caller supplies the randomness and makes
    /// sure the name is not taken in any group.
    pub fn generate(random: &[u8; 16], len: usize) -> Result<Self, NameError> {
        if !(NAME_MIN..=NAME_MAX).contains(&len) {
            return Err(NameError::Length);
        }
        let mut number = u128::from_be_bytes(*random);
        let mut name = String::with_capacity(len);
        for _ in 0..len {
            // The remainder is below 36, so the index is always inside the alphabet.
            let digit = ALPHABET.get((number % 36) as usize).copied().unwrap_or(b'a');
            name.push(char::from(digit));
            number /= 36;
        }
        Ok(HomeName(name))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The home's host name. The first group's homes are named straight
    /// under the homes' domain (`k7f2q9.mybrand.example`); a later
    /// group's under the group (`k7f2q9.us1.mybrand.example`).
    pub fn host(&self, group: Option<&GroupId>, homes_domain: &str) -> String {
        match group {
            Some(group) => format!("{}.{}.{homes_domain}", self.0, group.0),
            None => format!("{}.{homes_domain}", self.0),
        }
    }

    /// The home's address: `https://` and its host name.
    pub fn address(&self, group: Option<&GroupId>, homes_domain: &str) -> String {
        format!("https://{}", self.host(group, homes_domain))
    }
}

impl fmt::Display for HomeName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for HomeName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for HomeName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// A relay group's id: a lower-case letter, then 1 to 15 lower-case letters
/// and digits (`eu1`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GroupId(String);

impl GroupId {
    /// From its text, checked against the contract's pattern.
    pub fn parse(text: &str) -> Result<Self, NameError> {
        if !(GROUP_MIN..=GROUP_MAX).contains(&text.len()) {
            return Err(NameError::Length);
        }
        if !is_lower_alnum(text) || !text.bytes().next().is_some_and(|b| b.is_ascii_lowercase()) {
            return Err(NameError::Character);
        }
        Ok(GroupId(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for GroupId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for GroupId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for GroupId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// Reads the home's name, and its group when the name carries one, from a
/// host name a visitor asked for (the TLS server name, the `stream` line's
/// `sni`). Letters of any case are accepted, as DNS does, and one dot at the
/// end. `None` when the host is not a home's name under `homes_domain`.
pub fn parse_host(host: &str, homes_domain: &str) -> Option<(HomeName, Option<GroupId>)> {
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let labels = host
        .strip_suffix(&homes_domain.to_ascii_lowercase())?
        .strip_suffix('.')?;
    match labels.split_once('.') {
        None => Some((HomeName::parse(labels).ok()?, None)),
        Some((name, group)) => Some((HomeName::parse(name).ok()?, Some(GroupId::parse(group).ok()?))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOMAIN: &str = "mybrand.example";

    #[test]
    fn the_pattern() {
        assert_eq!(HomeName::parse("k7f2q9").unwrap().as_str(), "k7f2q9");
        assert_eq!(HomeName::parse("abcdefghijkl").unwrap().as_str(), "abcdefghijkl");
        assert_eq!(HomeName::parse("k7f2q"), Err(NameError::Length));
        assert_eq!(HomeName::parse("abcdefghijklm"), Err(NameError::Length));
        assert_eq!(HomeName::parse("K7F2Q9"), Err(NameError::Character));
        assert_eq!(HomeName::parse("k7f2-9"), Err(NameError::Character));
        assert_eq!(HomeName::parse("k7f2q\u{e9}"), Err(NameError::Character));
        assert!(serde_json::from_str::<HomeName>("\"k7f2q9\"").is_ok());
        assert!(serde_json::from_str::<HomeName>("\"k7\"").is_err());
        assert_eq!(
            serde_json::to_string(&HomeName::parse("k7f2q9").unwrap()).unwrap(),
            "\"k7f2q9\""
        );
    }

    #[test]
    fn groups() {
        assert_eq!(GroupId::parse("eu1").unwrap().as_str(), "eu1");
        assert_eq!(GroupId::parse("e"), Err(NameError::Length));
        assert_eq!(GroupId::parse("1eu"), Err(NameError::Character));
        assert_eq!(GroupId::parse("EU1"), Err(NameError::Character));
        assert_eq!(GroupId::parse("abcdefghijklmnopq"), Err(NameError::Length));
        assert!(serde_json::from_str::<GroupId>("\"eu1\"").is_ok());
        assert!(serde_json::from_str::<GroupId>("\"eu-1\"").is_err());
    }

    #[test]
    fn generated_names_fit_the_pattern_and_follow_the_bytes() {
        assert_eq!(HomeName::generate(&[0; 16], 6).unwrap().as_str(), "aaaaaa");
        // 37 is one times 36 plus one: the digits come out lowest first.
        let mut bytes = [0; 16];
        bytes[15] = 37;
        assert_eq!(HomeName::generate(&bytes, 6).unwrap().as_str(), "bbaaaa");
        bytes[15] = 35;
        assert_eq!(HomeName::generate(&bytes, 8).unwrap().as_str(), "9aaaaaaa");
        for len in NAME_MIN..=NAME_MAX {
            for seed in 0..=255u8 {
                let mut bytes = [seed; 16];
                bytes[3] = seed.wrapping_mul(31);
                bytes[11] = seed.wrapping_add(97);
                let name = HomeName::generate(&bytes, len).unwrap();
                assert_eq!(name.as_str().len(), len);
                assert_eq!(HomeName::parse(name.as_str()).unwrap(), name);
            }
        }
        assert_eq!(HomeName::generate(&[1; 16], 5), Err(NameError::Length));
        assert_eq!(HomeName::generate(&[1; 16], 13), Err(NameError::Length));
        assert_ne!(
            HomeName::generate(&[1; 16], 6).unwrap(),
            HomeName::generate(&[2; 16], 6).unwrap()
        );
    }

    #[test]
    fn host_names() {
        let name = HomeName::parse("k7f2q9").unwrap();
        let group = GroupId::parse("us1").unwrap();
        assert_eq!(name.host(None, DOMAIN), "k7f2q9.mybrand.example");
        assert_eq!(name.host(Some(&group), DOMAIN), "k7f2q9.us1.mybrand.example");
        assert_eq!(name.address(None, DOMAIN), "https://k7f2q9.mybrand.example");
        assert_eq!(
            parse_host("k7f2q9.mybrand.example", DOMAIN),
            Some((name.clone(), None))
        );
        assert_eq!(
            parse_host("K7F2Q9.MYBRAND.EXAMPLE.", DOMAIN),
            Some((name.clone(), None))
        );
        assert_eq!(
            parse_host("k7f2q9.us1.mybrand.example", DOMAIN),
            Some((name, Some(group)))
        );
        assert_eq!(parse_host("mybrand.example", DOMAIN), None);
        assert_eq!(parse_host("k7f2q9.brand.example", DOMAIN), None);
        assert_eq!(parse_host("k7f2q9xmybrand.example", DOMAIN), None);
        assert_eq!(parse_host("a.k7f2q9.us1.mybrand.example", DOMAIN), None);
        assert_eq!(parse_host("www.mybrand.example", DOMAIN), None);
        assert_eq!(parse_host("", DOMAIN), None);
    }
}
