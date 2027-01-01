//! `GET /energy/export`: each counted part's energy hour by hour over a
//! period as a CSV file (docs/contracts/api.md, "Energy", All hours as
//! CSV): the parts and hours `GET /energy` counts for the person, each row
//! the part's own count, priced as `GET /energy` prices it.
//!
//! Streamed as it is read, a calendar month of hourly rows at a time: the
//! months whose hours are all written through a read-only connection to
//! `stats.db` off the database thread ([`crate::db::open_read`]), each
//! piece of the file handed on as it is made; the hours from the oldest
//! one still waiting in the history on (the running hour, mostly) on the
//! database thread, with what waits, as `GET /energy` reads them. Never
//! held whole: a month's rows and its pieces, two waiting, at most. A
//! reader that takes nothing for [`STUCK`] is given up, and the thread that
//! waited for it is free again; a demo makes only a few files at once
//! (`Demo::export`).

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use homesm_base::time::{HOUR, now_ms};
use homesm_base::tz::TimeZone;

use super::{EnergyQuery, Newer, Prices, Setup, Span, Window, Work, days, periods};
use crate::api::{ApiError, Auth, visible_device};
use crate::core::{Core, lock};
use crate::history;
use crate::model::Right;

/// The file's header row.
pub(crate) const HEADER: &str = "start,device,device_name,part,estimated,wh,cost,price,currency,flags\r\n";
/// A piece of the file handed on at most.
const PIECE: usize = 64 * 1024;
/// Pieces waiting for the reader at most.
const QUEUE: usize = 2;
/// A reader that takes no piece for this long gets no more: the file breaks
/// off.
const STUCK: Duration = Duration::from_secs(30);

type Pieces = tokio::sync::mpsc::Sender<Result<bytes::Bytes, std::io::Error>>;

/// Hands a piece on. False when the reader is gone, or took nothing for
/// `stuck`.
async fn hand(tx: &Pieces, piece: impl Into<bytes::Bytes>, stuck: Duration) -> bool {
    matches!(
        tokio::time::timeout(stuck, tx.send(Ok(piece.into()))).await,
        Ok(Ok(()))
    )
}

/// An instant in the home's local time with its offset, ISO 8601
/// (`2026-11-28T14:00:00+01:00`).
pub(crate) fn local_time(tz: &TimeZone, t: i64) -> String {
    let c = tz.civil(t);
    let off = tz.offset_at(t);
    let (sign, off) = if off < 0 { ('-', -off) } else { ('+', off) };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{sign}{:02}:{:02}",
        c.year,
        c.month,
        c.day,
        c.hour,
        c.minute,
        c.second,
        off / 3600,
        off % 3600 / 60
    )
}

/// What every piece of the file is made from.
struct Out {
    tz: TimeZone,
    /// The parts counted in the rows' order (by device and part id), by
    /// their place in the answer's parts.
    order: Vec<usize>,
    /// Each part's device's name, as a CSV field, by its place.
    names: Vec<String>,
}

/// The rows of `w` (one span of hourly rows), oldest hour first, each
/// hour's parts in `o.order`, in pieces of at most [`PIECE`] bytes handed
/// to `put`, which answers false to stop.
fn rows_of(w: &Work, o: &Out, mut put: impl FnMut(String) -> bool) -> bool {
    let pricing = w.pricing.as_ref();
    let currency = pricing.map_or("", |p| p.currency.as_str());
    let per: Vec<Vec<(i64, f64)>> = o
        .order
        .iter()
        .map(|&k| {
            let (c, hours) = &w.parts[k];
            super::hourly_wh(c, hours, w.from, w.to, w.now)
        })
        .collect();
    // With a solar or a battery part a part's energy is priced at what the
    // home paid each hour, as `GET /energy` prices it (energy/balance.rs).
    let sum = days::Sum::of(w.parts.iter().map(|(c, _)| c), w.days.len());
    let (ins, outs) = super::ins_outs(w, w.from, w.to, |_| false);
    let st = super::Structure::of(&w.parts);
    let nesting = st.nesting();
    let rp = super::RoleParts::of(&w.parts);
    let worked = super::balance::work_out(w, (&ins, &outs), &sum, &rp, &nesting);
    let mut at = vec![0usize; per.len()];
    let mut piece = String::with_capacity(PIECE);
    let mut hour = w.from - w.from.rem_euclid(HOUR);
    while hour < w.to {
        let price = pricing.and_then(|p| p.at(hour));
        let mut start: Option<String> = None;
        for (j, &k) in o.order.iter().enumerate() {
            let list = &per[j];
            while at[j] < list.len() && list[at[j]].0 < hour {
                at[j] += 1;
            }
            let Some(&(_, e)) = list.get(at[j]).filter(|(h, _)| *h == hour) else {
                continue;
            };
            if e <= 0.0 {
                continue;
            }
            let (c, _) = &w.parts[k];
            let start = start.get_or_insert_with(|| local_time(&o.tz, hour));
            let estimated = c.how.estimated();
            let (cost, price) = match price {
                Some((p, _)) => (
                    super::round(
                        worked
                            .as_ref()
                            .and_then(|b| b.priced(w, &sum, k, (hour, e), false))
                            .map_or_else(|| days::hour_cost(w, c, hour, e, p).0, |x| x.1),
                        4,
                    )
                    .to_string(),
                    super::round(p, 5).to_string(),
                ),
                None => (String::new(), String::new()),
            };
            let flags = w
                .flags
                .get(k)
                .and_then(|f| f.get(&hour))
                .map(|bits| history::flag_words(*bits).join(" "))
                .unwrap_or_default();
            let line = format!(
                "{start},{},{},{},{estimated},{},{cost},{price},{},{flags}\r\n",
                c.device,
                o.names[k],
                crate::building::moves::csv_field(&c.part),
                super::round(e, 1),
                if price.is_empty() { "" } else { currency },
            );
            if piece.len() + line.len() > PIECE
                && !piece.is_empty()
                && !put(std::mem::replace(&mut piece, String::with_capacity(PIECE)))
            {
                return false;
            }
            piece.push_str(&line);
        }
        hour += HOUR;
    }
    piece.is_empty() || put(piece)
}

/// The work of one span of hourly rows from `from` to before `to`, read on
/// `stats` with `newer`, what the history holds not written yet.
fn work(
    core: &Core,
    stats: &rusqlite::Connection,
    s: &Setup,
    newer: Newer,
    (from, to): (i64, i64),
    days: Vec<i64>,
    now: i64,
) -> Result<Work, String> {
    let mut prices: Prices = super::prices_for(core, s, &[&days]);
    let windows: [Window; 1] = [(from, to, to.min(now + 1))];
    // Each part's own count: no netting, no 5-minute rows.
    let rows = super::read_rows(
        stats,
        &core.history,
        newer,
        s,
        &mut prices,
        &windows,
        (now, false, true),
    )?;
    let span = Span {
        from,
        to,
        now,
        cut: None,
        days,
    };
    let pp = super::parts_taken(
        &rows.newer,
        s.counted(),
        rows.stored,
        &rows.five,
        &rows.firsts,
        &span,
    );
    Ok(Work {
        from,
        to,
        days: span.days,
        pricing: prices.pricing,
        export: prices.export,
        parts: pp.parts,
        outs: pp.outs,
        steps: pp.steps,
        flags: pp.flags,
        now,
        quarters: Arc::new(rows.quarters),
        ..Work::default()
    })
}

pub(super) async fn export(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Query(q): Query<EnergyQuery>,
) -> Result<Response, ApiError> {
    export_at(core, p, q, now_ms(), STUCK).await
}

/// `GET /energy/export`'s answer for `p` at `now`, for a reader that may
/// take nothing for `stuck`.
pub(super) async fn export_at(
    core: Arc<Core>,
    p: crate::api::Principal,
    q: EnergyQuery,
    now: i64,
    stuck: Duration,
) -> Result<Response, ApiError> {
    if let Some(d) = &q.device {
        visible_device(&core, &p, d, Right::See)?;
    }
    let (s, names, home_name, named) = {
        let m = lock(&core.model);
        let s = Setup::of(&m, &p, q.device.as_deref());
        // Rows only for the parts named to the person (Decision 27): a part
        // in a room given to someone else is in no row.
        let named_to = super::rooms::named_to(&m, &p);
        let named: Vec<bool> = s
            .counted()
            .iter()
            .map(|c| q.device.is_some() || m.devices.get(&c.device).is_none_or(&named_to))
            .collect();
        let names: Vec<String> = s
            .counted()
            .iter()
            .map(|c| {
                let name = m.devices.get(&c.device).map_or("", |d| d.name.as_str());
                crate::building::moves::csv_field(name)
            })
            .collect();
        (s, names, m.home_name(&p.home), named)
    };
    let tz = s.tz.clone();
    let asked = super::bounds(&tz, &q, now, s.billing_day())?;
    let days = super::days_of(&tz, asked.from, asked.to, now)?;
    let (first, last) = (tz.local_day(asked.from), tz.local_day(asked.to - 1));
    // The parts the person may see, each its own count (every part of the
    // home is counted, by its role: energy/roles.rs).
    let mut order: Vec<usize> = (0..s.counted().len())
        .filter(|&k| s.counted()[k].visible && named[k])
        .collect();
    order.sort_by(|a, b| {
        let (x, y) = (&s.counted()[*a], &s.counted()[*b]);
        (&x.device, &x.part).cmp(&(&y.device, &y.part))
    });
    let out = Arc::new(Out {
        tz: tz.clone(),
        order,
        names,
    });
    // Months of the period begun, each cut to it and to the hour that runs.
    let end = asked.to.min(now - now.rem_euclid(HOUR) + HOUR);
    let months: Vec<(i64, i64)> = periods::months(&tz, asked.from, asked.to, &days)
        .into_iter()
        .map(|(a, b)| (a.max(asked.from), b.min(end)))
        .filter(|(a, b)| a < b)
        .collect();
    let one = match &core.demo {
        Some(demo) => Some(demo.export()?),
        None => None,
    };
    // What waits in the history is written first; from the oldest hour
    // still waiting on, the rows are read on the database thread.
    core.flush(false).await;
    let waiting = days::oldest_waiting(&lock(&core.history), &s.values(), now);
    let written_to = waiting.unwrap_or(now).min(now - now.rem_euclid(HOUR));
    // One place more, kept for why a file breaks off: a reader that takes
    // nothing has every other one full.
    let (tx, rx) = tokio::sync::mpsc::channel(QUEUE + 1);
    let broken = tx
        .clone()
        .try_reserve_owned()
        .map_err(|e| ApiError::internal(e.to_string()))?;
    let core2 = core.clone();
    let s = Arc::new(s);
    tokio::spawn(async move {
        let _one = one;
        // Ends the file: silently when its reader is gone, else broken off.
        let given_up = |tx: &Pieces, broken: tokio::sync::mpsc::OwnedPermit<_>| {
            if !tx.is_closed() {
                broken.send(Err(std::io::Error::other("its reader took nothing for too long")));
            }
        };
        if !hand(&tx, HEADER.as_bytes(), stuck).await {
            return given_up(&tx, broken);
        }
        let mut conn: Option<rusqlite::Connection> = None;
        for (a, b) in months {
            let midnights: Vec<i64> = days.iter().copied().filter(|d| *d < b).collect();
            // Its written hours, off the database thread.
            let off = (a, b.min(written_to));
            if off.0 < off.1 {
                let (c2, s2, o2, tx2, kept) =
                    (core2.clone(), s.clone(), out.clone(), tx.clone(), conn.take());
                let days2 = midnights.clone();
                #[cfg(test)]
                let counted = super::quarters::tests::counting::on();
                let r =
                    tokio::task::spawn_blocking(move || -> Result<(bool, rusqlite::Connection), String> {
                        #[cfg(test)]
                        super::quarters::tests::counting::here(counted);
                        let r = (|| {
                            let c = match kept {
                                Some(c) => c,
                                None => crate::db::open_read(&c2.cfg.data_dir.join("stats.db"))?,
                            };
                            let w = work(&c2, &c, &s2, Newer::default(), off, days2, now)?;
                            let going = rows_of(&w, &o2, |piece| {
                                tokio::runtime::Handle::current().block_on(hand(&tx2, piece, stuck))
                            });
                            Ok((going, c))
                        })();
                        #[cfg(test)]
                        super::quarters::tests::counting::here(false);
                        r
                    })
                    .await;
                match r {
                    Ok(Ok((true, c))) => conn = Some(c),
                    Ok(Ok((false, _))) => return given_up(&tx, broken),
                    Ok(Err(e)) => {
                        broken.send(Err(std::io::Error::other(e)));
                        return;
                    }
                    Err(e) => {
                        broken.send(Err(std::io::Error::other(e.to_string())));
                        return;
                    }
                }
            }
            // The hours from the oldest waiting on, on the database thread.
            let on = (a.max(written_to), b);
            if on.0 < on.1 {
                let (c2, s2, o2) = (core2.clone(), s.clone(), out.clone());
                let r = core2
                    .db
                    .call(move |dbs| {
                        let newer = super::newer_of(
                            &c2.history,
                            &s2,
                            &super::prices_for(&c2, &s2, &[&midnights]),
                            now,
                            false,
                        );
                        let w = work(&c2, &dbs.stats, &s2, newer, on, midnights, now)?;
                        let mut pieces = Vec::new();
                        rows_of(&w, &o2, |piece| {
                            pieces.push(piece);
                            true
                        });
                        Ok(pieces)
                    })
                    .await;
                match r {
                    Ok(pieces) => {
                        for piece in pieces {
                            if !hand(&tx, piece, stuck).await {
                                return given_up(&tx, broken);
                            }
                        }
                    }
                    Err(e) => {
                        broken.send(Err(std::io::Error::other(e)));
                        return;
                    }
                }
            }
        }
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|x| (x, rx)) });
    let mut resp = axum::body::Body::from_stream(stream).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    let slug = homesm_base::ids::slug(&home_name, 40);
    let slug = if slug.is_empty() { "home".to_owned() } else { slug };
    let date = |d: i64| {
        let (y, m, dd) = homesm_base::time::civil_from_days(d);
        format!("{y:04}-{m:02}-{dd:02}")
    };
    let name = if first == last {
        format!("{slug}-energy-{}.csv", date(first))
    } else {
        format!("{slug}-energy-{}-{}.csv", date(first), date(last))
    };
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(resp)
}
