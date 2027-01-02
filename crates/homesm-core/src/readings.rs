//! Readings as the text that carries them: an answer's, a topic's state and
//! the value frames of the event connection (docs/contracts/api.md, "The
//! event connection"). A reading is written straight from the model, and a
//! change of readings is written once, for every connection that sends it;
//! with nothing open that hears them it is not written at all.

use std::collections::BTreeMap;

use homesm_base::Quality;
use homesm_base::time::format_rfc3339;
use serde::Serialize;
use serde::ser::{SerializeMap, Serializer};

use crate::events::{Bus, Topic};
use crate::model::{Model, ValueKey, ValueState};

/// Readings in one frame of a change, at most.
pub const MAX_READINGS: usize = 500;

/// A value and what it reads now, as the API shows them.
#[derive(Debug, Clone, Copy)]
pub struct Reading<'a>(pub &'a ValueKey, pub &'a ValueState);

impl Serialize for Reading<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let Reading(key, st) = self;
        let mut m = s.serialize_map(None)?;
        m.serialize_entry("device", &key.0)?;
        m.serialize_entry("part", &key.1)?;
        m.serialize_entry("capability", &key.2)?;
        m.serialize_entry("value", &key.3)?;
        m.serialize_entry("at", &format_rfc3339(st.at))?;
        m.serialize_entry("quality", st.quality.as_str())?;
        if !st.data.is_null() && !matches!(st.quality, Quality::Unknown | Quality::Unavailable) {
            m.serialize_entry("data", &st.data)?;
        }
        m.end()
    }
}

/// Readings of one device that change together, as text: at most
/// [`MAX_READINGS`], a comma between two, without the list's brackets, so
/// that several join into one frame as they are.
#[derive(Debug, Clone, Default)]
pub struct Readings {
    text: String,
    len: usize,
    /// The parts the readings are of, in their order, each with where the
    /// text of its readings ends: what a home a device's parts are shared
    /// with is sent is cut out of the text by them.
    parts: Vec<(String, usize)>,
    /// A command brought one of them, or one is an event (a button's
    /// press): sent at once, never held to join others.
    pub at_once: bool,
}

impl Readings {
    /// Adds what shows as `item`, of `part`.
    pub fn push(&mut self, part: &str, item: &impl Serialize) {
        // Text keys and plain values: nothing in a reading fails to be written.
        let Ok(text) = serde_json::to_string(item) else {
            return;
        };
        if self.len > 0 {
            self.text.push(',');
        }
        self.text.push_str(&text);
        self.len += 1;
        match self.parts.last_mut() {
            Some((p, end)) if p == part => *end = self.text.len(),
            _ => self.parts.push((part.to_owned(), self.text.len())),
        }
    }

    /// The readings as text, a comma between two.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The readings read back, for a part of the core that hears them.
    pub fn list(&self) -> Vec<serde_json::Value> {
        serde_json::from_str(&format!("[{}]", self.text)).unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The text of the readings of the parts that `covers` names.
    pub fn text_of(&self, covers: impl Fn(&str) -> bool) -> String {
        let mut out = String::new();
        let mut from = 0;
        for (part, end) in &self.parts {
            // A part's text begins after the comma that ends the one before.
            let piece = self.text.get(from..*end).unwrap_or_default();
            if covers(part) {
                if !out.is_empty() {
                    out.push(',');
                }
                out.push_str(piece);
            }
            from = end + 1;
        }
        out
    }
}

/// Readings that change together, by device, for the bus.
#[derive(Debug)]
pub struct Changed {
    /// Whether anything hears them ([`Bus::shown`]).
    shown: bool,
    devices: BTreeMap<String, Vec<Readings>>,
}

impl Changed {
    /// Made with the model held (`_m`): a connection opened after this looks
    /// whether one is open reads the model after the change.
    pub fn new(bus: &Bus, _m: &Model) -> Changed {
        Changed {
            shown: bus.shown(),
            devices: BTreeMap::new(),
        }
    }

    /// `st` is what `key` reads now; `at_once` when a command brought it.
    pub fn add(&mut self, key: &ValueKey, st: &ValueState, at_once: bool) {
        self.add_item(&key.0, &key.1, &Reading(key, st), at_once);
    }

    /// Adds what shows as `item`, of a device's part.
    pub fn add_item(&mut self, device: &str, part: &str, item: &impl Serialize, at_once: bool) {
        if !self.devices.contains_key(device) {
            self.devices.insert(device.to_owned(), Vec::new());
        }
        let Some(list) = self.devices.get_mut(device).filter(|_| self.shown) else {
            return;
        };
        if list.last().is_none_or(|r| r.len >= MAX_READINGS) {
            list.push(Readings::default());
        }
        if let Some(r) = list.last_mut() {
            r.push(part, item);
            r.at_once |= at_once;
        }
    }

    /// Whether anything hears them.
    pub fn shown(&self) -> bool {
        self.shown
    }

    /// The topics a change of each device goes to, by device: its own, its
    /// place's and those of the places above it; none where nothing hears
    /// them.
    pub fn topics(&self, m: &Model) -> Vec<Vec<String>> {
        let of = |d: &String| if self.shown { topics_of(m, d) } else { Vec::new() };
        self.devices.keys().map(of).collect()
    }

    /// Tells the bus, a device at a time in frames of at most
    /// [`MAX_READINGS`]; `topics` as [`Changed::topics`] answered them. With
    /// no connection open the event names the device alone, for the parts
    /// of the core that wait for one.
    pub fn send(self, bus: &Bus, topics: Vec<Vec<String>>) {
        for ((device, mut list), topics) in self.devices.into_iter().zip(topics) {
            let last = list.pop().unwrap_or_default();
            for readings in list {
                bus.readings(&device, topics.clone(), readings);
            }
            bus.readings(&device, topics, last);
        }
    }
}

/// The topics that carry a device's readings, the closest first: its own,
/// its place's and those of the places above it (`values:all` beside them).
pub fn topics_of(m: &Model, device: &str) -> Vec<String> {
    let place = m.devices.get(device).and_then(|d| d.place.as_ref());
    std::iter::once(format!("values:{device}"))
        .chain(
            place
                .into_iter()
                .flat_map(|p| m.place_chain(p))
                .map(|p| format!("values:{p}")),
        )
        .collect()
}

impl Bus {
    /// Sends readings of `device` that changed together.
    pub fn readings(&self, device: &str, topics: Vec<String>, readings: Readings) {
        self.send(
            Topic::Values {
                device: device.to_owned(),
                topics,
                readings,
            },
            serde_json::Value::Null,
        );
    }
}
