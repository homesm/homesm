//! The ids chat makes (docs/contracts/api.md, "Conventions"): `cv_`
//! conversations, `m_` messages and `cp_` pictures, lower-case letters and
//! digits after the prefix. A message's id carries its place, so that the
//! message is found along the table's key without a lookup of its own.

/// Random characters of a message's id, before its place.
const MESSAGE_RANDOM: usize = 8;
/// Random characters of a conversation's and a picture's id.
const RANDOM: usize = 12;

/// A new conversation's id.
pub fn conversation() -> String {
    format!("cv_{}", homesm_base::ids::random(RANDOM))
}

/// A new picture's id.
pub fn picture() -> String {
    format!("cp_{}", homesm_base::ids::random(RANDOM))
}

/// The id of the message at `place`: `m_`, 8 random characters, then the
/// place in decimal (`m_k3m9q2rt412`), at most 29 characters after the
/// prefix.
pub fn message(place: i64) -> String {
    format!("m_{}{place}", homesm_base::ids::random(MESSAGE_RANDOM))
}

/// The place a message's id carries; `None` for anything else.
pub fn place_of(id: &str) -> Option<i64> {
    let rest = id.strip_prefix("m_")?;
    let (random, place) = rest.split_at_checked(MESSAGE_RANDOM)?;
    if !random
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        || place.is_empty()
        || !place.bytes().all(|b| b.is_ascii_digit())
        || place.starts_with('0')
    {
        return None;
    }
    place.parse().ok().filter(|p| *p >= 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_id_carries_its_place() {
        for place in [1, 9, 10, 412, i64::MAX] {
            let id = message(place);
            assert!(id.len() <= 32, "{id}: within the contract's 30 after m_");
            assert!(
                id[2..]
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            );
            assert_eq!(place_of(&id), Some(place), "{id}");
        }
        for bad in [
            "m_",
            "m_k3m9q2rt",
            "m_k3m9q2rt0",
            "m_k3m9q2rt01",
            "m_K3m9q2rt4",
            "cv_k3m9q2rt4",
            "m_k3m9q2rt4x",
        ] {
            assert_eq!(place_of(bad), None, "{bad}");
        }
        assert!(conversation().starts_with("cv_") && conversation().len() == 15);
        assert!(picture().starts_with("cp_"));
    }
}
