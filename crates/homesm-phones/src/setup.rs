//! The one set-up conversation, `add` ("Add a phone"): it lists what is on
//! the home network now that may be a phone, newest first, marks the device
//! the person is using (when they came from the home network) and the one
//! that just joined, and follows the one they pick. The module keeps no
//! name; a phone is followed by its MAC alone.

use std::net::IpAddr;

use homesm_protocol::{Choice, SetupStep, SetupStepParams, Step};

use crate::tracker::{Candidate, mac_colons, mac_from_hex};

/// What a built list of candidates needs: the person's own address, to put
/// their phone first.
pub struct Listing<'a> {
    pub candidates: &'a [Candidate],
    /// The address the person's device reached the core from, when it came
    /// from the home network: their phone, when they add it from it.
    pub client: Option<IpAddr>,
}

/// The choice step for "Add a phone": the candidates, the person's own
/// device first, then the one that just joined, then the rest; plus
/// "Look again". An empty list says what to do.
pub fn choice_step(listing: &Listing) -> Step {
    let intro = "Pick your phone. On the phone, open this page on the home Wi-Fi, then turn its \
                 Wi-Fi off and on: it appears here marked \u{201c}Just joined\u{201d}. On an iPhone, \
                 keep Private Wi-Fi Address set to Fixed for this network, not Rotating, or its \
                 address changes and HomeSM loses it.";
    let mut choices: Vec<Choice> = Vec::new();
    for c in listing.candidates {
        let mine = listing.client == Some(c.ip);
        let id = crate::tracker::mac_hex(&c.mac);
        let mut marks = Vec::new();
        if mine {
            marks.push("the device you are using".to_owned());
        }
        if c.just_joined {
            marks.push("just joined".to_owned());
        }
        marks.push(if c.private {
            "private address".to_owned()
        } else {
            "fixed address".to_owned()
        });
        let title = if mine {
            format!("This phone ({})", c.ip)
        } else {
            format!("{} ({})", c.ip, mac_colons(&c.mac))
        };
        choices.push(Choice::new(id, title).text(marks.join(", ")));
    }
    choices.push(Choice::new("again", "Look again").text("Refresh the list after toggling Wi-Fi"));
    let text = if listing.candidates.is_empty() {
        format!(
            "{intro}\n\nNothing is on the network yet. A phone on a guest network, a separate VLAN \
             or behind client isolation cannot be seen from here."
        )
    } else {
        intro.to_owned()
    };
    Step::choice("Add a phone", Some(text), choices)
}

/// The id a choice step was answered with (the MAC's hex, or `again`).
pub fn picked(input: &SetupStepParams) -> Option<String> {
    for k in ["choice", "id", "value"] {
        if let Some(s) = input.input.get(k).and_then(|v| v.as_str()) {
            return Some(s.to_owned());
        }
    }
    None
}

/// The MAC a choice id names, for following the phone. `None` for "again"
/// or anything that is not a MAC.
pub fn chosen_mac(id: &str) -> Option<[u8; 6]> {
    mac_from_hex(id)
}

/// The step shown once a phone is followed.
pub fn added_step(flow: &str, ip: Option<IpAddr>) -> SetupStep {
    let text = match ip {
        Some(ip) => format!("Added the phone at {ip}. It shows as present while it is on the home Wi-Fi."),
        None => "Added the phone. It shows as present while it is on the home Wi-Fi.".to_owned(),
    };
    SetupStep::new(flow, Step::done("Phone added", Some(text)))
}

/// The step shown when the limit of followed phones is reached.
pub fn full_step(flow: &str, max: usize) -> SetupStep {
    SetupStep::new(
        flow,
        Step::error(
            "That is as many phones as this module follows",
            Some(format!(
                "It follows at most {max} phones. Remove one you no longer need, then add this one."
            )),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::Candidate;
    use std::net::Ipv4Addr;

    fn cand(last: u8, private: bool, joined: bool) -> Candidate {
        let mut mac = [0x70, 0xc9, 0x12, 0xbb, 0x6e, last];
        if private {
            mac[0] = 0xa6;
        }
        Candidate {
            mac,
            ip: IpAddr::V4(Ipv4Addr::new(192, 168, 1, last)),
            private,
            just_joined: joined,
        }
    }

    #[test]
    fn the_choice_lists_candidates_and_marks_the_persons_own() {
        let a = cand(10, true, false);
        let mine = cand(84, true, true);
        let listing = Listing {
            candidates: &[a.clone(), mine.clone()],
            client: Some(mine.ip),
        };
        let step = choice_step(&listing);
        let value = serde_json::to_value(&step).unwrap();
        let text = serde_json::to_string(&value).unwrap();
        // The person's device is named, "just joined" and "the device you are using" appear.
        assert!(text.contains("This phone"));
        assert!(text.contains("the device you are using"));
        assert!(text.contains("just joined"));
        // The "Look again" entry is always offered.
        assert!(text.contains("Look again"));
        // The MAC's hex is the choice id.
        assert!(text.contains(&crate::tracker::mac_hex(&mine.mac)));
    }

    #[test]
    fn an_empty_list_explains_why() {
        let step = choice_step(&Listing {
            candidates: &[],
            client: None,
        });
        let text = serde_json::to_string(&serde_json::to_value(&step).unwrap()).unwrap();
        assert!(text.contains("guest network") || text.contains("Nothing is on the network"));
    }

    #[test]
    fn a_chosen_id_becomes_a_mac_or_again() {
        assert_eq!(
            chosen_mac("a66212345601"),
            Some([0xa6, 0x62, 0x12, 0x34, 0x56, 0x01])
        );
        assert_eq!(chosen_mac("again"), None);
    }
}
