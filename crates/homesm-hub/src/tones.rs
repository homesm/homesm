//! The buzzer's tones, as RTTTL melodies the hub's ESPHome firmware plays
//! (its `play_rtttl` action), and how long each lasts. The melodies are the
//! module's own; only the notes the firmware's player reads are used: a
//! length, a note or a rest (`p`), a sharp, an octave.

use std::time::Duration;

/// A tone the buzzer sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tone {
    pub id: &'static str,
    pub title: &'static str,
    pub rtttl: &'static str,
    /// Sounds over and over until stopped (an alarm); otherwise once.
    pub repeats: bool,
}

/// The tones, in the order they are offered.
pub const TONES: &[Tone] = &[
    Tone {
        id: "chime",
        title: "Chime",
        rtttl: "chime:d=4,o=6,b=120:e,2c",
        repeats: false,
    },
    Tone {
        id: "doorbell",
        title: "Doorbell",
        rtttl: "doorbell:d=4,o=6,b=140:e,c,8p,e,2c",
        repeats: false,
    },
    Tone {
        id: "beep",
        title: "Beep",
        rtttl: "beep:d=16,o=7,b=120:c",
        repeats: false,
    },
    Tone {
        id: "double_beep",
        title: "Double beep",
        rtttl: "double_beep:d=16,o=7,b=120:c,p,c",
        repeats: false,
    },
    Tone {
        id: "success",
        title: "Success",
        rtttl: "success:d=16,o=6,b=140:c,e,g,8c7",
        repeats: false,
    },
    Tone {
        id: "failure",
        title: "Failure",
        rtttl: "failure:d=8,o=5,b=120:g,4c",
        repeats: false,
    },
    Tone {
        id: "alarm",
        title: "Alarm",
        rtttl: "alarm:d=8,o=6,b=180:a,e,a,e,a,e,a,e",
        repeats: true,
    },
];

/// The tone a siren `start` without a tone sounds.
pub const DEFAULT: &str = "alarm";

pub fn get(id: &str) -> Option<&'static Tone> {
    TONES.iter().find(|t| t.id == id)
}

pub fn ids() -> Vec<String> {
    TONES.iter().map(|t| t.id.to_owned()).collect()
}

/// How long a melody plays: each note's length is a whole note (four
/// beats at the tempo `b`) divided by its own length or the default `d`,
/// one and a half times that when dotted. `None` for a melody that cannot
/// be read.
pub fn length(rtttl: &str) -> Option<Duration> {
    let mut parts = rtttl.splitn(3, ':');
    let (_, defaults, notes) = (parts.next()?, parts.next()?, parts.next()?);
    let (mut d, mut b) = (4u64, 63u64);
    for kv in defaults.split(',') {
        match kv.trim().split_once('=') {
            Some(("d", v)) => d = v.parse().ok()?,
            Some(("b", v)) => b = v.parse().ok()?,
            Some(("o", _)) => {}
            _ => return None,
        }
    }
    if d == 0 || b == 0 {
        return None;
    }
    let whole_us = 4 * 60_000_000 / b;
    let mut total = 0u64;
    for note in notes.split(',') {
        let n = note.trim();
        let digits: String = n.chars().take_while(char::is_ascii_digit).collect();
        let len = if digits.is_empty() {
            d
        } else {
            digits.parse().ok()?
        };
        if len == 0 || !n[digits.len()..].starts_with(|c: char| "abcdefghp".contains(c)) {
            return None;
        }
        let us = whole_us / len;
        total += if n.contains('.') { us * 3 / 2 } else { us };
    }
    Some(Duration::from_micros(total))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn lengths() {
        // A quarter at 120 beats a minute is 500 ms, a half 1 s.
        assert_eq!(
            length(get("chime").unwrap().rtttl),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(
            length(get("beep").unwrap().rtttl),
            Some(Duration::from_millis(125))
        );
        assert_eq!(
            length(get("double_beep").unwrap().rtttl),
            Some(Duration::from_millis(375))
        );
        assert_eq!(
            length("x:d=4,o=5,b=120:4c.,8p"),
            Some(Duration::from_millis(1000))
        );
        assert_eq!(length("broken"), None);
        assert_eq!(length("x:d=4,o=5,b=0:c"), None);
        assert_eq!(length("x:d=4,o=5,b=120:z"), None);
    }

    #[test]
    fn every_tone_can_be_read_and_is_short() {
        for t in TONES {
            let l = length(t.rtttl).unwrap();
            assert!(
                l > Duration::ZERO && l <= Duration::from_secs(3),
                "{}: {l:?}",
                t.id
            );
            assert!(t.rtttl.starts_with(&format!("{}:", t.id)));
        }
        assert!(get(DEFAULT).unwrap().repeats);
    }
}
