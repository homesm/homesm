//! Format 1 of the home screen: one whole arrangement per person or for the
//! home (favourites, `room_order`, `hidden_rooms`, per place `order`,
//! `hidden` and `cards`, pages with `tiles` and `cards`). The core no longer
//! keeps it: a document of format 1 is checked here and then converted
//! (`convert.rs`).

use std::collections::HashSet;

use serde_json::{Map, Value as Json};

use super::{
    Check, MAX_FAVOURITES, MAX_PAGE_CARDS, MAX_PAGES, MAX_ROOM_CARDS, MAX_ROOMS, array, bad, badges, boolean,
    card, id, keys, object, page_id, step, text,
};

/// A device and part a tile names.
fn tile(v: &Json, at: &str) -> Check {
    let o = object(v, at)?;
    keys(o, at, &["device", "part"], "a tile")?;
    match o.get("device") {
        Some(d) => id(d, &step(at, "device"))?,
        None => return bad(&step(at, "device"), "required"),
    };
    if let Some(p) = o.get("part") {
        id(p, &step(at, "part"))?;
    }
    Ok(())
}

fn tiles(v: &Json, at: &str, max: usize) -> Check {
    for (i, t) in array(v, at, max)?.iter().enumerate() {
        tile(t, &format!("{at}/{i}"))?;
    }
    Ok(())
}

fn place_ids(v: &Json, at: &str) -> Check {
    for (i, p) in array(v, at, MAX_ROOMS)?.iter().enumerate() {
        id(p, &format!("{at}/{i}"))?;
    }
    Ok(())
}

/// A room's or a page's cards: each checked, a device card once per device and part.
fn cards(v: &Json, at: &str, max: usize) -> Check {
    let mut seen = HashSet::new();
    for (i, c) in array(v, at, max)?.iter().enumerate() {
        let a = format!("{at}/{i}");
        if let Some(d) = card(c, &a, None)?
            && !seen.insert(d)
        {
            return bad(&a, "a device card that is there already");
        }
    }
    Ok(())
}

fn rooms(v: &Json, at: &str) -> Check {
    let o = object(v, at)?;
    if o.len() > MAX_ROOMS {
        return bad(at, format!("at most {MAX_ROOMS}"));
    }
    for (place, r) in o {
        if place.is_empty() || place.chars().count() > super::MAX_ID {
            return bad(&step(at, place), "a place id");
        }
        let ra = step(at, place);
        let ro = object(r, &ra)?;
        keys(ro, &ra, &["order", "hidden", "cards"], "a room's arrangement")?;
        for k in ["order", "hidden"] {
            if let Some(x) = ro.get(k) {
                tiles(x, &step(&ra, k), MAX_ROOM_CARDS)?;
            }
        }
        if let Some(x) = ro.get("cards") {
            cards(x, &step(&ra, "cards"), MAX_ROOM_CARDS)?;
        }
    }
    Ok(())
}

fn pages(v: &Json, at: &str) -> Check {
    let mut ids = HashSet::new();
    for (i, p) in array(v, at, MAX_PAGES)?.iter().enumerate() {
        let pa = format!("{at}/{i}");
        let o: &Map<String, Json> = object(p, &pa)?;
        keys(o, &pa, &["id", "name", "icon", "tiles", "cards"], "a page")?;
        let pid = match o.get("id") {
            Some(x) => page_id(x, &step(&pa, "id"))?,
            None => return bad(&step(&pa, "id"), "required"),
        };
        if !ids.insert(pid) {
            return bad(&step(&pa, "id"), "the id of another page");
        }
        match o.get("name") {
            Some(x) => text(x, &step(&pa, "name"), 0, super::MAX_NAME)?,
            None => return bad(&step(&pa, "name"), "required"),
        };
        if let Some(x) = o.get("icon") {
            text(x, &step(&pa, "icon"), 0, 40)?;
        }
        match o.get("tiles") {
            Some(x) => tiles(x, &step(&pa, "tiles"), MAX_PAGE_CARDS)?,
            None => return bad(&step(&pa, "tiles"), "required"),
        }
        if let Some(x) = o.get("cards") {
            cards(x, &step(&pa, "cards"), MAX_PAGE_CARDS)?;
        }
    }
    Ok(())
}

/// Checks a document of format 1, before it is converted.
pub fn check(doc: &Json) -> Check {
    let o = object(doc, "")?;
    if o.get("format").and_then(Json::as_i64) != Some(1) {
        return bad("/format", "format 1");
    }
    keys(
        o,
        "",
        &[
            "format",
            "favourites",
            "room_order",
            "hidden_rooms",
            "rooms",
            "pages",
            "status_lines",
            "badges",
        ],
        "an arrangement",
    )?;
    if let Some(v) = o.get("status_lines") {
        boolean(v, "/status_lines")?;
    }
    if let Some(v) = o.get("badges") {
        badges(v, "/badges")?;
    }
    if let Some(v) = o.get("favourites") {
        tiles(v, "/favourites", MAX_FAVOURITES)?;
    }
    for k in ["room_order", "hidden_rooms"] {
        if let Some(v) = o.get(k) {
            place_ids(v, &format!("/{k}"))?;
        }
    }
    if let Some(v) = o.get("rooms") {
        rooms(v, "/rooms")?;
    }
    if let Some(v) = o.get("pages") {
        pages(v, "/pages")?;
    }
    if doc.to_string().len() > super::MAX_BYTES {
        return bad("", "an arrangement is at most 64 KiB");
    }
    Ok(())
}
