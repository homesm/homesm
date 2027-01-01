//! A home's package (`GET /package`, `HomePackageLine`): everything the
//! home is, a line each, with its history when asked. Written by one task
//! that reads its own read-only connections (home.db in one read
//! transaction, each week's history file, stats.db) a few rows at a time and
//! sends pieces of [`PIECE`] bytes, [`QUEUE`] waiting at most; never held
//! whole. No secret is in it: no password or its hash, second step, rights,
//! token or module's own data.

use std::path::{Path, PathBuf};

use axum::extract::{Query, State};
use axum::http::{HeaderValue, header};
use axum::response::IntoResponse;
use homesm_base::time::{format_rfc3339, now_ms};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value as Json, json};
use tokio::sync::mpsc;

use super::{FORMAT, PIECE, QUEUE, ROWS};
use crate::api::{Auth, R, St};
use crate::db::SAMPLE_BUCKET;
use crate::model::{FIRST_HOME, WAITING};

#[derive(Deserialize, Default)]
pub struct PackageQuery {
    history: Option<bool>,
}

type Tx = mpsc::Sender<Result<bytes::Bytes, std::io::Error>>;

/// Lines gathered into pieces; a piece goes when it is full.
struct Out {
    tx: Tx,
    buf: String,
    lines: usize,
}

impl Out {
    /// One line; false once the reader went away.
    fn line(&mut self, kind: &str, v: Json) -> bool {
        let mut o = serde_json::Map::new();
        o.insert(kind.to_owned(), v);
        let text = Json::Object(o).to_string();
        self.buf.push_str(&text);
        self.buf.push('\n');
        self.lines += 1;
        if self.buf.len() >= PIECE {
            return self.send();
        }
        true
    }
    fn send(&mut self) -> bool {
        if self.buf.is_empty() {
            return true;
        }
        let piece = std::mem::replace(&mut self.buf, String::with_capacity(PIECE + 4096));
        self.tx.blocking_send(Ok(bytes::Bytes::from(piece))).is_ok()
    }
}

pub async fn get(State(core): St, Auth(p): Auth, Query(q): Query<PackageQuery>) -> R {
    crate::api::need_session(&p)?;
    p.need_admin()?;
    let home = p.home.clone();
    let history = q.history.unwrap_or(false);
    let name = crate::core::lock(&core.model).home_name(&home);
    // What history is not written yet is in the files before they are read.
    if history {
        core.flush(true).await;
    }
    let (tx, rx) = mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(QUEUE);
    let data = core.cfg.data_dir.clone();
    let h2 = home.clone();
    tokio::task::spawn_blocking(move || {
        let mut out = Out {
            tx,
            buf: String::with_capacity(PIECE + 4096),
            lines: 0,
        };
        if let Err(e) = write(&data, &h2, history, &mut out) {
            tracing::warn!("the package of {h2}: {e}");
            // A package cut off has no `end`: the reader knows.
            let _ = out.send();
            return;
        }
        let lines = out.lines;
        out.line("end", json!({ "lines": lines }));
        out.send();
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|x| (x, rx)) });
    let mut resp = axum::body::Body::from_stream(stream).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    let slug = homesm_base::ids::slug(&name, 40);
    let slug = if slug.is_empty() { "home".to_owned() } else { slug };
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{slug}.homesm-home\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(resp)
}

fn e(e: rusqlite::Error) -> String {
    e.to_string()
}

/// Every line but `end`. Errors stop it where it is.
fn write(data: &Path, home: &str, history: bool, out: &mut Out) -> Result<(), String> {
    let c = crate::db::open_read(&data.join("home.db"))?;
    // One read transaction: the configuration as it is at one moment.
    c.execute_batch("BEGIN").map_err(e)?;
    let meta = |k: &str| -> Option<String> {
        c.query_row("SELECT value FROM meta WHERE key = ?1", params![k], |r| r.get(0))
            .ok()
    };
    let installation = meta("home_id").unwrap_or_default();
    let mut name: String = c
        .query_row("SELECT name FROM place WHERE id = ?1", params![home], |r| {
            r.get(0)
        })
        .map_err(|_| "the home is gone".to_owned())?;
    if home == FIRST_HOME
        && let Some(n) = meta("name").filter(|n| !n.is_empty())
    {
        name = n;
    }
    let mut head = json!({ "id": home, "name": name });
    let kind: Option<String> = c
        .query_row("SELECT kind FROM home WHERE id = ?1", params![home], |r| r.get(0))
        .ok();
    if let Some(k) = &kind {
        head["kind"] = json!(k);
    }
    // Whether energy is on in it, which the home it comes into takes
    // (energy/switch.rs); a package made before the switch says nothing.
    head["energy_on"] = json!(crate::energy::switch::snap(&c, home).is_some_and(|v| v["on"] == json!(true)));
    // Its own time zone and location; a home that uses the installation's
    // (the first always does) has none to carry.
    let own: Option<(Option<String>, Option<String>)> = c
        .query_row(
            "SELECT time_zone, location FROM home_time WHERE home = ?1",
            params![home],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()
        .filter(|_| home != FIRST_HOME);
    if let Some((zone, place)) = own {
        if let Some(z) = zone {
            head["time_zone"] = json!(z);
        }
        if let Some((a, b)) = place.as_deref().and_then(crate::model::parse_location) {
            head["location"] = json!({ "latitude": a, "longitude": b });
        }
    }
    if !out.line(
        "package",
        json!({
            "format": FORMAT, "made": format_rfc3339(now_ms()), "homesm": crate::this_build::version(),
            "installation": installation, "home": head, "history": history,
        }),
    ) {
        return Ok(());
    }
    // Places, parents first.
    {
        let mut st = c
            .prepare(
                "WITH RECURSIVE tree(id, depth) AS (
                    SELECT id, 0 FROM place WHERE id = ?1
                    UNION ALL SELECT p.id, t.depth + 1 FROM place p JOIN tree t ON p.parent = t.id WHERE t.depth < 16)
                 SELECT p.id, p.name, p.type, p.parent, p.ord, p.icon FROM place p JOIN tree t ON t.id = p.id
                 ORDER BY t.depth, p.ord, p.name",
            )
            .map_err(e)?;
        let rows = st
            .query_map(params![home], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })
            .map_err(e)?;
        for (id, pname, t, parent, ord, icon) in rows.flatten() {
            let mut v = json!({ "id": id, "name": if id == home { name.clone() } else { pname }, "type": t, "order": ord });
            if let Some(p) = parent {
                v["parent"] = json!(p);
            }
            if let Some(i) = icon {
                v["icon"] = json!(i);
            }
            if !out.line("place", v) {
                return Ok(());
            }
        }
    }
    // Devices, with what their module says of them.
    {
        let mut st = c
            .prepare(
                "SELECT d.id, d.module, d.module_device, d.name, d.kind, d.kind_declared_by, d.place, d.hidden,
                        d.added, d.info, d.parts, i.icon, m.parts, f.device IS NOT NULL
                 FROM device d LEFT JOIN device_icon i ON i.device = d.id
                   LEFT JOIN device_part_map m ON m.device = d.id
                   LEFT JOIN device_fixture f ON f.device = d.id
                   LEFT JOIN calendar k ON k.device = d.id
                 WHERE d.home = ?1 AND k.hidden_since IS NULL
                   AND (k.owner IS NULL OR coalesce(json_extract(k.shares, '$.package'), 0) = 1)
                 ORDER BY d.added, d.id",
            )
            .map_err(e)?;
        let mut rows = st.query(params![home]).map_err(e)?;
        while let Some(r) = rows.next().map_err(e)? {
            let id: String = r.get(0).map_err(e)?;
            let info: Json = serde_json::from_str(&r.get::<_, String>(9).map_err(e)?).unwrap_or(Json::Null);
            let mdev: String = r.get(2).map_err(e)?;
            // A device that waits names the hardware it waits for.
            let mdev = if mdev.starts_with(WAITING) {
                info["device"].as_str().unwrap_or_default().to_owned()
            } else {
                mdev
            };
            let mut v = json!({
                "id": id, "module": r.get::<_, String>(1).map_err(e)?, "module_device": mdev,
                "name": r.get::<_, String>(3).map_err(e)?, "kind": r.get::<_, String>(4).map_err(e)?,
                "hidden": r.get::<_, i64>(7).map_err(e)? != 0, "added": r.get::<_, i64>(8).map_err(e)?,
                "info": info,
                "parts": serde_json::from_str::<Json>(&r.get::<_, String>(10).map_err(e)?).unwrap_or(json!({})),
            });
            if let Some(k) = r.get::<_, Option<String>>(5).map_err(e)? {
                v["kind_declared_by"] = json!(k);
            }
            if let Some(p) = r.get::<_, Option<String>>(6).map_err(e)? {
                v["place"] = json!(p);
            }
            if let Some(i) = r.get::<_, Option<String>>(11).map_err(e)? {
                v["icon"] = json!(i);
            }
            if let Some(m) = r.get::<_, Option<String>>(12).map_err(e)? {
                v["part_map"] = serde_json::from_str(&m).unwrap_or(json!({}));
            }
            if r.get::<_, bool>(13).map_err(e)? {
                v["fixture"] = json!(true);
            }
            if !out.line("device", v) {
                return Ok(());
            }
        }
    }
    // Helpers' settings; lists' kinds, items and what they remember.
    if !rows_out(
        &c,
        out,
        "helper",
        "SELECT h.device, h.settings FROM helper h JOIN device d ON d.id = h.device WHERE d.home = ?1",
        home,
        |r| {
            Ok(json!({
                "device": r.get::<_, String>(0)?,
                "settings": serde_json::from_str::<Json>(&r.get::<_, String>(1)?).unwrap_or(Json::Null),
            }))
        },
    )? {
        return Ok(());
    }
    if !rows_out(
        &c,
        out,
        "list",
        "SELECT l.device, l.kind, l.is_default, l.more FROM list l JOIN device d ON d.id = l.device WHERE d.home = ?1",
        home,
        |r| {
            let mut v = json!({ "device": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)? });
            if r.get::<_, i64>(2)? != 0 {
                v["default"] = json!(true);
            }
            // Its own sections; a trip to the shops stays behind, and so do
            // the rewards waiting for an answer.
            if let Some(mut m) = r
                .get::<_, Option<String>>(3)?
                .and_then(|m| serde_json::from_str::<Json>(&m).ok())
            {
                if let Some(o) = m.as_object_mut() {
                    o.remove("trip");
                    crate::lists::more::packed_list(o);
                }
                if m.as_object().is_some_and(|o| !o.is_empty()) {
                    v["more"] = m;
                }
            }
            Ok(v)
        },
    )? {
        return Ok(());
    }
    if !rows_out(
        &c,
        out,
        "list_item",
        "SELECT i.list, i.id, i.text, i.done, i.due, i.added, i.done_at, i.added_by, i.done_by, i.position, i.changed, i.more
         FROM list_item i JOIN device d ON d.id = i.list WHERE d.home = ?1 ORDER BY i.list, i.position",
        home,
        |r| {
            let mut v = json!({
                "list": r.get::<_, String>(0)?, "id": r.get::<_, String>(1)?, "text": r.get::<_, String>(2)?,
                "done": r.get::<_, i64>(3)? != 0, "added": r.get::<_, i64>(5)?,
                "position": r.get::<_, i64>(9)?, "changed": r.get::<_, i64>(10)?,
            });
            for (k, i) in [("due", 4), ("added_by", 7), ("done_by", 8)] {
                if let Some(x) = r.get::<_, Option<String>>(i)? {
                    v[k] = json!(x);
                }
            }
            if let Some(d) = r.get::<_, Option<i64>>(6)? {
                v["done_at"] = json!(d);
            }
            // An item's photo stays behind, as people's pictures do.
            if let Some(m) = r.get::<_, Option<String>>(11)?.and_then(|m| serde_json::from_str::<Json>(&m).ok()) {
                v["more"] = crate::lists::more::packed(m);
            }
            Ok(v)
        },
    )? {
        return Ok(());
    }
    if !rows_out(
        &c,
        out,
        "list_remembered",
        "SELECT r.list, r.text, r.uses, r.last, r.section, r.quantity FROM list_remembered r
         JOIN device d ON d.id = r.list WHERE d.home = ?1 ORDER BY r.list, r.last",
        home,
        |r| {
            let mut v = json!({
                "list": r.get::<_, String>(0)?, "text": r.get::<_, String>(1)?,
                "uses": r.get::<_, i64>(2)?, "last": r.get::<_, i64>(3)?,
            });
            for (k, i) in [("section", 4), ("quantity", 5)] {
                if let Some(x) = r.get::<_, Option<String>>(i)? {
                    v[k] = json!(x);
                }
            }
            Ok(v)
        },
    )? {
        return Ok(());
    }
    // Calendars' settings, then the events of those kept in HomeSM, whole
    // and with their privacy; a personal calendar only with its owner's
    // `package`, never `trusted`, a feed or an app password.
    if !rows_out(
        &c,
        out,
        "calendar",
        "SELECT k.device, k.soon, k.owner, k.people, k.colour, k.levels, k.grants, k.mark, k.edit, k.every, k.shares
         FROM calendar k JOIN device d ON d.id = k.device
         WHERE d.home = ?1 AND (k.owner IS NULL OR coalesce(json_extract(k.shares, '$.package'), 0) = 1)
           AND k.hidden_since IS NULL
         ORDER BY d.added",
        home,
        |r| {
            let mut v = json!({ "device": r.get::<_, String>(0)?, "soon": r.get::<_, i64>(1)? });
            v["owner"] = json!(r.get::<_, Option<String>>(2)?.unwrap_or_else(|| "home".into()));
            for (k, i) in [("people", 3), ("levels", 5), ("grants", 6)] {
                if let Some(x) = r.get::<_, Option<String>>(i)?.and_then(|t| serde_json::from_str::<Json>(&t).ok()) {
                    v[k] = x;
                }
            }
            if let Some(x) = r.get::<_, Option<String>>(4)? {
                v["colour"] = json!(x);
            }
            v["mark"] = json!(r.get::<_, Option<String>>(7)?.unwrap_or_else(|| "none".into()));
            v["edit"] = json!(r.get::<_, i64>(8)? != 0);
            if let Some(x) = r.get::<_, Option<i64>>(9)? {
                v["every"] = json!(x);
            }
            if let Some(s) = r.get::<_, Option<String>>(10)?.and_then(|t| serde_json::from_str::<Json>(&t).ok()) {
                for k in ["ai", "speakers", "package"] {
                    if let Some(b) = s.get(k).and_then(Json::as_bool) {
                        v[k] = json!(b);
                    }
                }
            }
            Ok(v)
        },
    )? {
        return Ok(());
    }
    if !rows_out(
        &c,
        out,
        "calendar_event",
        "SELECT e.calendar, e.id, e.title, e.starts, e.ends, e.repeat, e.skipped, e.notes, e.added, k.soon,
                e.zone, e.place, e.place_zone, e.people, e.tags, e.colour, e.status, e.busy, e.private, e.reminders,
                e.repeat_skip, e.overrides, e.attendees, e.created, e.changed, e.created_by, e.sequence, e.origin,
                e.icon, e.star, e.lists, e.place_point, e.end_zone
         FROM calendar_event e JOIN device d ON d.id = e.calendar LEFT JOIN calendar k ON k.device = e.calendar
         WHERE d.home = ?1 AND (k.owner IS NULL OR coalesce(json_extract(k.shares, '$.package'), 0) = 1)
           AND k.hidden_since IS NULL
         ORDER BY e.added",
        home,
        |r| {
            let mut v = json!({
                "calendar": r.get::<_, String>(0)?, "id": r.get::<_, String>(1)?, "title": r.get::<_, String>(2)?,
                "starts": r.get::<_, String>(3)?, "ends": r.get::<_, String>(4)?, "added": r.get::<_, i64>(8)?,
                "busy": r.get::<_, i64>(17)? != 0, "private": r.get::<_, i64>(18)? != 0,
                "created": r.get::<_, i64>(23)?, "changed": r.get::<_, i64>(24)?, "sequence": r.get::<_, i64>(26)?,
            });
            for (k, i) in [
                ("repeat", 5),
                ("except", 6),
                ("notes", 7),
                ("zone", 10),
                ("place", 11),
                ("place_zone", 12),
                ("colour", 15),
                ("status", 16),
                ("repeat_skip", 20),
                ("created_by", 25),
                ("place_point", 31),
                ("end_zone", 32),
            ] {
                if let Some(x) = r.get::<_, Option<String>>(i)? {
                    v[k] = json!(x);
                }
            }
            for (k, i) in [("people", 13), ("tags", 14), ("reminders", 19), ("attendees", 22), ("origin", 27)] {
                if let Some(x) = r.get::<_, Option<String>>(i)?.and_then(|t| serde_json::from_str::<Json>(&t).ok()) {
                    v[k] = x;
                }
            }
            // Overrides as the API has them: by their occurrence's id.
            if let Some(list) = r.get::<_, Option<String>>(21)?.and_then(|t| serde_json::from_str::<Vec<Json>>(&t).ok()) {
                let id: String = r.get(1)?;
                v["overrides"] = Json::Array(
                    list.into_iter()
                        .map(|mut o| {
                            if let Some(of) = o.get("of").and_then(Json::as_str).map(str::to_owned) {
                                o["occurrence"] = json!(format!("{id}~{of}"));
                                if let Some(m) = o.as_object_mut() {
                                    m.remove("of");
                                }
                            }
                            o
                        })
                        .collect(),
                );
            }
            if let Some(s) = r.get::<_, Option<i64>>(9)? {
                v["soon"] = json!(s);
            }
            // What HomeSM keeps of its own: the icon, the star, the lists.
            if let Some(i) = r.get::<_, Option<String>>(28)? {
                v["icon"] = json!(i);
            }
            if r.get::<_, i64>(29)? != 0 {
                v["star"] = json!(true);
            }
            if let Some(x) = r.get::<_, Option<String>>(30)?.and_then(|t| serde_json::from_str::<Json>(&t).ok()) {
                v["lists"] = x;
            }
            Ok(v)
        },
    )? {
        return Ok(());
    }
    // Documents, routines and scenes first; an AI assistant's draft is not
    // the home's until a person saves it.
    if !rows_out(
        &c,
        out,
        "document",
        "SELECT a.type, a.id, a.document, a.changed FROM automation a WHERE a.home = ?1
           AND NOT EXISTS (SELECT 1 FROM automation_draft r WHERE r.home = a.home AND r.type = a.type AND r.id = a.id)
         ORDER BY CASE a.type WHEN 'routine' THEN 0 WHEN 'scene' THEN 1 WHEN 'recipe' THEN 2 ELSE 3 END, a.id",
        home,
        |r| {
            Ok(json!({
                "type": r.get::<_, String>(0)?, "id": r.get::<_, String>(1)?,
                "document": serde_json::from_str::<Json>(&r.get::<_, String>(2)?).unwrap_or(Json::Null),
                "changed": r.get::<_, i64>(3)?,
            }))
        },
    )? {
        return Ok(());
    }
    // The groups its screens name, as what they are: a ready-made one by
    // its kind, one of one's own by its name; never their rights or people.
    if !rows_out(
        &c,
        out,
        "group",
        "SELECT id, preset, name FROM person_group
         WHERE id IN (SELECT substr(owner, 7) FROM screen WHERE home = ?1 AND owner LIKE 'group:%'
                      UNION SELECT grp FROM screen_group WHERE home = ?1)
         ORDER BY id",
        home,
        |r| {
            let mut v = json!({ "id": r.get::<_, String>(0)? });
            if let Some(p) = r.get::<_, Option<String>>(1)? {
                v["preset"] = json!(p);
            }
            if let Some(n) = r.get::<_, Option<String>>(2)? {
                v["name"] = json!(n);
            }
            Ok(v)
        },
    )? {
        return Ok(());
    }
    // Its wall panels: their names, start screens and clocks; never a PIN.
    if !rows_out(
        &c,
        out,
        "panel",
        "SELECT id, doc FROM panel WHERE home = ?1 ORDER BY made, id",
        home,
        |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "document": serde_json::from_str::<Json>(&r.get::<_, String>(1)?).unwrap_or(Json::Null),
            }))
        },
    )? {
        return Ok(());
    }
    if !rows_out(
        &c,
        out,
        "screen",
        "SELECT owner, document FROM screen WHERE home = ?1 ORDER BY owner",
        home,
        |r| {
            Ok(json!({
                "owner": r.get::<_, String>(0)?,
                "document": serde_json::from_str::<Json>(&r.get::<_, String>(1)?).unwrap_or(Json::Null),
            }))
        },
    )? {
        return Ok(());
    }
    // The home's people: those tracked there, its members, those with an
    // arrangement of its screen, with what the children call them and a
    // child's four wishes. Never a password, second step or right.
    if !rows_out(
        &c,
        out,
        "person",
        "SELECT p.id, p.name, p.user, p.colour, p.region,
                pp.role, pp.tracking, pp.share, pp.leave_delay_ms, pp.sources, pp.position, p.kids_name,
                (SELECT json_group_array(json_object('icon', w.icon, 'text', w.text))
                 FROM (SELECT icon, text FROM person_wish WHERE person = p.id ORDER BY slot) w)
         FROM person p LEFT JOIN person_presence pp ON pp.person = p.id AND pp.home = ?1
         WHERE p.id IN (SELECT person FROM person_presence WHERE home = ?1
                        UNION SELECT person FROM membership WHERE home = ?1
                        UNION SELECT substr(owner, 8) FROM screen WHERE home = ?1 AND owner LIKE 'person:%')
         ORDER BY p.created, p.id",
        home,
        |r| {
            let mut v = json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)? });
            if let Some(u) = r.get::<_, Option<String>>(2)?.filter(|u| !u.is_empty()) {
                v["user"] = json!(u);
            }
            if let Some(c) = r.get::<_, Option<String>>(3)? {
                v["colour"] = json!(c);
            }
            if let Some(d) = r.get::<_, Option<String>>(4)? {
                v["region"] = json!(crate::region::Region::from_doc(&d));
            }
            if let Some(k) = r.get::<_, Option<String>>(11)? {
                v["kids_name"] = json!(k);
            }
            if let Some(w) = r
                .get::<_, Option<String>>(12)?
                .and_then(|x| serde_json::from_str::<Json>(&x).ok())
                .filter(|w| w.as_array().is_some_and(|a| !a.is_empty()))
            {
                v["wishes"] = w;
            }
            if let Some(role) = r.get::<_, Option<String>>(5)? {
                v["presence"] = json!({
                    "role": role, "tracking": r.get::<_, i64>(6)? != 0, "share": r.get::<_, String>(7)?,
                    "leave_delay_ms": r.get::<_, i64>(8)?,
                    "sources": serde_json::from_str::<Json>(&r.get::<_, String>(9)?).unwrap_or(json!([])),
                });
                // Their own phone's place and being on the map, when not the defaults.
                if let Some(pos) = r
                    .get::<_, Option<String>>(10)?
                    .and_then(|x| serde_json::from_str::<Json>(&x).ok())
                {
                    v["presence"]["own_location"] = json!(pos["own"].as_bool().unwrap_or(false));
                    v["presence"]["on_map"] = json!(pos["map"].as_bool().unwrap_or(true));
                }
            }
            Ok(v)
        },
    )? {
        return Ok(());
    }
    // The group whose screen a person follows, where an administrator chose.
    if !rows_out(
        &c,
        out,
        "screen_group",
        "SELECT person, grp FROM screen_group WHERE home = ?1 ORDER BY person",
        home,
        |r| Ok(json!({ "person": r.get::<_, String>(0)?, "group": r.get::<_, String>(1)? })),
    )? {
        return Ok(());
    }
    if !rows_out(
        &c,
        out,
        "zones",
        "SELECT doc FROM zones WHERE home = ?1",
        home,
        |r| {
            Ok(json!({
                "document": serde_json::from_str::<Json>(&r.get::<_, String>(0)?).unwrap_or(Json::Null),
            }))
        },
    )? {
        return Ok(());
    }
    if !rows_out(
        &c,
        out,
        "quiet_hours",
        "SELECT doc FROM quiet_hours WHERE home = ?1",
        home,
        |r| {
            Ok(json!({
                "document": serde_json::from_str::<Json>(&r.get::<_, String>(0)?).unwrap_or(Json::Null),
            }))
        },
    )? {
        return Ok(());
    }
    // Its bills, a line each, as stored.
    if !rows_out(
        &c,
        out,
        "energy_bill",
        "SELECT doc FROM energy_bill WHERE home = ?1 ORDER BY id",
        home,
        |r| {
            Ok(json!({
                "document": serde_json::from_str::<Json>(&r.get::<_, String>(0)?).unwrap_or(Json::Null),
            }))
        },
    )? {
        return Ok(());
    }
    // Its hour fixes, a line each, as stored: the hours they changed come
    // as their rows do, flagged `corrected`.
    if !rows_out(
        &c,
        out,
        "energy_fix",
        "SELECT doc FROM energy_fix WHERE home = ?1 ORDER BY id",
        home,
        |r| {
            Ok(json!({
                "document": serde_json::from_str::<Json>(&r.get::<_, String>(0)?).unwrap_or(Json::Null),
            }))
        },
    )? {
        return Ok(());
    }
    // Its energy budget and goal, with the people of the package (as the
    // person lines take them) who turned its alert on.
    if !rows_out(
        &c,
        out,
        "energy_budget",
        "SELECT doc, (SELECT json_group_array(person) FROM energy_budget_alert a
                      WHERE a.home = b.home AND a.active = 1 AND a.person IN (
                          SELECT person FROM person_presence WHERE home = ?1
                          UNION SELECT person FROM membership WHERE home = ?1
                          UNION SELECT substr(owner, 8) FROM screen WHERE home = ?1 AND owner LIKE 'person:%'))
         FROM energy_budget b WHERE home = ?1",
        home,
        |r| {
            let mut v = json!({
                "document": serde_json::from_str::<Json>(&r.get::<_, String>(0)?).unwrap_or(Json::Null),
            });
            let people: Vec<String> = serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default();
            if !people.is_empty() {
                v["alert"] = json!(people);
            }
            Ok(v)
        },
    )? {
        return Ok(());
    }
    if !rows_out(
        &c,
        out,
        "household",
        "SELECT activity, holiday, (SELECT doc FROM home_mode WHERE home_mode.home = household.home) FROM household WHERE home = ?1",
        home,
        |r| {
            let mut v = json!({ "activity": serde_json::from_str::<Json>(&r.get::<_, String>(0)?).unwrap_or(json!({})) });
            if let Some(h) = r
                .get::<_, Option<String>>(1)?
                .and_then(|h| serde_json::from_str::<Json>(&h).ok())
            {
                v["holiday"] = h;
            }
            // What changes the home's mode by itself, as stored, with its format.
            if let Some(m) = r
                .get::<_, Option<String>>(2)?
                .and_then(|m| serde_json::from_str::<Json>(&m).ok())
            {
                v["home_mode"] = m;
            }
            Ok(v)
        },
    )? {
        return Ok(());
    }
    // The home's own tariffs, as stored.
    if let Some(doc) = crate::energy::tariffs::snap(&c, home)
        && !out.line("tariffs", json!({ "document": doc }))
    {
        return Ok(());
    }
    // The home's energy settings, when one is set.
    if let Some(v) = crate::energy::roles_api::package_settings(&c, home)
        && !out.line("energy_settings", v)
    {
        return Ok(());
    }
    if !history {
        return Ok(());
    }
    // The values the history lines name, by their number here, and how
    // history is read for them: whole buckets when the home holds at least
    // half of the installation's values.
    let mut values = Vec::new();
    {
        let mut st = c
            .prepare(
                "SELECT v.id, v.device, v.part, v.capability, v.value, ifnull(d.home = ?1, 0) FROM value v
                 JOIN device d ON d.id = v.device ORDER BY v.id",
            )
            .map_err(e)?;
        let rows = st
            .query_map(params![home], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            })
            .map_err(e)?;
        for (id, d, p, cap, v, mine) in rows.flatten() {
            if mine && !out.line("value", json!([id, d, p, cap, v])) {
                return Ok(());
            }
            values.push((id, mine));
        }
    }
    // The home's devices, whose activity entries its move-out deletes.
    let devices: Vec<String> = {
        let mut st = c
            .prepare("SELECT id FROM device WHERE home = ?1 ORDER BY id")
            .map_err(e)?;
        let rows = st.query_map(params![home], |r| r.get(0)).map_err(e)?;
        rows.flatten().collect()
    };
    c.execute_batch("COMMIT").map_err(e)?;
    drop(c);
    history_out(
        data,
        home,
        &json!(devices).to_string(),
        &crate::history::Exported::of(values),
        out,
    )
}

/// The rows of one query of the home, a line each. False once the reader
/// went away.
fn rows_out(
    c: &Connection,
    out: &mut Out,
    kind: &str,
    sql: &str,
    home: &str,
    f: impl Fn(&rusqlite::Row) -> rusqlite::Result<Json>,
) -> Result<bool, String> {
    let mut st = c.prepare(sql).map_err(e)?;
    let mut rows = st.query(params![home]).map_err(e)?;
    while let Some(r) = rows.next().map_err(e)? {
        if !out.line(kind, f(r).map_err(e)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A week's file's activity entries of the home `?1` with ids after `?3`,
/// at most `?4`, in their order: every entry its move-out deletes
/// ([`crate::history::delete_day_sql`]), those of its devices (the JSON list
/// `?5`, whatever home they were in then), its own (a week before homes
/// holds the first home's, `?2`) and its commands to devices of another
/// home. The rowid walked up.
pub(crate) const HOME_ACTIVITY_SQL: &str =
    "SELECT id, t, what, device, part, capability, value, data, outcome, cause_by, cause_id, parent, text
     FROM activity WHERE (device IN (SELECT value FROM json_each(?5)) OR home = ?1 OR (home IS NULL AND ?1 = ?2)
       OR (what = 'command' AND data LIKE '%\"asked_in\"%' AND json_extract(data, '$.asked_in') = ?1))
       AND id > ?3 ORDER BY id LIMIT ?4";

/// The lines [`history_out`] writes of a home and its devices (a JSON
/// list), for a test: its readings, activity and statistics as the package
/// carries them.
#[cfg(test)]
pub(crate) fn history_lines(
    data: &Path,
    home: &str,
    devices: &str,
    values: crate::history::Exported,
) -> Vec<String> {
    let (tx, mut rx) = mpsc::channel(QUEUE);
    let (data, home, devices) = (data.to_owned(), home.to_owned(), devices.to_owned());
    let writer = std::thread::spawn(move || {
        let mut out = Out {
            tx,
            buf: String::new(),
            lines: 0,
        };
        history_out(&data, &home, &devices, &values, &mut out).unwrap();
        out.send();
    });
    let mut text = String::new();
    while let Some(piece) = rx.blocking_recv() {
        text.push_str(std::str::from_utf8(&piece.unwrap()).unwrap());
    }
    writer.join().unwrap();
    text.lines().map(str::to_owned).collect()
}

/// A stored reading or state as a line of the package: a number, or none.
fn reading_json(x: rusqlite::types::Value) -> Json {
    match x {
        rusqlite::types::Value::Integer(i) => json!(i),
        rusqlite::types::Value::Real(f) => json!(f),
        _ => Json::Null,
    }
}

/// Every week's readings and activity, then the statistics. Readings and
/// statistics are read a bucket of time at a time, each of the home's
/// values sought in every table, or every row of the bucket read when the
/// home holds at least half of the installation's values
/// ([`crate::history::Exported`]), and each bucket's rows written in time
/// order (by time, then value); then a week's file's readings and changes
/// of the home's values outside its week, which an upgraded file may hold
/// and a move-out deletes (two short seeks, normally of nothing); and the
/// activity entries its move-out deletes, of its devices (`devices`, a
/// JSON list) and of the home ([`HOME_ACTIVITY_SQL`]). An import does not
/// depend on the order of the lines, and writes each row into its own
/// week's file.
fn history_out(
    data: &Path,
    home: &str,
    devices: &str,
    values: &crate::history::Exported,
    out: &mut Out,
) -> Result<(), String> {
    let mut weeks: Vec<PathBuf> = std::fs::read_dir(data.join("history"))
        .map(|rd| {
            rd.flatten()
                .map(|x| x.path())
                .filter(|p| p.extension().is_some_and(|x| x == "db"))
                .collect()
        })
        .unwrap_or_default();
    weeks.sort();
    for w in &weeks {
        let c = match crate::db::open_week_read(w) {
            Ok(Some(c)) => c,
            Ok(None) => {
                // Neither read nor written by this program until it is
                // upgraded: said, as the package then lacks its week.
                tracing::warn!(
                    "a home's package leaves out {}: the file is at another format",
                    w.display()
                );
                continue;
            }
            Err(_) => continue,
        };
        if let Some((first, last)) = crate::db::week_buckets(w, i64::MIN, i64::MAX, SAMPLE_BUCKET) {
            for (table, col, kind) in [("sample", "v", "sample"), ("state_change", "state", "state")] {
                let reads = values.reads();
                let Some(sql) = reads.bucket_sql(table, col) else {
                    continue;
                };
                let mut st = c.prepare_cached(&sql).map_err(e)?;
                for b in first..=last {
                    // A bucket of the home's values, then written out in
                    // time order.
                    let mut rows: Vec<(i64, i64, rusqlite::types::Value)> = Vec::new();
                    let mut got = reads.query(&mut st, b).map_err(e)?;
                    while let Some(r) = got.next().map_err(e)? {
                        let v: i64 = r.get(0).map_err(e)?;
                        if values.ids.contains(&v) {
                            rows.push((v, r.get(1).map_err(e)?, r.get(2).map_err(e)?));
                        }
                    }
                    drop(got);
                    rows.sort_by_key(|(v, t, _)| (*t, *v));
                    for (v, t, x) in rows {
                        if !out.line(kind, json!([v, t, reading_json(x)])) {
                            return Ok(());
                        }
                    }
                }
                // The file's rows of the home outside its week.
                let mut st = c
                    .prepare_cached(&crate::history::outside_sql(table, col))
                    .map_err(e)?;
                let mut rows: Vec<(i64, i64, rusqlite::types::Value)> = st
                    .query_map(params![first, last, values.sought.0], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .map_err(e)?
                    .collect::<Result<_, _>>()
                    .map_err(e)?;
                rows.sort_by_key(|(v, t, _)| (*t, *v));
                for (v, t, x) in rows {
                    if !out.line(kind, json!([v, t, reading_json(x)])) {
                        return Ok(());
                    }
                }
            }
        }
        let mut after = i64::MIN;
        loop {
            let mut st = c.prepare_cached(HOME_ACTIVITY_SQL).map_err(e)?;
            let rows: Vec<(i64, Json)> = st
                .query_map(params![home, FIRST_HOME, after, ROWS as i64, devices], |r| {
                    let mut v = json!({ "t": r.get::<_, i64>(1)?, "what": r.get::<_, String>(2)? });
                    for (i, k) in [
                        (3, "device"),
                        (4, "part"),
                        (5, "capability"),
                        (6, "value"),
                        (7, "data"),
                        (8, "outcome"),
                        (9, "cause_by"),
                        (10, "cause_id"),
                        (11, "parent"),
                        (12, "text"),
                    ] {
                        if let Some(x) = r.get::<_, Option<String>>(i)? {
                            v[k] = json!(x);
                        }
                    }
                    Ok((r.get::<_, i64>(0)?, v))
                })
                .map_err(e)?
                .flatten()
                .collect();
            let Some(last) = rows.last().map(|r| r.0) else {
                break;
            };
            let full = rows.len() >= ROWS;
            for (_, a) in rows {
                if !out.line("activity", a) {
                    return Ok(());
                }
            }
            if !full {
                break;
            }
            after = last;
        }
    }
    let Ok(c) = crate::db::open_read(&data.join("stats.db")) else {
        return Ok(());
    };
    for (table, period) in [("stat_hour", "hour"), ("stat_5min", "5min")] {
        let reads = values.reads();
        let Some(sql) = reads.stat_bucket_sql(table) else {
            continue;
        };
        let Some((first, last)) = crate::history::stat_span(&c, table)? else {
            continue;
        };
        let mut st = c.prepare_cached(&sql).map_err(e)?;
        for k in first..=last {
            type Stat = (i64, i64, [Option<f64>; 5], u32);
            let mut rows: Vec<Stat> = Vec::new();
            let mut got = reads.query(&mut st, k).map_err(e)?;
            while let Some(r) = got.next().map_err(e)? {
                let v: i64 = r.get(0).map_err(e)?;
                if values.ids.contains(&v) {
                    let x = |i: usize| r.get::<_, Option<f64>>(i).map_err(e);
                    rows.push((
                        v,
                        r.get(1).map_err(e)?,
                        [x(2)?, x(3)?, x(4)?, x(5)?, x(6)?],
                        r.get::<_, Option<u32>>(7).map_err(e)?.unwrap_or(0),
                    ));
                }
            }
            drop(got);
            rows.sort_by_key(|(v, start, ..)| (*start, *v));
            for (v, start, [mean, min, max, sum, last], flags) in rows {
                // Its flags when it has any (`brought_in`, `corrected`, ...).
                let mut line = json!([period, v, start, mean, min, max, sum, last]);
                if flags != 0
                    && let Some(l) = line.as_array_mut()
                {
                    l.push(json!(flags));
                }
                if !out.line("stat", line) {
                    return Ok(());
                }
            }
        }
    }
    // What was brought into each meter (energy/brought.rs): HomeSM's own
    // first hour of it, which its brought-in rows are before, travels with
    // them, so the import's window and a helper's hours stay where they
    // were. A file without the record's table has none.
    let mut ids: Vec<i64> = values.ids.iter().copied().collect();
    ids.sort_unstable();
    if let Ok(mut st) = c.prepare_cached(crate::energy::brought::RECORD_SQL) {
        for v in ids {
            let row: Option<(i64, String)> = st
                .query_row([v], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(e)?;
            let Some((own_first, doc)) = row else { continue };
            let doc: Json = serde_json::from_str(&doc).unwrap_or(Json::Null);
            if !out.line(
                "energy_import",
                json!({ "value": v, "own_first": own_first, "document": doc }),
            ) {
                return Ok(());
            }
        }
    }
    // The home's charging sessions that ended, with their figures
    // (energy/sessions.rs). A file without their table has none.
    if let Ok(mut st) = c.prepare_cached(crate::energy::sessions::PACKAGE_SQL) {
        type Session = (String, String, i64, i64, Option<String>);
        let rows: Vec<Session> = st
            .query_map([home], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .map_err(e)?
            .flatten()
            .collect();
        for (device, part, start, end, doc) in rows {
            let line = crate::energy::sessions::package_line(&device, &part, start, end, doc.as_deref());
            if !out.line("energy_session", line) {
                return Ok(());
            }
        }
    }
    Ok(())
}
