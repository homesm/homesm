//! The keys of `tv_remote` and what each family calls them: LG's pointer
//! socket's button names, Samsung's key names, Android's key codes
//! (`android.view.KeyEvent`). A key a family has no name for is left out
//! of that family's limit `key`.

use crate::store::Family;

/// Every key of the catalogue (`contracts/capabilities/tv_remote.yaml`),
/// with LG's, Samsung's and Android's names for it.
/// A key: its id, its LG name, its Samsung name, its Android key code.
type Names = (
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
    Option<u32>,
);

const KEYS: &[Names] = &[
    ("up", Some("UP"), Some("KEY_UP"), Some(19)),
    ("down", Some("DOWN"), Some("KEY_DOWN"), Some(20)),
    ("left", Some("LEFT"), Some("KEY_LEFT"), Some(21)),
    ("right", Some("RIGHT"), Some("KEY_RIGHT"), Some(22)),
    ("ok", Some("ENTER"), Some("KEY_ENTER"), Some(23)),
    ("back", Some("BACK"), Some("KEY_RETURN"), Some(4)),
    ("home", Some("HOME"), Some("KEY_HOME"), Some(3)),
    ("menu", Some("MENU"), Some("KEY_MENU"), Some(82)),
    ("info", Some("INFO"), Some("KEY_INFO"), Some(165)),
    ("guide", Some("GUIDE"), Some("KEY_GUIDE"), Some(172)),
    ("exit", Some("EXIT"), Some("KEY_EXIT"), None),
    ("channel_up", Some("CHANNELUP"), Some("KEY_CHUP"), Some(166)),
    ("channel_down", Some("CHANNELDOWN"), Some("KEY_CHDOWN"), Some(167)),
    ("previous_channel", None, Some("KEY_PRECH"), Some(229)),
    ("digit_0", Some("0"), Some("KEY_0"), Some(7)),
    ("digit_1", Some("1"), Some("KEY_1"), Some(8)),
    ("digit_2", Some("2"), Some("KEY_2"), Some(9)),
    ("digit_3", Some("3"), Some("KEY_3"), Some(10)),
    ("digit_4", Some("4"), Some("KEY_4"), Some(11)),
    ("digit_5", Some("5"), Some("KEY_5"), Some(12)),
    ("digit_6", Some("6"), Some("KEY_6"), Some(13)),
    ("digit_7", Some("7"), Some("KEY_7"), Some(14)),
    ("digit_8", Some("8"), Some("KEY_8"), Some(15)),
    ("digit_9", Some("9"), Some("KEY_9"), Some(16)),
    ("play", Some("PLAY"), Some("KEY_PLAY"), Some(126)),
    ("pause", Some("PAUSE"), Some("KEY_PAUSE"), Some(127)),
    ("play_pause", None, None, Some(85)),
    ("stop", Some("STOP"), Some("KEY_STOP"), Some(86)),
    ("rewind", Some("REWIND"), Some("KEY_REWIND"), Some(89)),
    ("fast_forward", Some("FASTFORWARD"), Some("KEY_FF"), Some(90)),
    ("next", None, None, Some(87)),
    ("previous", None, None, Some(88)),
    ("record", Some("RECORD"), Some("KEY_REC"), Some(130)),
    ("volume_up", Some("VOLUMEUP"), Some("KEY_VOLUP"), Some(24)),
    ("volume_down", Some("VOLUMEDOWN"), Some("KEY_VOLDOWN"), Some(25)),
    ("mute", Some("MUTE"), Some("KEY_MUTE"), Some(164)),
    ("power", Some("POWER"), Some("KEY_POWER"), Some(26)),
    ("input", Some("INPUT_HUB"), Some("KEY_SOURCE"), Some(178)),
    ("red", Some("RED"), Some("KEY_RED"), Some(183)),
    ("green", Some("GREEN"), Some("KEY_GREEN"), Some(184)),
    ("yellow", Some("YELLOW"), Some("KEY_YELLOW"), Some(185)),
    ("blue", Some("BLUE"), Some("KEY_CYAN"), Some(186)),
    ("subtitles", Some("CC"), Some("KEY_CAPTION"), Some(175)),
];

/// Android's key codes used besides the keys above.
pub mod android {
    pub const POWER: u32 = 26;
    pub const VOLUME_UP: u32 = 24;
    pub const VOLUME_DOWN: u32 = 25;
    pub const VOLUME_MUTE: u32 = 164;
    pub const MEDIA_PLAY: u32 = 126;
    pub const MEDIA_PAUSE: u32 = 127;
    pub const MEDIA_STOP: u32 = 86;
}

/// The keys a family takes, in the catalogue's order.
pub fn of(family: Family) -> Vec<String> {
    KEYS.iter()
        .filter(|k| match family {
            Family::WebOs => k.1.is_some(),
            Family::Samsung => k.2.is_some(),
            Family::Android => k.3.is_some(),
        })
        .map(|k| k.0.to_owned())
        .collect()
}

/// What a key is called on LG's pointer socket.
pub fn webos(key: &str) -> Option<&'static str> {
    KEYS.iter().find(|k| k.0 == key).and_then(|k| k.1)
}

/// Samsung's name of a key.
pub fn samsung(key: &str) -> Option<&'static str> {
    KEYS.iter().find(|k| k.0 == key).and_then(|k| k.2)
}

/// Android's key code of a key.
pub fn android(key: &str) -> Option<u32> {
    KEYS.iter().find(|k| k.0 == key).and_then(|k| k.3)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    /// Every key here is one of the catalogue's, and the catalogue has no other.
    #[test]
    fn the_keys_are_the_catalogues() {
        let cat = homesm_base::catalogue::Catalogue::load().unwrap();
        let press = cat.capability("tv_remote").unwrap().command("press").unwrap();
        let listed: Vec<&str> = press.args[0].options.iter().map(String::as_str).collect();
        let ours: Vec<&str> = KEYS.iter().map(|k| k.0).collect();
        assert_eq!(listed, ours);
        assert_eq!(webos("ok"), Some("ENTER"));
        assert_eq!(samsung("blue"), Some("KEY_CYAN"));
        assert_eq!(android("digit_0"), Some(7));
        assert!(!of(Family::WebOs).contains(&"next".to_owned()));
        assert_eq!(of(Family::Android).len(), KEYS.len() - 1);
    }
}
