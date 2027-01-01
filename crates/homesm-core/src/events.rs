//! The core's event bus: every change that screens may show goes through
//! one bounded broadcast channel (1,024 messages). A connection that falls
//! behind is told to subscribe again.

use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use serde_json::Value as Json;
use tokio::sync::broadcast;

/// Messages kept for slow receivers before they are told to reload.
pub const BUS: usize = 1024;

#[derive(Debug, Clone)]
pub enum Topic {
    System,
    /// Remote Link's state changed (remote_link.rs): the whole of it, for an
    /// administrator of the installation.
    RemoteLink,
    /// Devices were added or changed, or one was removed: the event's
    /// `data` is each of them, in this order, as its own home sees it; null
    /// with no connection open that would show them ([`Bus::shown`]).
    Devices {
        devices: Vec<String>,
    },
    /// Places of one home changed.
    Places {
        home: String,
    },
    Modules,
    /// An operation started by `person` (or by a rule, when none).
    Operations {
        person: Option<String>,
    },
    /// Rule runs of one home starting and ending, its documents saved.
    Rules {
        home: String,
    },
    /// A new entry of the activity log of one home.
    Activity {
        device: Option<String>,
        home: String,
    },
    /// Readings of one device that changed together, written once for every
    /// connection (readings.rs), under the topics that carry them, the
    /// closest first. With no connection that shows readings open they are
    /// empty, and the event only names the device. The event's `data` is
    /// null.
    Values {
        device: String,
        topics: Vec<String>,
        readings: crate::readings::Readings,
    },
    /// A person's phones with the app, and their pairing (app_link.rs):
    /// the whole of `GET /phones`, for that person.
    Phones {
        person: String,
    },
    /// A notification for one person.
    Notification {
        person: String,
    },
    /// A set-up conversation that moved on by itself, for the person who
    /// started it.
    Setup {
        person: Option<String>,
    },
    /// Something of calendars of a home changed: `{calendars, from, to}`
    /// for a range to read again, `{calendars, list: true}` for the
    /// calendars themselves; each connection sends only the calendars its
    /// person sees, and nothing when it sees none of them.
    Calendar {
        home: String,
        calendars: Vec<String>,
    },
    /// Items of a list that changed (`ListItem`s, or `{id, removed}`).
    List {
        device: String,
    },
    /// The overview of a home's lists (the topic `lists`): items of one
    /// list that changed, as `List` sends them, or (`device` none) a
    /// list's kind or default, when each connection sends the lists again.
    Lists {
        home: String,
        device: Option<String>,
    },
    /// Who is home in a home changed: each connection sends the household
    /// as its person may see it.
    Presence {
        home: String,
    },
    /// A home's hunches changed: each connection whose person may configure
    /// the home sends them again, whole.
    Hunches {
        home: String,
    },
    /// The groups of people of a home (the first home for a household's),
    /// or who is in one, changed: each connection sends them as its person
    /// may see them.
    Groups {
        home: String,
    },
    /// The menu of a home's people (the first home for a household's) may
    /// have changed: of one person, or of everyone when `person` is `None`;
    /// in every home the person belongs to when `home` is `None` (their own
    /// choice, theirs in every home). Each connection sends its person's.
    Menu {
        home: Option<String>,
        person: Option<String>,
    },
    /// How HomeSM shows things to a person changed (region.rs): each of
    /// their connections sends it, in every home they belong to.
    Region {
        person: String,
    },
    /// A home's Adaptive Lighting changed: its settings, a step, a pause.
    /// Each connection sends it whole.
    AdaptiveLighting {
        home: String,
    },
    /// A home's Room Lighting changed: a room's settings, a sensor or a
    /// light it uses, a hold, a run. Each connection sends it whole.
    RoomLighting {
        home: String,
    },
    /// Where people and things are in a home changed (zones.rs): each
    /// connection sends the map as its person may see it, at most once a
    /// second.
    Map {
        home: String,
    },
    /// A home's power now changed (energy/live.rs): each connection that
    /// holds `energy` sends it as its person may see it, when that changed;
    /// at most once a second. The event's `data` is null.
    Energy {
        home: String,
    },
    /// A layer of a home's screen was saved or dropped, a wall panel or the
    /// group a person follows changed: `{ owner }` (`home`, `person:<id>`,
    /// `group:<id>`, `panel:<id>`).
    Screens {
        home: String,
    },
    /// HomeSM's own update changed: each connection of an administrator of the
    /// installation sends it again, whole.
    Update,
    /// One change of a conversation of chat (chat/live.rs): what a
    /// connection that holds `chat:<cv>` needs to decide, and the frames made
    /// once for the people who hold it, at most
    /// [`crate::chat::live::EVENT_BYTES`]; a larger one is the pointer form,
    /// which such a connection reads from the disk. The event's `data` is
    /// null.
    Chat(Arc<crate::chat::live::Change>),
}

#[derive(Debug)]
pub struct Event {
    pub topic: Topic,
    pub data: Json,
    /// `data` as text, once a connection asked for it.
    text: OnceLock<String>,
}

impl Event {
    /// `data` as text, written once for every connection that sends it as
    /// it is.
    pub fn text(&self) -> &str {
        self.text.get_or_init(|| self.data.to_string())
    }
}

#[derive(Clone)]
pub struct Bus {
    tx: broadcast::Sender<Arc<Event>>,
    /// How many receivers show readings ([`Bus::subscribe_shown`]).
    shown: Arc<AtomicUsize>,
}

impl Bus {
    pub fn new() -> Bus {
        let (tx, _) = broadcast::channel(BUS);
        Bus {
            tx,
            shown: Arc::default(),
        }
    }
    pub fn send(&self, topic: Topic, data: Json) {
        let _ = self.tx.send(Arc::new(Event {
            topic,
            data,
            text: OnceLock::new(),
        }));
    }
    /// The events, for a part of the core: those of readings and of devices
    /// may name their devices alone.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Event>> {
        self.tx.subscribe()
    }
    /// The events with the readings and devices they carry, for a connection
    /// that shows them and a part of the core that reads them: while one is
    /// held, changed readings are written as text.
    pub fn subscribe_shown(&self) -> Shown {
        self.shown.fetch_add(1, Ordering::SeqCst);
        Shown {
            rx: self.tx.subscribe(),
            count: self.shown.clone(),
        }
    }
    /// Whether anything shows readings now.
    pub fn shown(&self) -> bool {
        self.shown.load(Ordering::SeqCst) > 0
    }
}

/// A receiver of the events with the readings they carry
/// ([`Bus::subscribe_shown`]).
pub struct Shown {
    rx: broadcast::Receiver<Arc<Event>>,
    count: Arc<AtomicUsize>,
}

impl Deref for Shown {
    type Target = broadcast::Receiver<Arc<Event>>;
    fn deref(&self) -> &Self::Target {
        &self.rx
    }
}

impl DerefMut for Shown {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.rx
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Default for Bus {
    fn default() -> Self {
        Bus::new()
    }
}
