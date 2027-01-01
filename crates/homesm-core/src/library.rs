//! A media library's folders, browsed for a screen
//! (docs/contracts/api.md, "A media library"): `GET
//! /devices/{id}/library` asks the device's module with `library.browse`
//! and passes the page on, checked and cut to the protocol's limits. What
//! is found is played on a player with `play_url`, through the one command
//! path, with the player's rights.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use homesm_protocol::{self as proto, LibraryBrowseParams, LibraryPage, method};
use serde::Deserialize;
use serde_json::json;

use crate::api::{ApiError, Auth, R, ok, visible_device};
use crate::core::{Core, lock};
use crate::model::Right;

const CAPABILITY: &str = "media_library";
/// A folder's id, at most this long.
const MAX_CONTAINER: usize = 256;
const MAX_TEXT: usize = 256;
const MAX_URL: usize = 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryQuery {
    part: Option<String>,
    container: Option<String>,
    start: Option<u32>,
    count: Option<u32>,
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// The page as the API gives it: every text within its limit, an address
/// only when it is `http` or `https`, at most a page's entries.
fn checked(mut page: LibraryPage) -> LibraryPage {
    let addr = |u: Option<String>| {
        u.filter(|u| (u.starts_with("http://") || u.starts_with("https://")) && u.len() <= MAX_URL)
    };
    page.container = cut(&page.container, MAX_CONTAINER);
    page.items.truncate(LibraryBrowseParams::MAX_COUNT as usize);
    page.items
        .retain(|i| !i.id.is_empty() && i.id.len() <= MAX_CONTAINER);
    for i in &mut page.items {
        i.title = cut(&i.title, MAX_TEXT);
        i.url = addr(i.url.take());
        i.art = addr(i.art.take());
        i.artist = i.artist.take().map(|a| cut(&a, MAX_TEXT));
        i.album = i.album.take().map(|a| cut(&a, MAX_TEXT));
        i.mime = i.mime.take().map(|a| cut(&a, 100));
        i.kind = i
            .kind
            .take()
            .filter(|k| matches!(k.as_str(), "audio" | "video" | "image" | "other"));
        i.duration_s = i.duration_s.filter(|d| d.is_finite() && *d >= 0.0);
    }
    page
}

pub async fn device_library(
    State(core): State<Arc<Core>>,
    Auth(p): Auth,
    Path(id): Path<String>,
    Query(q): Query<LibraryQuery>,
) -> R {
    visible_device(&core, &p, &id, Right::See)?;
    let part = q.part.unwrap_or_else(|| "main".into());
    if q.container
        .as_ref()
        .is_some_and(|c| c.is_empty() || c.len() > MAX_CONTAINER)
    {
        return Err(ApiError::invalid(
            "container",
            "a folder's id of 1 to 256 characters",
        ));
    }
    let count = q.count.unwrap_or(LibraryBrowseParams::COUNT);
    if !(1..=LibraryBrowseParams::MAX_COUNT).contains(&count) {
        return Err(ApiError::invalid("count", "1 to 100 entries"));
    }
    let (module, device, module_part) = {
        let m = lock(&core.model);
        let d = m.devices.get(&id).ok_or_else(|| ApiError::not_found("device"))?;
        if d.part_capability(&part, CAPABILITY).is_none() {
            return Err(ApiError::unsupported(format!("part {part} is no media library")));
        }
        (
            d.module.clone(),
            d.module_device.clone(),
            d.module_part(&part).to_owned(),
        )
    };
    if !core.host.offers(&module, proto::offer::LIBRARY) {
        return Err(ApiError::unsupported("its module does not browse libraries"));
    }
    let params = json!({
        "device": device,
        "part": module_part,
        "container": q.container,
        "start": q.start.unwrap_or(0),
        "count": count,
    });
    let answer = core
        .host
        .call(&module, method::LIBRARY_BROWSE, params, proto::REQUEST_TIMEOUT_MS)
        .await
        .map_err(ApiError::module)?;
    let page: LibraryPage = serde_json::from_value(answer)
        .map_err(|e| ApiError::internal(format!("the module's page of a library: {e}")))?;
    ok(json!(checked(page)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use homesm_protocol::LibraryItem;

    #[test]
    fn a_page_is_checked() {
        let page = LibraryPage::new(
            "1$4",
            3,
            0,
            vec![
                LibraryItem::playable("a", "So What", "audio", "http://192.168.1.40/a.mp3")
                    .art("file:///etc/passwd".to_owned()),
                LibraryItem::playable("b", "x".repeat(400), "weird", "ftp://192.168.1.40/b.mp3"),
                LibraryItem::folder("", "nameless"),
            ],
        );
        let c = checked(page);
        assert_eq!(c.items.len(), 2);
        assert_eq!(c.items[0].url.as_deref(), Some("http://192.168.1.40/a.mp3"));
        assert_eq!(c.items[0].art, None);
        assert_eq!(c.items[1].url, None);
        assert_eq!(c.items[1].kind, None);
        assert_eq!(c.items[1].title.chars().count(), MAX_TEXT);
    }
}
