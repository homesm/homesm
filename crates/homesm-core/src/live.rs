//! Live values, such as the positions a radar reports (the catalogue's
//! `live`, docs/contracts/capabilities.md, "People's positions"): kept in
//! memory only, never written to `state.db`, history or the activity log,
//! not used by rules, and passed on to screens at most every
//! [`LIVE_EVERY_MS`], the latest of each value. A device that sent live
//! readings in the last [`LIVE_EVERY_MS`] has an entry here with one exact
//! timer, which sends what came meanwhile; a device that sent none goes.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

pub use homesm_base::catalogue::LIVE_EVERY_MS;
use tokio::time::Instant;

use crate::core::{Core, lock};
use crate::model::{ValueKey, ValueState};
use crate::readings::{Reading, Readings};

/// The devices that sent live readings in the last [`LIVE_EVERY_MS`]:
/// at most one entry per device of the home, each holding at most one
/// reading per live value of the device.
#[derive(Debug, Default)]
pub struct Live {
    held: HashMap<String, Held>,
}

#[derive(Debug, Default)]
struct Held {
    /// The topics that carry the device's readings.
    topics: Vec<String>,
    /// The latest reading of each value since the last send.
    readings: BTreeMap<ValueKey, ValueState>,
}

fn every() -> Duration {
    Duration::from_millis(LIVE_EVERY_MS)
}

/// Live readings of one device, as the API shows them: sent now when the
/// device sent none in the last [`LIVE_EVERY_MS`], otherwise held for the
/// device's timer, the latest of each value kept.
pub fn pass_on(
    core: &Arc<Core>,
    device: &str,
    topics: Vec<String>,
    readings: BTreeMap<ValueKey, ValueState>,
) {
    if readings.is_empty() {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        send(core, device, topics, &readings);
        return;
    };
    {
        let mut live = lock(&core.live);
        if let Some(h) = live.held.get_mut(device) {
            h.topics = topics;
            h.readings.extend(readings);
            return;
        }
        live.held.insert(device.to_owned(), Held::default());
    }
    send(core, device, topics, &readings);
    let core = Arc::clone(core);
    let device = device.to_owned();
    rt.spawn(async move {
        let mut at = Instant::now() + every();
        loop {
            tokio::time::sleep_until(at).await;
            let sent = {
                let mut live = lock(&core.live);
                match live.held.get_mut(&device) {
                    Some(h) if !h.readings.is_empty() => {
                        Some((h.topics.clone(), std::mem::take(&mut h.readings)))
                    }
                    _ => {
                        live.held.remove(&device);
                        None
                    }
                }
            };
            let Some((topics, readings)) = sent else {
                return;
            };
            send(&core, &device, topics, &readings);
            at += every();
        }
    });
}

/// Tells the screens that are open: nothing in the core waits for a live
/// reading.
fn send(core: &Core, device: &str, topics: Vec<String>, readings: &BTreeMap<ValueKey, ValueState>) {
    if !core.bus.shown() {
        return;
    }
    let mut text = Readings::default();
    for (k, st) in readings {
        text.push(&k.1, &Reading(k, st));
    }
    core.bus.readings(device, topics, text);
}

#[cfg(test)]
mod tests;
