//! A module's networks as the core keeps them: the homes each serves, and
//! stopping, starting and restarting one (docs/contracts/api.md, "The homes
//! a network serves", "Stopping and starting a network"; module protocol,
//! "Stopping and starting a network").
//!
//! - **The homes a network serves** are kept by module and network in
//!   `home.db` (`network_home`) and in the model; a network without an entry
//!   serves every home. `PATCH /modules/{id}/networks/{network}` with
//!   `homes` (or null) chooses them, recorded as `network.changed` and
//!   undone like any change. A request for a home sees only the networks
//!   that serve it ([`for_asker`]), and is refused what is done on another
//!   home's ([`serves`]).
//! - **A new network serves the home it was set up in** ([`Claims`]): a
//!   conversation of `purpose` `network` started in a home, in an
//!   installation of several, notes the module's networks at its start;
//!   when it ends `done`, the networks that appeared since serve that home,
//!   also when the module reports them within [`AFTER_DONE_MS`] after.
//! - `POST /modules/{id}/networks/{network}/stop`, `/start`, `/restart`
//!   send the module `operation.start` with the kind `network_stop`,
//!   `network_start` or `network_restart` and the network's id as
//!   `options.network`, and answer `202` with the operation, which ends as
//!   the module reports it ([`crate::commands::module_operation`]). A
//!   network that serves one home alone is run by those with `configure`
//!   for it ([`may_run`]); any other needs what turning a module on and off
//!   needs.
//! - Stopping and starting are in the record of changes, without versions:
//!   the core keeps nothing of a network's state, so neither is undone.
//! - [`stopped`]: whether a pairing window would open on a stopped
//!   network, which is refused before the module is asked.
//! - **A network's map:** `POST /modules/{id}/networks/{network}/map` sends
//!   the module `operation.start` with the kind `network_map`; the
//!   operation's `map` when it is done is kept by module and network in
//!   memory ([`map_done`]), and `GET` gives it with HomeSM's device ids, the
//!   links the asker may not see left out and counted.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use homesm_base::time::now_ms;
use homesm_protocol::{self as proto, code, method};
use serde::{Deserialize, Deserializer};
use serde_json::{Value as Json, json};

use crate::api::{ApiError, Auth, Body, Principal, R, St, accepted, ok};
use crate::core::{Core, lock};
use crate::events::Topic;
use crate::model::{DeviceRec, Model, NetworkKey, Right};
use crate::ops::Op;

/// Set-up conversations of `purpose` `network` followed at once.
const CLAIMS: usize = 8;
/// How long after its end a conversation's new networks are still taken
/// as its own: a module may report a network it set up just after the
/// conversation's last step.
pub const AFTER_DONE_MS: i64 = 60_000;
/// Homes a network serves, at most: the homes of an installation.
const MAX_HOMES: usize = 50;
/// Kinds of radio network: a module that connects one of them alone has
/// networks of that kind even when it leaves `type` out.
const RADIO_KINDS: &[&str] = &["zigbee", "bluetooth", "thread", "matter", "zwave"];

pub fn routes() -> Router<Arc<Core>> {
    Router::new()
        .route("/modules/{id}/networks/{network}", patch(homes_patch))
        .route("/modules/{id}/networks/{network}/stop", post(stop))
        .route("/modules/{id}/networks/{network}/start", post(start))
        .route("/modules/{id}/networks/{network}/restart", post(restart))
        .route(
            "/modules/{id}/networks/{network}/map",
            get(map_get).post(map_read),
        )
}

// ------------------------------------------------------------------ the homes a network serves

/// Whether a module's network serves `home`.
pub fn serves(core: &Core, module: &str, network: &str, home: &str) -> bool {
    lock(&core.model).network_serves(module, network, home)
}

/// The one home a network serves, when it serves one alone.
fn alone(m: &Model, module: &str, network: &str) -> Option<String> {
    let h = m.network_homes.get(&(module.to_owned(), network.to_owned()))?;
    if h.len() == 1 {
        h.iter().next().cloned()
    } else {
        None
    }
}

/// Whether the asker may stop, start and restart a network: `configure`
/// for the home a network serves alone, the request's; for any other what
/// turning modules on and off needs.
pub(crate) fn may_run(core: &Core, p: &Principal, module: &str, network: &str) -> Result<(), ApiError> {
    let only = alone(&lock(&core.model), module, network);
    if only.as_deref() == Some(p.home.as_str()) {
        if p.is_admin() || p.rights.home >= Right::Configure {
            return Ok(());
        }
        return Err(ApiError::forbidden("you may not change the home's networks"));
    }
    p.need_installation(Right::Configure)
}

/// Whether the asker may put a network's radios in rooms: `configure` for
/// the home; in a building, for a network that does not serve the
/// request's home alone, `configure` for the installation.
pub(crate) fn may_place_radios(
    core: &Core,
    p: &Principal,
    module: &str,
    network: &str,
) -> Result<(), ApiError> {
    let only = alone(&lock(&core.model), module, network);
    if p.building && only.as_deref() != Some(p.home.as_str()) {
        return p.need_installation(Right::Configure);
    }
    if p.is_admin() || p.rights.home >= Right::Configure {
        Ok(())
    } else {
        Err(ApiError::forbidden("you may not change the home's networks"))
    }
}

/// The networks of a module that devices are on, by id: those with a kind,
/// or every one of a module that connects one kind of radio network alone.
fn device_networks<'a>(connects: &[&str], nets: impl Iterator<Item = (&'a str, bool)>) -> Vec<&'a str> {
    let alone = connects.len() == 1 && RADIO_KINDS.contains(&connects[0]);
    nets.filter(|(_, kind)| *kind || alone)
        .map(|(id, _)| id)
        .collect()
}

/// Whether a device is on a network: the one it names, else its module's
/// only network devices are on (`sole`).
fn is_on(d: &DeviceRec, network: &str, sole: Option<&str>) -> bool {
    match &d.info.network {
        Some(n) => n == network,
        None => sole == Some(network),
    }
}

/// How many devices of each home are on a module's network.
fn devices_by_home<'a>(
    m: &'a Model,
    module: &str,
    network: &str,
    sole: Option<&str>,
) -> HashMap<&'a str, usize> {
    let mut out: HashMap<&str, usize> = HashMap::new();
    for d in m.devices.values() {
        if d.module == module && is_on(d, network, sole) {
            *out.entry(d.home.as_str()).or_insert(0) += 1;
        }
    }
    out
}

/// What a home's card says of a network, how many devices, with several
/// homes here: those of this home alone, as another home's are not its
/// business; the module's own count while its devices do not say what they
/// are on. `None`: the network is not the home's, which has none of its
/// devices and was not chosen for it.
pub(crate) fn on_card(
    m: &Model,
    module: &str,
    network: &str,
    sole: Option<&str>,
    home: &str,
) -> Option<Option<usize>> {
    let counts = devices_by_home(m, module, network, sole);
    match counts.get(home) {
        Some(n) => Some(Some(*n)),
        None if m
            .network_homes
            .contains_key(&(module.to_owned(), network.to_owned())) =>
        {
            Some(Some(0))
        }
        None if counts.is_empty() => Some(None),
        None => None,
    }
}

/// The sole network devices of a module are on, from the core's record of it.
fn sole_network(core: &Core, module: &str) -> Option<String> {
    sole_of(lock(&core.host.mods).get(module)?)
}

/// The sole network devices of a module are on.
pub(crate) fn sole_of(m: &crate::host::ModRt) -> Option<String> {
    let connects: Vec<&str> = m.connects.iter().map(String::as_str).collect();
    let on = device_networks(
        &connects,
        m.networks.iter().map(|n| (n.id.as_str(), n.kind.is_some())),
    );
    match on.as_slice() {
        [only] => Some((*only).to_owned()),
        _ => None,
    }
}

/// The homes the asker sees and those they may open, for [`for_asker`].
struct View<'a> {
    m: &'a Model,
    home: &'a str,
    homes: Vec<String>,
    /// The homes `GET /installation` shows the asker.
    seen: BTreeSet<String>,
    /// The homes the asker may open.
    open: BTreeSet<String>,
}

impl View<'_> {
    fn module(&self, module: &mut Json) {
        let id = module["id"].as_str().unwrap_or_default().to_owned();
        let connects: Vec<String> = module["connects"]
            .as_array()
            .map(|a| a.iter().filter_map(Json::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let Some(nets) = module.get_mut("networks").and_then(Json::as_array_mut) else {
            return;
        };
        let sole = {
            let c: Vec<&str> = connects.iter().map(String::as_str).collect();
            let on = device_networks(
                &c,
                nets.iter()
                    .map(|n| (n["id"].as_str().unwrap_or_default(), n.get("type").is_some())),
            );
            match on.as_slice() {
                [only] => Some((*only).to_owned()),
                _ => None,
            }
        };
        nets.retain(|n| {
            self.m
                .network_serves(&id, n["id"].as_str().unwrap_or_default(), self.home)
        });
        for n in nets.iter_mut() {
            self.network(&id, sole.as_deref(), n);
        }
    }

    fn network(&self, module: &str, sole: Option<&str>, n: &mut Json) {
        let nid = n["id"].as_str().unwrap_or_default().to_owned();
        let entry = self.m.network_homes.get(&(module.to_owned(), nid.clone()));
        let served: Vec<&String> = self
            .homes
            .iter()
            .filter(|h| entry.is_none_or(|e| e.contains(*h)))
            .collect();
        if entry.is_some() {
            let seen: Vec<&String> = served
                .iter()
                .copied()
                .filter(|h| self.seen.contains(*h))
                .collect();
            let others = served.len() - seen.len();
            n["homes"] = json!(seen);
            if others > 0 {
                n["other_homes"] = json!(others);
            }
        }
        if served.iter().any(|h| !self.seen.contains(*h))
            && let Some(o) = n.as_object_mut()
        {
            o.remove("devices");
        }
        let open: Vec<&String> = served
            .iter()
            .copied()
            .filter(|h| self.open.contains(*h))
            .collect();
        if open.len() > 1 {
            let counts = devices_by_home(self.m, module, &nid, sole);
            let list: Vec<Json> = open
                .iter()
                .map(|h| {
                    json!({
                        "home": h, "name": self.m.home_name(h),
                        "devices": counts.get(h.as_str()).copied().unwrap_or(0),
                    })
                })
                .collect();
            n["devices_by_home"] = json!(list);
        }
        for r in n
            .get_mut("radios")
            .and_then(Json::as_array_mut)
            .into_iter()
            .flatten()
        {
            let elsewhere = r["place"]
                .as_str()
                .is_some_and(|pl| self.m.place_home(pl) != Some(self.home));
            if elsewhere && let Some(o) = r.as_object_mut() {
                o.remove("place");
            }
        }
    }
}

/// Modules as the asker's home sees them: an array of `Module`s or one.
/// With several homes, only the networks that serve the request's home,
/// each with the homes it serves that the asker sees, how many more, and
/// for an asker who may open more than one of them its devices in each;
/// the module's count of devices on it only for an asker who sees every
/// home it serves, and a radio's room only in that room's home. With one
/// home, nothing changes.
pub fn for_asker(core: &Core, p: &Principal, modules: &mut Json) {
    let m = lock(&core.model);
    let homes: Vec<String> = m.homes().iter().map(|h| h.id.clone()).collect();
    if homes.len() <= 1 {
        return;
    }
    let mut open: BTreeSet<String> = crate::installation::homes_for(&m, &p.person, &p.rights)
        .into_iter()
        .collect();
    open.insert(p.home.clone());
    let seen = if p.building && p.installation >= Right::See {
        homes.iter().cloned().collect()
    } else {
        open.clone()
    };
    let v = View {
        m: &m,
        home: &p.home,
        homes,
        seen,
        open,
    };
    match modules {
        Json::Array(list) => list.iter_mut().for_each(|x| v.module(x)),
        x => v.module(x),
    }
}

/// A field that is present, null included.
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Json>, D::Error> {
    Json::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NetworkChange {
    /// The homes it serves; null for every home.
    #[serde(default, deserialize_with = "present")]
    homes: Option<Json>,
}

fn unknown() -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid",
        "the module reports no such network",
    )
}

/// The homes asked for, in the order asked: none for every home.
fn wanted_homes(homes: Option<Json>) -> Result<Option<Vec<String>>, ApiError> {
    let list = match homes {
        Some(Json::Null) => return Ok(None),
        Some(Json::Array(list)) => list,
        _ => {
            return Err(ApiError::invalid(
                "/homes",
                "a list of homes, or null for every home",
            ));
        }
    };
    let mut out = Vec::with_capacity(list.len());
    for (i, h) in list.iter().enumerate() {
        let h = h
            .as_str()
            .ok_or_else(|| ApiError::invalid(format!("/homes/{i}"), "a home's id"))?;
        out.push(h.to_owned());
    }
    if out.is_empty() {
        return Err(ApiError::invalid(
            "/homes",
            "at least one home, or null for every home",
        ));
    }
    if out.len() > MAX_HOMES {
        return Err(ApiError::invalid("/homes", "at most 50 homes"));
    }
    Ok(Some(out))
}

/// Chooses the homes a network serves, or every home (null).
async fn homes_patch(
    State(core): St,
    Auth(p): Auth,
    Path((id, network)): Path<(String, String)>,
    Body(b): Body<NetworkChange>,
) -> R {
    p.need_installation(Right::Configure)?;
    let wanted = wanted_homes(b.homes)?;
    let reported = {
        let mods = lock(&core.host.mods);
        let m = mods.get(&id).ok_or_else(|| ApiError::not_found("module"))?;
        m.networks.iter().any(|n| n.id == network)
    };
    if !reported {
        return Err(unknown());
    }
    let sole = sole_network(&core, &id);
    let wanted = {
        let m = lock(&core.model);
        if let Some((i, h)) = wanted.iter().flatten().enumerate().find(|(_, h)| !m.is_home(h)) {
            return Err(ApiError::invalid(
                format!("/homes/{i}"),
                format!("{h} is not a home of this installation"),
            ));
        }
        let wanted: Option<BTreeSet<String>> = wanted.map(|l| l.into_iter().collect());
        // A home that has devices on it keeps it.
        let counts = devices_by_home(&m, &id, &network, sole.as_deref());
        let homes = m.homes();
        if let Some(set) = &wanted
            && let Some(h) = homes
                .iter()
                .find(|h| !set.contains(&h.id) && counts.get(h.id.as_str()).is_some_and(|c| *c > 0))
        {
            return Err(ApiError::conflict(format!(
                "devices of {} are on this network: move them to a home it serves, or remove them, first",
                m.home_name(&h.id)
            )));
        }
        // With one home, every network serves it.
        match wanted {
            Some(set) if homes.len() == 1 && set.contains(&homes[0].id) => None,
            w => w,
        }
    };
    let key: NetworkKey = (id.clone(), network.clone());
    let (k2, w2, by) = (key.clone(), wanted.clone(), p.person.clone());
    core.db
        .call(move |dbs| {
            let subject = crate::model::network_subject(&k2.0, &k2.1);
            let before = crate::changes::snap(&dbs.home, "network", &subject);
            let tx = dbs.home.unchecked_transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "DELETE FROM network_home WHERE module = ?1 AND network = ?2",
                rusqlite::params![k2.0, k2.1],
            )
            .map_err(|e| e.to_string())?;
            for h in w2.iter().flatten() {
                tx.execute(
                    "INSERT INTO network_home (module, network, home) VALUES (?1, ?2, ?3)",
                    rusqlite::params![k2.0, k2.1, h],
                )
                .map_err(|e| e.to_string())?;
            }
            crate::changes::record(&tx, Some(&by), "network.changed", &subject, before)?;
            tx.commit().map_err(|e| e.to_string())
        })
        .await?;
    {
        let mut m = lock(&core.model);
        match wanted {
            Some(set) => m.network_homes.insert(key, set),
            None => m.network_homes.remove(&key),
        };
    }
    let mut j = core
        .host
        .json(&core, &id)
        .ok_or_else(|| ApiError::not_found("module"))?;
    core.bus.send(Topic::Modules, json!([j.clone()]));
    for_asker(&core, &p, &mut j);
    ok(j)
}

/// Gives networks to the one home that set them up.
fn give(core: &Core, module: &str, networks: &[String], home: &str) {
    if networks.is_empty() {
        return;
    }
    {
        let mut m = lock(&core.model);
        if !m.is_home(home) || m.homes().len() <= 1 {
            return;
        }
        for n in networks {
            m.network_homes
                .insert((module.to_owned(), n.clone()), BTreeSet::from([home.to_owned()]));
        }
    }
    let (module2, list, home2) = (module.to_owned(), networks.to_vec(), home.to_owned());
    core.db.post(move |dbs| {
        for n in &list {
            let r = dbs
                .home
                .execute(
                    "DELETE FROM network_home WHERE module = ?1 AND network = ?2",
                    rusqlite::params![module2, n],
                )
                .and_then(|_| {
                    dbs.home.execute(
                        "INSERT INTO network_home (module, network, home) VALUES (?1, ?2, ?3)",
                        rusqlite::params![module2, n, home2],
                    )
                });
            if let Err(e) = r {
                tracing::warn!("giving network {n} of {module2} to {home2}: {e}");
            }
        }
    });
    tracing::info!("networks {networks:?} of {module}, set up in {home}, serve it");
    if let Some(j) = core.host.json(core, module) {
        core.bus.send(Topic::Modules, json!([j]));
    }
}

/// Forgets the homes of networks that are gone for good: a module whose
/// health is `ok` no longer reports them (they were removed).
pub fn drop_gone(core: &Core, module: &str, networks: &[proto::Network]) {
    let gone: Vec<NetworkKey> = lock(&core.model)
        .network_homes
        .keys()
        .filter(|k| k.0 == module && !networks.iter().any(|n| n.id == k.1))
        .cloned()
        .collect();
    if gone.is_empty() {
        return;
    }
    {
        let mut m = lock(&core.model);
        for k in &gone {
            m.network_homes.remove(k);
        }
    }
    core.db.post(move |dbs| {
        for (m, n) in &gone {
            if let Err(e) = dbs.home.execute(
                "DELETE FROM network_home WHERE module = ?1 AND network = ?2",
                rusqlite::params![m, n],
            ) {
                tracing::warn!("forgetting the homes of network {n} of {m}: {e}");
            }
        }
    });
}

/// A home removed: it leaves every network's homes, and a network it alone
/// used serves the first home; with one home left, no network keeps any.
/// On the writer thread, in the removal's transaction.
pub fn forget_home(tx: &rusqlite::Connection, home: &str, one_left: bool) -> Result<(), String> {
    if one_left {
        tx.execute("DELETE FROM network_home", [])
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    tx.execute(
        "UPDATE network_home SET home = ?2 WHERE home = ?1 AND NOT EXISTS
           (SELECT 1 FROM network_home o WHERE o.module = network_home.module
            AND o.network = network_home.network AND o.home != ?1)",
        rusqlite::params![home, crate::model::FIRST_HOME],
    )
    .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM network_home WHERE home = ?1", [home])
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The model's side of [`forget_home`].
pub fn forget_home_in(m: &mut Model, home: &str, one_left: bool) {
    if one_left {
        m.network_homes.clear();
        return;
    }
    for set in m.network_homes.values_mut() {
        if set.remove(home) && set.is_empty() {
            set.insert(crate::model::FIRST_HOME.to_owned());
        }
    }
}

// ------------------------------------------------------------------ a new network's home

/// A conversation that sets a network up in a home.
#[derive(Debug, Clone)]
struct Claim {
    module: String,
    flow: String,
    home: String,
    /// The module's networks when it started.
    before: BTreeSet<String>,
    started: i64,
    /// When it ended `done`.
    done: Option<i64>,
}

/// Set-up conversations of `purpose` `network` in an installation of
/// several homes, at most [`CLAIMS`]: the networks that appear by their
/// end serve their home.
#[derive(Debug, Default)]
pub struct Claims {
    list: Vec<Claim>,
}

/// The ids of a module's networks now.
fn ids(core: &Core, module: &str) -> BTreeSet<String> {
    lock(&core.host.mods)
        .get(module)
        .map(|m| m.networks.iter().map(|n| n.id.clone()).collect())
        .unwrap_or_default()
}

/// A set-up conversation started in `home`: one that sets a network up is
/// followed, with the module's networks now, in an installation of
/// several homes; `step` is the module's first answer.
pub fn began(core: &Core, module: &str, flow: &str, home: &str, step: &Json) {
    let purpose = lock(&core.host.mods).get(module).and_then(|m| {
        m.setup
            .iter()
            .find(|f| f.id == flow)
            .and_then(|f| f.purpose.clone())
    });
    if purpose.as_deref() != Some(proto::purpose::NETWORK) || lock(&core.model).homes().len() <= 1 {
        return;
    }
    let Some(id) = step["flow_id"].as_str() else {
        return;
    };
    let before = ids(core, module);
    let now = now_ms();
    {
        let mut c = lock(&core.new_networks);
        c.list
            .retain(|x| x.flow != id && now - x.started < crate::installation::FLOW_MS);
        if c.list.len() >= CLAIMS {
            c.list.remove(0);
        }
        c.list.push(Claim {
            module: module.to_owned(),
            flow: id.to_owned(),
            home: home.to_owned(),
            before,
            started: now,
            done: None,
        });
    }
    followed(core, module, None, step);
}

/// A step of a set-up conversation: a module may answer under a new id
/// (`was` is the one it was asked with). A `done` step ends a followed
/// conversation, and the networks that appeared since it started serve its
/// home.
pub fn followed(core: &Core, module: &str, was: Option<&str>, step: &Json) {
    let Some(id) = step["flow_id"].as_str() else {
        return;
    };
    let done = step["step"]["kind"] == "done";
    {
        let mut c = lock(&core.new_networks);
        let Some(x) = c
            .list
            .iter_mut()
            .find(|x| x.module == module && (x.flow == id || was.is_some_and(|w| x.flow == w)))
        else {
            return;
        };
        x.flow = id.to_owned();
        if done {
            x.done = Some(now_ms());
        }
    }
    if done {
        settle(core, module);
    }
}

/// The module's networks changed: those that appeared for a conversation
/// that ended a moment ago serve its home.
pub fn health_changed(core: &Core, module: &str) {
    let any = lock(&core.new_networks)
        .list
        .iter()
        .any(|x| x.module == module && x.done.is_some());
    if any {
        settle(core, module);
    }
}

/// Gives the networks that appeared for each conversation of the module
/// that ended to its home; forgets conversations long ended or left.
fn settle(core: &Core, module: &str) {
    let now_ids = ids(core, module);
    let now = now_ms();
    let ended: Vec<Claim> = {
        let mut c = lock(&core.new_networks);
        c.list.retain(|x| match x.done {
            Some(d) => now - d <= AFTER_DONE_MS,
            None => now - x.started < crate::installation::FLOW_MS,
        });
        c.list
            .iter()
            .filter(|x| x.module == module && x.done.is_some())
            .cloned()
            .collect()
    };
    for x in ended {
        let fresh: Vec<String> = {
            let m = lock(&core.model);
            now_ids
                .difference(&x.before)
                .filter(|n| !m.network_homes.contains_key(&(module.to_owned(), (*n).clone())))
                .cloned()
                .collect()
        };
        if fresh.is_empty() {
            continue;
        }
        lock(&core.new_networks).list.retain(|c| c.flow != x.flow);
        give(core, module, &fresh, &x.home);
    }
}

/// A removed home sets nothing up.
pub fn forget_claims(core: &Core, home: &str) {
    lock(&core.new_networks).list.retain(|x| x.home != home);
}

// ------------------------------------------------------------------ stopping and starting

async fn stop(State(core): St, Auth(p): Auth, Path((id, network)): Path<(String, String)>) -> R {
    control(&core, &p, &id, &network, proto::OperationKind::NetworkStop).await
}

async fn start(State(core): St, Auth(p): Auth, Path((id, network)): Path<(String, String)>) -> R {
    control(&core, &p, &id, &network, proto::OperationKind::NetworkStart).await
}

async fn restart(State(core): St, Auth(p): Auth, Path((id, network)): Path<(String, String)>) -> R {
    control(&core, &p, &id, &network, proto::OperationKind::NetworkRestart).await
}

/// Asks the module to stop, start or restart one of its networks.
async fn control(core: &Arc<Core>, p: &Principal, id: &str, network: &str, kind: proto::OperationKind) -> R {
    may_run(core, p, id, network)?;
    let net = {
        let mods = lock(&core.host.mods);
        let m = mods.get(id).ok_or_else(|| ApiError::not_found("module"))?;
        m.networks.iter().find(|n| n.id == network).cloned()
    };
    let net = net
        .filter(|_| serves(core, id, network, &p.home))
        .ok_or_else(unknown)?;
    if !net.control {
        return Err(ApiError::conflict(
            "the module does not stop and start this network",
        ));
    }
    let kind_name = match kind {
        proto::OperationKind::NetworkStop => "network_stop",
        proto::OperationKind::NetworkStart => "network_start",
        _ => "network_restart",
    };
    let mut op = Op::new(kind_name, p.cause(), Some(p.person.clone()));
    op.module = Some(id.to_owned());
    let opid = op.id.clone();
    lock(&core.ops).insert(op);
    let params = json!({ "op": opid, "kind": kind, "options": { "network": network } });
    if let Err(e) = core.host.call(id, method::OPERATION_START, params, 5000).await {
        crate::commands::finish(core, &opid, "failed", None, Some(e.message.clone()));
        return Err(match e.code {
            code::UNKNOWN_DEVICE => unknown(),
            code::UNSUPPORTED_COMMAND | code::BUSY => ApiError::conflict(e.message),
            _ => ApiError::module(e),
        });
    }
    let what = match kind {
        proto::OperationKind::NetworkStop => Some("network.stopped"),
        proto::OperationKind::NetworkStart => Some("network.started"),
        _ => None,
    };
    if let Some(what) = what {
        let subject = crate::model::network_subject(id, network);
        let name = net.title.clone().unwrap_or_else(|| network.to_owned());
        let by = p.person.clone();
        core.db
            .call(move |dbs| {
                crate::db::record_change(&dbs.home, Some(&by), what, Some(&subject), None, Some(&name))
            })
            .await?;
    }
    let j = lock(&core.ops).get(&opid).map(Op::json).unwrap_or(Json::Null);
    accepted(j)
}

// ------------------------------------------------------------------ the map

/// Asks the module to read who hears whom on one of its networks.
async fn map_read(State(core): St, Auth(p): Auth, Path((id, network)): Path<(String, String)>) -> R {
    may_run(&core, &p, &id, &network)?;
    let net = {
        let mods = lock(&core.host.mods);
        let m = mods.get(&id).ok_or_else(|| ApiError::not_found("module"))?;
        m.networks.iter().find(|n| n.id == network).cloned()
    };
    let net = net
        .filter(|_| serves(&core, &id, &network, &p.home))
        .ok_or_else(unknown)?;
    if !net.map {
        return Err(ApiError::conflict("the module does not read this network's map"));
    }
    if net.state != proto::NetworkState::Running {
        return Err(ApiError::conflict(
            "the network does not run, so its map cannot be read",
        ));
    }
    let reading = lock(&core.ops).iter().any(|o| {
        o.kind == "network_map"
            && !o.is_final()
            && o.module.as_deref() == Some(id.as_str())
            && o.args.as_ref().is_some_and(|a| a["network"] == network.as_str())
    });
    if reading {
        return Err(ApiError::conflict("the network's map is being read"));
    }
    let mut op = Op::new("network_map", p.cause(), Some(p.person.clone()));
    op.module = Some(id.clone());
    op.args = Some(json!({ "network": network }));
    let opid = op.id.clone();
    lock(&core.ops).insert(op);
    let params =
        json!({ "op": opid, "kind": proto::OperationKind::NetworkMap, "options": { "network": network } });
    if let Err(e) = core.host.call(&id, method::OPERATION_START, params, 5000).await {
        crate::commands::finish(&core, &opid, "failed", None, Some(e.message.clone()));
        return Err(match e.code {
            code::UNKNOWN_DEVICE => unknown(),
            code::UNSUPPORTED_COMMAND | code::BUSY | code::NOT_READY => ApiError::conflict(e.message),
            _ => ApiError::module(e),
        });
    }
    let j = lock(&core.ops).get(&opid).map(Op::json).unwrap_or(Json::Null);
    accepted(j)
}

/// A module's `network_map` that is done: its map kept, before the
/// operation says so, so that whoever waits for it reads the new map.
pub fn map_done(core: &Core, module: &str, op: &Op, map: proto::NetworkMap) {
    let Some(network) = op.args.as_ref().and_then(|a| a["network"].as_str()) else {
        return;
    };
    let mut map = map;
    map.links.truncate(proto::MAX_MAP_LINKS);
    lock(&core.network_maps).insert((module.to_owned(), network.to_owned()), map);
}

/// The network's map as last read, with HomeSM's device ids.
async fn map_get(State(core): St, Auth(p): Auth, Path((id, network)): Path<(String, String)>) -> R {
    let known = lock(&core.host.mods)
        .get(&id)
        .ok_or_else(|| ApiError::not_found("module"))?
        .networks
        .iter()
        .any(|n| n.id == network);
    if !known || !serves(&core, &id, &network, &p.home) {
        return Err(unknown());
    }
    let map = lock(&core.network_maps)
        .get(&(id.clone(), network.clone()))
        .cloned()
        .ok_or_else(|| ApiError::not_found("map: not read since HomeSM started"))?;
    let m = lock(&core.model);
    let end = |e: &proto::MapEnd| -> Option<Json> {
        match e {
            proto::MapEnd::Radio(r) => Some(json!({ "radio": r })),
            proto::MapEnd::Device(d) => {
                let did = m.device_id_for(&id, d)?;
                (p.device_right(&m, did) >= Right::See).then(|| json!({ "device": did }))
            }
        }
    };
    let mut hidden = 0usize;
    let links: Vec<Json> = map
        .links
        .iter()
        .filter_map(|l| {
            let (Some(from), Some(to)) = (end(&l.from), end(&l.to)) else {
                hidden += 1;
                return None;
            };
            let mut v = json!({ "from": from, "to": to });
            if let Some(q) = l.lqi {
                v["lqi"] = json!(q);
            }
            if let Some(r) = &l.relation {
                v["relation"] = json!(r);
            }
            Some(v)
        })
        .collect();
    let mut v = json!({
        "read_at": homesm_base::time::format_rfc3339(map.read_at),
        "links": links,
        "hidden": hidden,
    });
    if map.truncated {
        v["truncated"] = json!(true);
    }
    ok(v)
}

/// Whether the network a pairing window would open on is stopped: the one
/// named, or the module's only network that pairs.
pub fn stopped(core: &Core, module: &str, network: Option<&str>) -> bool {
    let mods = lock(&core.host.mods);
    let Some(m) = mods.get(module) else {
        return false;
    };
    let net = match network {
        Some(n) => m.networks.iter().find(|x| x.id == n),
        None => {
            let mut pairing = m.networks.iter().filter(|x| x.pairing);
            match (pairing.next(), pairing.next()) {
                (Some(only), None) => Some(only),
                _ => None,
            }
        }
    };
    net.is_some_and(|n| n.state == proto::NetworkState::Stopped)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use homesm_protocol::{self as proto, connects};
    use serde_json::{Value as Json, json};

    use crate::api::tests::{As, call, home, person, session};
    use crate::core::lock;
    use crate::model::{Right, Rights};

    /// What is refused before the module is asked, and the module that does
    /// not run: no right, no such module or network, a network without
    /// `control`, a pairing window on a stopped network.
    #[tokio::test]
    async fn stopping_a_network_is_refused_without_the_right_the_network_or_control() {
        let h = home().await;
        let c = &h.core;
        let amy = session(c, &person(c, "amy", Rights::administrator()).await);
        let eva = session(
            c,
            &person(
                c,
                "eva",
                Rights {
                    home: Right::Configure,
                    ..Default::default()
                },
            )
            .await,
        );
        {
            let mut mods = lock(&c.host.mods);
            let m = mods.get_mut("sim").unwrap();
            m.networks = vec![
                proto::Network::new("zb", proto::NetworkState::Running)
                    .kind(connects::ZIGBEE, "Zigbee network")
                    .pairing(true)
                    .control(true),
                proto::Network::new("bt", proto::NetworkState::Running)
                    .kind(connects::BLUETOOTH, "Bluetooth"),
            ];
        }
        let ask = |who: &str, path: &str| {
            let (c, who, path) = (c.clone(), who.to_owned(), path.to_owned());
            async move { call(&c, As::Cookie(&who), None, "POST", &path, None, &[]).await }
        };
        for verb in ["stop", "start", "restart"] {
            let r = ask(&eva, &format!("/modules/sim/networks/zb/{verb}")).await;
            assert_eq!(
                (r.status, r.code()),
                (StatusCode::FORBIDDEN, "forbidden"),
                "{}",
                r.json
            );
            let r = ask(&amy, &format!("/modules/nope/networks/zb/{verb}")).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
            let r = ask(&amy, &format!("/modules/sim/networks/nowhere/{verb}")).await;
            assert_eq!(
                (r.status, r.code()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
                "{}",
                r.json
            );
            let r = ask(&amy, &format!("/modules/sim/networks/bt/{verb}")).await;
            assert_eq!(
                (r.status, r.code()),
                (StatusCode::CONFLICT, "conflict"),
                "{}",
                r.json
            );
            // The module does not run here: it cannot be asked.
            let r = ask(&amy, &format!("/modules/sim/networks/zb/{verb}")).await;
            assert_eq!(
                (r.status, r.code()),
                (StatusCode::SERVICE_UNAVAILABLE, "module_unavailable"),
                "{}",
                r.json
            );
        }
        // Nothing was done, so nothing is in the record of changes, and the
        // operations that could not start ended failed.
        let r = call(c, As::Cookie(&amy), None, "GET", "/changes", None, &[]).await;
        let list = r.json["entries"].as_array().cloned().unwrap_or_default();
        assert!(
            !list
                .iter()
                .any(|x| x["what"].as_str().is_some_and(|w| w.starts_with("network."))),
            "{}",
            r.json
        );
        let ops: Vec<(String, String)> = lock(&c.ops)
            .iter()
            .filter(|o| o.kind.starts_with("network_"))
            .map(|o| (o.kind.clone(), o.state.clone()))
            .collect();
        assert_eq!(ops.len(), 3, "{ops:?}");
        assert!(ops.iter().all(|(_, s)| s == "failed"), "{ops:?}");

        // A pairing window on a stopped network is refused before the module is asked.
        if let Some(m) = lock(&c.host.mods).get_mut("sim") {
            m.networks[0].state = proto::NetworkState::Stopped;
        }
        for body in [json!({ "network": "zb" }), json!({})] {
            let r = call(
                c,
                As::Cookie(&amy),
                None,
                "POST",
                "/modules/sim/pairing",
                Some(body),
                &[],
            )
            .await;
            assert_eq!(
                (r.status, r.code()),
                (StatusCode::CONFLICT, "conflict"),
                "{}",
                r.json
            );
        }
    }

    // ------------------------------------------------------------------ the homes a network serves

    /// The simulated module, not running, with two Zigbee networks that
    /// devices name, and the conversation that sets one up.
    fn two_networks(c: &crate::core::Core) {
        let mut mods = lock(&c.host.mods);
        let m = mods.get_mut("sim").unwrap();
        m.connects = vec![connects::ZIGBEE.into()];
        m.setup =
            vec![proto::SetupFlow::new("zigbee", "Set up a Zigbee network").purpose(proto::purpose::NETWORK)];
        m.networks = vec![
            proto::Network::new("zb", proto::NetworkState::Running)
                .kind(connects::ZIGBEE, "Zigbee network")
                .radio(proto::Radio::new(
                    "r1",
                    "SMHUB radio 1",
                    proto::NetworkState::Running,
                ))
                .pairing(true)
                .control(true)
                .devices(3),
            proto::Network::new("zb2", proto::NetworkState::Running)
                .kind(connects::ZIGBEE, "Zigbee network")
                .radio(proto::Radio::new(
                    "r2",
                    "SLZB-Ultima3 radio 1",
                    proto::NetworkState::Running,
                ))
                .pairing(true)
                .control(true)
                .devices(1),
        ];
    }

    /// A device of the simulated module on one of its networks, in `home`.
    fn on_network(c: &std::sync::Arc<crate::core::Core>, home: &str, id: &str, network: &str) -> String {
        lock(&c.adding).hint("sim", id, home);
        let d = proto::Device::new(
            id,
            vec![proto::Identifier::new("zigbee_ieee", id)],
            proto::Availability::Online,
            vec![proto::Part::new(
                "main",
                vec![proto::PartCapability::new("onoff")],
            )],
        )
        .kind("plug")
        .network(network);
        c.module_devices("sim", vec![d], false);
        lock(&c.model).device_id_for("sim", id).cloned().unwrap()
    }

    fn net<'a>(modules: &'a Json, id: &str) -> Option<&'a Json> {
        modules.as_array()?.iter().find(|m| m["id"] == "sim")?["networks"]
            .as_array()?
            .iter()
            .find(|n| n["id"] == id)
    }

    fn ids(modules: &Json) -> Vec<String> {
        modules
            .as_array()
            .and_then(|l| l.iter().find(|m| m["id"] == "sim"))
            .and_then(|m| m["networks"].as_array())
            .map(|l| {
                l.iter()
                    .filter_map(|n| n["id"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// With one home nothing changes: every network serves it, with nothing
    /// added; a list that names it is kept as every home, and the right to
    /// stop a network stays the administrator's.
    #[tokio::test]
    async fn one_home_answers_as_before() {
        let h = home().await;
        let c = &h.core;
        let amy = session(c, &person(c, "amy", Rights::administrator()).await);
        let eva = session(
            c,
            &person(
                c,
                "eva",
                Rights {
                    home: Right::Configure,
                    ..Default::default()
                },
            )
            .await,
        );
        two_networks(c);
        let r = call(c, As::Cookie(&amy), None, "GET", "/modules", None, &[]).await;
        assert_eq!(ids(&r.json), ["zb", "zb2"], "{}", r.json);
        let zb = net(&r.json, "zb").unwrap();
        assert!(
            zb.get("homes").is_none() && zb.get("devices_by_home").is_none(),
            "{zb}"
        );
        assert_eq!(zb["devices"], 3);
        let r = call(
            c,
            As::Cookie(&amy),
            None,
            "PATCH",
            "/modules/sim/networks/zb",
            Some(json!({ "homes": ["p_home"] })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        assert!(lock(&c.model).network_homes.is_empty());
        assert!(net(&json!([r.json]), "zb").unwrap().get("homes").is_none());
        let r = call(
            c,
            As::Cookie(&eva),
            None,
            "POST",
            "/modules/sim/networks/zb/stop",
            None,
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
    }

    /// Two homes: a network set up in the second is the second's alone,
    /// also when the module reports it after the conversation's end; the
    /// first home does not see it and is refused what is done on it.
    #[tokio::test]
    async fn a_network_set_up_in_a_home_is_that_homes() {
        let h = home().await;
        let c = &h.core;
        let amy = session(c, &person(c, "amy", Rights::administrator()).await);
        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "POST",
            "/installation/homes",
            Some(json!({ "name": "Garden flat" })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        two_networks(c);
        // zb2 is set up in the garden flat: its conversation started while
        // the module had zb alone.
        if let Some(m) = lock(&c.host.mods).get_mut("sim") {
            m.networks.truncate(1);
        }
        let first = json!({ "flow_id": "f_1", "step": { "kind": "choice", "title": "Choose the radio", "choices": [] } });
        super::began(c, "sim", "zigbee", "p_garden_flat", &first);
        // A conversation for a network that is not set up is not followed.
        super::began(
            c,
            "sim",
            "other",
            "p_home",
            &json!({ "flow_id": "f_2", "step": { "kind": "form" } }),
        );
        two_networks(c);
        super::followed(
            c,
            "sim",
            Some("f_1"),
            &json!({ "flow_id": "f_1", "step": { "kind": "done", "title": "Ready" } }),
        );
        assert_eq!(
            lock(&c.model)
                .network_homes
                .get(&("sim".into(), "zb2".into()))
                .cloned(),
            Some(["p_garden_flat".to_owned()].into())
        );
        assert_eq!(lock(&c.model).network_homes.len(), 1);

        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "GET",
            "/modules",
            None,
            &[],
        )
        .await;
        assert_eq!(ids(&r.json), ["zb"], "{}", r.json);
        let zb = net(&r.json, "zb").unwrap();
        // Every home's: no list, and both homes' devices for one who opens both.
        assert!(zb.get("homes").is_none(), "{zb}");
        assert_eq!(zb["devices_by_home"].as_array().map(Vec::len), Some(2), "{zb}");
        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "GET",
            "/homes/p_garden_flat/api/modules/sim",
            None,
            &[],
        )
        .await;
        assert_eq!(ids(&json!([r.json.clone()])), ["zb", "zb2"], "{}", r.json);
        let zb2 = net(&json!([r.json]), "zb2").unwrap().clone();
        assert_eq!(zb2["homes"], json!(["p_garden_flat"]));
        assert!(zb2.get("devices_by_home").is_none(), "{zb2}");

        // In the first home, zb2 is as a network the module does not report.
        for (path, body) in [
            ("/modules/sim/pairing", json!({ "network": "zb2" })),
            (
                "/modules/sim/setup",
                json!({ "flow": "zigbee", "network": "zb2" }),
            ),
        ] {
            let r = call(
                c,
                As::Cookie(&amy),
                Some("127.0.0.1"),
                "POST",
                path,
                Some(body),
                &[],
            )
            .await;
            assert_eq!(
                (r.status, r.code()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
                "{path}: {}",
                r.json
            );
            assert_eq!(r.json["error"]["field"], "/network", "{}", r.json);
        }
        for verb in ["stop", "start", "restart"] {
            let r = call(
                c,
                As::Cookie(&amy),
                Some("127.0.0.1"),
                "POST",
                &format!("/modules/sim/networks/zb2/{verb}"),
                None,
                &[],
            )
            .await;
            assert_eq!(
                (r.status, r.code()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
                "{}",
                r.json
            );
        }
        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "PATCH",
            "/modules/sim/networks/zb2/radios/r2",
            Some(json!({ "place": "p_hall" })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.json);
        // In the garden flat it runs into the module, which does not run here.
        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "POST",
            "/homes/p_garden_flat/api/modules/sim/networks/zb2/stop",
            None,
            &[],
        )
        .await;
        assert_eq!(r.code(), "module_unavailable", "{}", r.json);

        // A module that reports its new network a moment after the end.
        if let Some(m) = lock(&c.host.mods).get_mut("sim") {
            m.networks.truncate(1);
        }
        super::began(
            c,
            "sim",
            "zigbee",
            "p_home",
            &json!({ "flow_id": "f_3", "step": { "kind": "choice" } }),
        );
        super::followed(
            c,
            "sim",
            None,
            &json!({ "flow_id": "f_3", "step": { "kind": "done" } }),
        );
        assert!(
            lock(&c.model)
                .network_homes
                .contains_key(&("sim".into(), "zb2".into()))
        );
        if let Some(m) = lock(&c.host.mods).get_mut("sim") {
            m.networks.push(
                proto::Network::new("zb3", proto::NetworkState::Running)
                    .kind(connects::ZIGBEE, "Zigbee network"),
            );
        }
        super::health_changed(c, "sim");
        assert_eq!(
            lock(&c.model)
                .network_homes
                .get(&("sim".into(), "zb3".into()))
                .cloned(),
            Some(["p_home".to_owned()].into())
        );
        // The module, reporting ok without it, removed it: its homes go.
        let gone = lock(&c.host.mods)["sim"].networks[..1].to_vec();
        super::drop_gone(c, "sim", &gone);
        assert!(lock(&c.model).network_homes.is_empty());
    }

    /// Sharing: a network chosen for both homes is seen in both, each
    /// home's devices on it counted for one who opens both; one who opens
    /// the first home alone sees that it serves another, not which, nor its
    /// count of devices. Refusals, the record of changes and its undo.
    #[tokio::test]
    async fn a_network_is_shared_and_its_homes_chosen() {
        let h = home().await;
        let c = &h.core;
        let amy = session(c, &person(c, "amy", Rights::administrator()).await);
        let hall = session(
            c,
            &person(
                c,
                "hall",
                Rights {
                    places: [("p_hall".to_owned(), Right::Configure)].into(),
                    ..Default::default()
                },
            )
            .await,
        );
        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "POST",
            "/installation/homes",
            Some(json!({ "name": "Garden flat" })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        two_networks(c);
        on_network(c, "p_garden_flat", "0x01", "zb2");
        on_network(c, "p_home", "0x02", "zb");
        let patch = |who: &str, body: Json| {
            let (c, who) = (c.clone(), who.to_owned());
            async move {
                call(
                    &c,
                    As::Cookie(&who),
                    Some("127.0.0.1"),
                    "PATCH",
                    "/modules/sim/networks/zb2",
                    Some(body),
                    &[],
                )
                .await
            }
        };
        let r = patch(&amy, json!({ "homes": ["p_garden_flat"] })).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        // Refused: no right, nothing, an empty list, a home that is not one.
        let r = patch(&hall, json!({ "homes": null })).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
        for body in [json!({}), json!({ "homes": [] }), json!({ "homes": "p_home" })] {
            let r = patch(&amy, body.clone()).await;
            assert_eq!(
                (r.status, r.json["error"]["field"].as_str()),
                (StatusCode::UNPROCESSABLE_ENTITY, Some("/homes")),
                "{body}: {}",
                r.json
            );
        }
        let r = patch(&amy, json!({ "homes": ["p_zz", "p_home"] })).await;
        assert_eq!(
            (r.status, r.json["error"]["field"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("/homes/0")),
            "{}",
            r.json
        );
        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "PATCH",
            "/modules/sim/networks/nowhere",
            Some(json!({ "homes": null })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", r.json);
        // The garden flat has a device on it: it keeps it.
        let r = patch(&amy, json!({ "homes": ["p_home"] })).await;
        assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.json);

        // Shared with the first home, asked from it although it does not serve it yet.
        let r = patch(&amy, json!({ "homes": ["p_garden_flat", "p_home"] })).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        let zb2 = net(&json!([r.json]), "zb2").unwrap().clone();
        assert_eq!(zb2["homes"], json!(["p_home", "p_garden_flat"]));
        assert_eq!(
            zb2["devices_by_home"],
            json!([
                { "home": "p_home", "name": "Our home", "devices": 0 },
                { "home": "p_garden_flat", "name": "Garden flat", "devices": 1 },
            ])
        );
        assert_eq!(zb2["devices"], 1);
        // One who opens the first home alone.
        let r = call(
            c,
            As::Cookie(&hall),
            Some("127.0.0.1"),
            "GET",
            "/modules",
            None,
            &[],
        )
        .await;
        let zb2 = net(&r.json, "zb2").unwrap().clone();
        assert_eq!(
            (zb2["homes"].clone(), zb2["other_homes"].clone()),
            (json!(["p_home"]), json!(1)),
            "{zb2}"
        );
        assert!(
            zb2.get("devices_by_home").is_none() && zb2.get("devices").is_none(),
            "{zb2}"
        );
        let zb = net(&r.json, "zb").unwrap().clone();
        assert!(zb.get("devices").is_none() && zb.get("homes").is_none(), "{zb}");

        // The record of changes holds it, and an undo puts the flat's alone back.
        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "GET",
            "/changes",
            None,
            &[],
        )
        .await;
        let entry = r.json["entries"]
            .as_array()
            .and_then(|l| l.iter().find(|e| e["what"] == "network.changed"))
            .cloned()
            .unwrap_or(Json::Null);
        assert_eq!(
            entry["subject"],
            json!({ "kind": "network", "id": "sim/zb2", "name": "Zigbee network" }),
            "{entry}"
        );
        assert_eq!(entry["undo"], "possible", "{entry}");
        let cid = entry["id"].as_str().unwrap().to_owned();
        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "GET",
            &format!("/changes/{cid}"),
            None,
            &[],
        )
        .await;
        assert_eq!(
            r.json["after"],
            json!({ "format": 1, "homes": ["p_home", "p_garden_flat"] }),
            "{}",
            r.json
        );
        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "POST",
            &format!("/changes/{cid}/undo"),
            None,
            &[],
        )
        .await;
        assert!(r.status.is_success(), "{}", r.json);
        assert_eq!(
            lock(&c.model)
                .network_homes
                .get(&("sim".into(), "zb2".into()))
                .cloned(),
            Some(["p_garden_flat".to_owned()].into())
        );
        // Every home: no entry.
        let r = patch(&amy, json!({ "homes": null })).await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);
        assert!(lock(&c.model).network_homes.is_empty());
    }

    /// A network that serves one home alone is stopped by those with
    /// `configure` there; one that serves every home stays the
    /// administrator's. A home removed leaves its networks: one it alone
    /// used serves the first home, and with one home left none keeps any.
    #[tokio::test]
    async fn a_homes_own_network_is_its_to_run() {
        let h = home().await;
        let c = &h.core;
        let amy = session(c, &person(c, "amy", Rights::administrator()).await);
        let eva = session(
            c,
            &person(
                c,
                "eva",
                Rights {
                    home: Right::Configure,
                    ..Default::default()
                },
            )
            .await,
        );
        for name in ["Garden flat", "Cottage"] {
            let r = call(
                c,
                As::Cookie(&amy),
                Some("127.0.0.1"),
                "POST",
                "/installation/homes",
                Some(json!({ "name": name })),
                &[],
            )
            .await;
            assert_eq!(r.status, StatusCode::CREATED, "{}", r.json);
        }
        two_networks(c);
        let choose = |network: &str, homes: Json| {
            let (c, amy, network) = (c.clone(), amy.clone(), network.to_owned());
            async move {
                let r = call(
                    &c,
                    As::Cookie(&amy),
                    Some("127.0.0.1"),
                    "PATCH",
                    &format!("/modules/sim/networks/{network}"),
                    Some(json!({ "homes": homes })),
                    &[],
                )
                .await;
                assert_eq!(r.status, StatusCode::OK, "{}", r.json);
            }
        };
        choose("zb2", json!(["p_garden_flat"])).await;
        let ask = |path: &str| {
            let (c, eva, path) = (c.clone(), eva.clone(), path.to_owned());
            async move { call(&c, As::Cookie(&eva), Some("127.0.0.1"), "POST", &path, None, &[]).await }
        };
        let r = ask("/homes/p_garden_flat/api/modules/sim/networks/zb2/restart").await;
        assert_eq!(r.code(), "module_unavailable", "{}", r.json);
        let r = ask("/modules/sim/networks/zb/restart").await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.json);
        let r = call(
            c,
            As::Cookie(&eva),
            Some("127.0.0.1"),
            "PATCH",
            "/homes/p_garden_flat/api/modules/sim/networks/zb2/radios/r2",
            Some(json!({ "place": "" })),
            &[],
        )
        .await;
        assert_eq!(r.status, StatusCode::OK, "{}", r.json);

        // The garden flat goes: its network serves the first home.
        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "DELETE",
            "/installation/homes/p_garden_flat",
            None,
            &[],
        )
        .await;
        assert!(r.status.is_success(), "{}", r.json);
        assert_eq!(
            lock(&c.model)
                .network_homes
                .get(&("sim".into(), "zb2".into()))
                .cloned(),
            Some(["p_home".to_owned()].into())
        );
        let rows = |c: std::sync::Arc<crate::core::Core>| async move {
            c.db.call(|dbs| {
                dbs.home
                    .query_row(
                        "SELECT group_concat(network || ':' || home) FROM network_home",
                        [],
                        |r| r.get::<_, Option<String>>(0),
                    )
                    .map_err(|e| e.to_string())
            })
            .await
            .unwrap()
        };
        assert_eq!(rows(c.clone()).await.as_deref(), Some("zb2:p_home"));
        // The cottage goes too: one home, no entry.
        choose("zb", json!(["p_home", "p_cottage"])).await;
        let r = call(
            c,
            As::Cookie(&amy),
            Some("127.0.0.1"),
            "DELETE",
            "/installation/homes/p_cottage",
            None,
            &[],
        )
        .await;
        assert!(r.status.is_success(), "{}", r.json);
        assert!(lock(&c.model).network_homes.is_empty());
        assert_eq!(rows(c.clone()).await, None);
    }
}
