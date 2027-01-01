//! What is known of Cast models (the maker and the kind of device each
//! model name stands for), and a device as the module protocol describes
//! it.

use homesm_protocol::{Availability, Device, Identifier, Part, PartCapability};

use crate::store::Stored;

/// The model a speaker group announces.
pub const GROUP_MODEL: &str = "Google Cast Group";
/// `ca` bits: the device has a screen or drives one; it is a speaker group.
const VIDEO_OUT: u32 = 1;
const MULTIZONE_GROUP: u32 = 1 << 5;

/// Models by their name in lower case: the maker, and the kind the model
/// is. A model not listed has neither, and the core asks the person what
/// it is.
const MODELS: &[(&str, &str, &str)] = &[
    ("chromecast", "Google", "media_player"),
    ("chromecast hd", "Google", "media_player"),
    ("chromecast ultra", "Google", "media_player"),
    ("eureka dongle", "Google", "media_player"),
    ("chromecast audio", "Google", "speaker"),
    ("google home", "Google", "speaker"),
    ("google home mini", "Google", "speaker"),
    ("google home max", "Google", "speaker"),
    ("google nest mini", "Google", "speaker"),
    ("nest audio", "Google", "speaker"),
    ("nest wifi point", "Google", "speaker"),
    ("google nest hub", "Google", "media_player"),
    ("google nest hub max", "Google", "media_player"),
    ("google cast group", "Google", "speaker"),
    ("bravia 4k gb", "Sony", "tv"),
    ("bravia 4k gb atv3", "Sony", "tv"),
    ("bravia 4k vh2", "Sony", "tv"),
    ("bravia 4k vh21", "Sony", "tv"),
    ("c4a", "Sony", "speaker"),
    ("bose smart ultra soundbar", "Bose", "speaker"),
    ("jbl link 10", "JBL", "speaker"),
    ("jbl link 20", "JBL", "speaker"),
    ("jbl link 300", "JBL", "speaker"),
    ("jbl link 500", "JBL", "speaker"),
    ("jbl link portable", "JBL", "speaker"),
    ("jbl playlist", "JBL", "speaker"),
    ("lenovocd-24502f", "Lenovo", "speaker"),
    ("lenovo smart display 7", "Lenovo", "media_player"),
    ("lenovo smart display 10", "Lenovo", "media_player"),
    ("lg wk7 thinq speaker", "LG", "speaker"),
    ("marshall stanmore ii", "Marshall", "speaker"),
    ("mitv-mssp2", "Xiaomi", "media_player"),
    ("pioneer vsx-831", "Pioneer", "media_player"),
    ("pioneer vsx-1131", "Pioneer", "media_player"),
    ("pioneer vsx-lx305", "Pioneer", "media_player"),
    ("shield android tv", "NVIDIA", "media_player"),
    ("smart soundbar 10", "Canton", "speaker"),
    ("stream tv", "WNC", "media_player"),
    ("svs pro soundbase", "SVS", "speaker"),
    ("tpm191e", "Philips", "tv"),
    ("v705-h3", "Vizio", "tv"),
    ("d24f-j09", "Vizio", "tv"),
];

/// The maker and the kind of a model, where known.
pub fn known(model: &str) -> Option<(&'static str, &'static str)> {
    let lower = model.trim().to_ascii_lowercase();
    MODELS
        .iter()
        .find(|(m, _, _)| *m == lower)
        .map(|(_, maker, kind)| (*maker, *kind))
}

impl Stored {
    /// A speaker group, not a device of its own.
    pub fn group(&self) -> bool {
        self.model.eq_ignore_ascii_case(GROUP_MODEL) || self.ca.is_some_and(|c| c & MULTIZONE_GROUP != 0)
    }

    /// It shows a picture (on a screen of its own or on a TV), so that
    /// casting to it is like switching it on: such devices have `onoff`.
    pub fn screen(&self) -> bool {
        if self.group() {
            return false;
        }
        match self.ca {
            Some(ca) => ca & VIDEO_OUT != 0,
            None => known(&self.model).is_some_and(|(_, kind)| kind != "speaker"),
        }
    }

    /// The device's single part.
    pub fn parts(&self) -> Vec<Part> {
        let mut caps = Vec::new();
        if self.screen() {
            caps.push(PartCapability::new("onoff"));
        }
        caps.push(
            PartCapability::new("media_playback")
                .with_values(&["title", "artist", "album", "art"])
                .with_features(&["play_url"]),
        );
        caps.push(PartCapability::new("volume").with_values(&["muted"]));
        vec![Part::new("main", caps).label((!self.name.is_empty()).then(|| self.name.clone()))]
    }

    /// The device as the module protocol describes it.
    pub fn describe(&self, availability: Availability) -> Device {
        let known = known(&self.model);
        let kind = known.map(|(_, k)| k).or(self.group().then_some("speaker"));
        Device::new(
            self.id(),
            vec![Identifier::new("vendor", format!("cast:{}", self.uuid))],
            availability,
            self.parts(),
        )
        .maker(known.map(|(m, _)| m.to_owned()))
        .model((!self.model.is_empty()).then(|| self.model.clone()))
        .kind(kind.map(str::to_owned))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    fn stored(model: &str, ca: Option<u32>) -> Stored {
        Stored {
            uuid: "8d4d1e1b6b7a4f1d8b7d1a0bcd123456".into(),
            name: "Living Room TV".into(),
            model: model.into(),
            host: "192.168.1.40".into(),
            port: 8009,
            ca,
        }
    }

    fn caps(s: &Stored) -> Vec<String> {
        s.parts()[0]
            .capabilities
            .iter()
            .map(|c| c.capability.clone())
            .collect()
    }

    #[test]
    fn a_chromecast() {
        let s = stored("Chromecast", Some(4101));
        let d = s.describe(Availability::Online);
        assert_eq!(d.kind.as_deref(), Some("media_player"));
        assert_eq!(d.maker.as_deref(), Some("Google"));
        assert_eq!(d.identifiers[0].value, "cast:8d4d1e1b6b7a4f1d8b7d1a0bcd123456");
        assert_eq!(d.parts[0].label.as_deref(), Some("Living Room TV"));
        assert_eq!(caps(&s), ["onoff", "media_playback", "volume"]);
        assert_eq!(d.parts[0].capabilities[1].features, ["play_url"]);
        assert_eq!(d.parts[0].capabilities[2].values, ["muted"]);
    }

    #[test]
    fn speakers_groups_and_unknown_models() {
        let mini = stored("Google Nest Mini", Some(2052));
        assert_eq!(
            mini.describe(Availability::Online).kind.as_deref(),
            Some("speaker")
        );
        assert_eq!(caps(&mini), ["media_playback", "volume"]);
        let group = stored("Google Cast Group", Some(2084));
        assert!(group.group());
        assert_eq!(
            group.describe(Availability::Online).kind.as_deref(),
            Some("speaker")
        );
        assert_eq!(caps(&group), ["media_playback", "volume"]);
        // A TV of another maker, known by its model, and one that is not known.
        let tv = stored("BRAVIA 4K VH2", None);
        let d = tv.describe(Availability::Online);
        assert_eq!(
            (d.kind.as_deref(), d.maker.as_deref()),
            (Some("tv"), Some("Sony"))
        );
        assert_eq!(caps(&tv), ["onoff", "media_playback", "volume"]);
        let other = stored("Some TV 2027", Some(4101));
        let d = other.describe(Availability::Unknown);
        assert_eq!((d.kind, d.maker), (None, None));
        assert_eq!(
            caps(&other),
            ["onoff", "media_playback", "volume"],
            "its bits say it has a picture"
        );
        assert_eq!(caps(&stored("Some speaker", None)), ["media_playback", "volume"]);
    }
}
