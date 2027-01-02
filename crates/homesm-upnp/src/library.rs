//! A DLNA media server's library: UPnP's ContentDirectory, browsed one
//! page of a folder at a time with `Browse` (`BrowseDirectChildren`), its
//! answer a DIDL-Lite document of the folder's containers and items. An
//! item to play is one of its resources (`res`) offered over HTTP
//! (`http-get`), the first one, as servers list the original first.

use homesm_protocol::LibraryItem;

use crate::soap::{self, SoapError, arg};
use crate::url::Url;
use homesm_modkit::xml::{self, Item};

/// Texts are cut to this many characters, addresses refused past this.
const MAX_TEXT: usize = 256;
const MAX_URL: usize = 1024;
/// A folder's id, at most.
pub const MAX_ID: usize = 256;
/// UPnP's error for an object the server does not have.
pub const NO_SUCH_OBJECT: u32 = 701;

/// One page of a folder: its entries and how many the folder holds.
pub async fn browse(
    control: &Url,
    service: &str,
    container: &str,
    start: u32,
    count: u32,
) -> Result<(Vec<LibraryItem>, u32), SoapError> {
    let (start, count) = (start.to_string(), count.to_string());
    let args = [
        ("ObjectID", container),
        ("BrowseFlag", "BrowseDirectChildren"),
        ("Filter", "*"),
        ("StartingIndex", start.as_str()),
        ("RequestedCount", count.as_str()),
        ("SortCriteria", ""),
    ];
    let a = soap::call(control, service, "Browse", &args).await?;
    let items = page(arg(&a, "Result").unwrap_or_default(), control);
    let total = arg(&a, "TotalMatches")
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(items.len() as u32);
    Ok((items, total))
}

/// `0:03:12.000` as seconds.
fn duration(s: &str) -> Option<f64> {
    let mut parts = s.trim().split(':').rev();
    let secs: f64 = parts.next()?.parse().ok()?;
    let mins: f64 = parts.next().map_or(Some(0.0), |m| m.parse().ok())?;
    let hours: f64 = parts.next().map_or(Some(0.0), |h| h.parse().ok())?;
    let d = hours * 3600.0 + mins * 60.0 + secs;
    (d.is_finite() && d >= 0.0).then_some(d)
}

/// The sort of an item from its `upnp:class`.
fn kind(class: &str) -> &'static str {
    if class.starts_with("object.item.audioItem") {
        "audio"
    } else if class.starts_with("object.item.videoItem") {
        "video"
    } else if class.starts_with("object.item.imageItem") {
        "image"
    } else {
        "other"
    }
}

#[derive(Default)]
struct Entry {
    id: String,
    folder: bool,
    count: Option<u32>,
    title: String,
    class: String,
    artist: Option<String>,
    album: Option<String>,
    art: Option<String>,
    url: Option<String>,
    mime: Option<String>,
    duration: Option<f64>,
    /// The resource being read is offered over HTTP.
    res_http: bool,
    res_mime: Option<String>,
    res_duration: Option<f64>,
}

/// An address made absolute against the server's, only `http` or `https`.
fn address(base: &Url, href: &str) -> Option<String> {
    let href = href.trim();
    let abs = if href.starts_with("http://") || href.starts_with("https://") {
        href.to_owned()
    } else {
        base.join(href)?.to_string()
    };
    (abs.len() <= MAX_URL && !abs.contains(char::is_whitespace)).then_some(abs)
}

/// The entries of a DIDL-Lite page, in its order.
pub fn page(didl: &str, base: &Url) -> Vec<LibraryItem> {
    let mut out = Vec::new();
    let mut e: Option<Entry> = None;
    let _ = xml::walk(didl, |path, item| {
        let name = path.last().map(String::as_str).unwrap_or("");
        let depth = path.len();
        match item {
            // DIDL-Lite's own entries are its children: depth 2.
            Item::Open(x) if depth == 2 && (name == "container" || name == "item") => {
                e = Some(Entry {
                    id: xml::attr(x, "id").unwrap_or_default(),
                    folder: name == "container",
                    count: xml::attr(x, "childCount").and_then(|c| c.trim().parse().ok()),
                    ..Entry::default()
                });
            }
            Item::Open(x) if depth == 3 && name == "res" => {
                if let Some(e) = e.as_mut() {
                    let info = xml::attr(x, "protocolInfo").unwrap_or_default();
                    let mut f = info.split(':');
                    e.res_http = f.next() == Some("http-get");
                    e.res_mime = f
                        .nth(1)
                        .filter(|m| !m.is_empty() && *m != "*")
                        .map(|m| xml::cut(m, 100));
                    e.res_duration = xml::attr(x, "duration").as_deref().and_then(duration);
                }
            }
            Item::Text(t) if depth == 3 => {
                if let Some(e) = e.as_mut() {
                    let text = || xml::cut(t.trim(), MAX_TEXT);
                    match name {
                        "title" => e.title = text(),
                        "class" => e.class = text(),
                        "artist" | "creator" if e.artist.is_none() => e.artist = Some(text()),
                        "album" => e.album = Some(text()),
                        "albumArtURI" if e.art.is_none() => e.art = address(base, t),
                        "res" if e.url.is_none() && e.res_http => {
                            e.url = address(base, t);
                            if e.url.is_some() {
                                e.mime = e.res_mime.take();
                                e.duration = e.res_duration.take();
                            }
                        }
                        _ => {}
                    }
                }
            }
            Item::Close if depth == 2 && (name == "container" || name == "item") => {
                if let Some(x) = e.take()
                    && !x.id.is_empty()
                    && x.id.len() <= MAX_ID
                {
                    let it = if x.folder {
                        LibraryItem::folder(x.id, x.title).count(x.count)
                    } else {
                        // An item with no address over HTTP cannot be played here.
                        let Some(url) = x.url else { return true };
                        LibraryItem::playable(x.id, x.title, kind(&x.class), url)
                            .mime(x.mime)
                            .duration_s(x.duration)
                    };
                    out.push(it.artist(x.artist).album(x.album).art(x.art));
                }
            }
            _ => {}
        }
        true
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page as a MiniDLNA (ReadyMedia) server answers it.
    const PAGE: &str = r#"<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/" xmlns:dlna="urn:schemas-dlna-org:metadata-1-0/">
<container id="1$4$12" parentID="1$4" restricted="1" searchable="1" childCount="5"><dc:title>Kind of Blue</dc:title><upnp:class>object.container.album.musicAlbum</upnp:class><upnp:artist>Miles Davis</upnp:artist></container>
<item id="1$4$13" parentID="1$4" restricted="1"><dc:title>So What</dc:title><upnp:class>object.item.audioItem.musicTrack</upnp:class><dc:creator>Miles Davis</dc:creator><upnp:album>Kind of Blue</upnp:album><upnp:albumArtURI dlna:profileID="JPEG_TN">/AlbumArt/13-1.jpg</upnp:albumArtURI><res size="22521344" duration="0:09:22.000" bitrate="40000" protocolInfo="http-get:*:audio/mpeg:DLNA.ORG_PN=MP3">http://192.168.1.40:8200/MediaItems/13.mp3</res><res protocolInfo="rtsp-rtp-udp:*:audio/mpeg:*">rtsp://192.168.1.40/13</res></item>
<item id="1$4$14" parentID="1$4" restricted="1"><dc:title>Holiday &amp; friends</dc:title><upnp:class>object.item.videoItem</upnp:class><res protocolInfo="http-get:*:video/mp4:*">/MediaItems/14.mp4</res></item>
<item id="1$4$15" parentID="1$4" restricted="1"><dc:title>Only over RTSP</dc:title><upnp:class>object.item.audioItem</upnp:class><res protocolInfo="rtsp-rtp-udp:*:audio/mpeg:*">rtsp://192.168.1.40/15</res></item>
</DIDL-Lite>"#;

    #[test]
    fn a_page_is_read() {
        let base = Url::parse("http://192.168.1.40:8200/ctl/ContentDir").unwrap();
        let items = page(PAGE, &base);
        assert_eq!(items.len(), 3, "the item without an HTTP address is left out");
        let a = &items[0];
        assert!(a.folder);
        assert_eq!(a.id, "1$4$12");
        assert_eq!(a.title, "Kind of Blue");
        assert_eq!(a.count, Some(5));
        assert_eq!(a.artist.as_deref(), Some("Miles Davis"));
        let t = &items[1];
        assert!(!t.folder);
        assert_eq!(t.kind.as_deref(), Some("audio"));
        assert_eq!(
            t.url.as_deref(),
            Some("http://192.168.1.40:8200/MediaItems/13.mp3")
        );
        assert_eq!(t.mime.as_deref(), Some("audio/mpeg"));
        assert_eq!(t.duration_s, Some(562.0));
        assert_eq!(t.album.as_deref(), Some("Kind of Blue"));
        assert_eq!(
            t.art.as_deref(),
            Some("http://192.168.1.40:8200/AlbumArt/13-1.jpg")
        );
        let v = &items[2];
        assert_eq!(v.title, "Holiday & friends");
        assert_eq!(v.kind.as_deref(), Some("video"));
        assert_eq!(
            v.url.as_deref(),
            Some("http://192.168.1.40:8200/MediaItems/14.mp4")
        );
    }

    #[test]
    fn durations_and_broken_pages() {
        assert_eq!(duration("0:03:12.500"), Some(192.5));
        assert_eq!(duration("12.0"), Some(12.0));
        assert_eq!(duration("x"), None);
        let base = Url::parse("http://192.168.1.40/").unwrap();
        assert!(page("", &base).is_empty());
        assert!(page("<DIDL-Lite><item", &base).is_empty());
        assert!(page("NOT_IMPLEMENTED", &base).is_empty());
    }
}
