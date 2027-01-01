//! The simulated media server's library: a fixed tree of two folders of
//! music and one of pictures, browsed with `library.browse` as a DLNA
//! server's would be. Its addresses point nowhere real (`sim.invalid`): a
//! simulated player takes them as it takes any address.

use homesm_protocol::{LibraryBrowseParams, LibraryItem, LibraryPage, RpcError, code};

use crate::sim::Sim;
use crate::types::DeviceType;

const BASE: &str = "http://sim.invalid/library";

/// The entries of a folder, by its id; the top folder is `0`.
fn folder(id: &str) -> Option<Vec<LibraryItem>> {
    let track = |id: &str, title: &str, album: &str, secs: f64| {
        LibraryItem::playable(id, title, "audio", format!("{BASE}/{id}.mp3"))
            .mime("audio/mpeg".to_owned())
            .artist("The Simulated Trio".to_owned())
            .album(album.to_owned())
            .duration_s(Some(secs))
    };
    Some(match id {
        "0" => vec![
            LibraryItem::folder("music", "Music").count(Some(2)),
            LibraryItem::folder("pictures", "Pictures").count(Some(1)),
        ],
        "music" => vec![
            LibraryItem::folder("music_morning", "Morning").count(Some(2)),
            LibraryItem::folder("music_evening", "Evening").count(Some(1)),
        ],
        "music_morning" => vec![
            track("first_light", "First Light", "Morning", 214.0),
            track("coffee_steam", "Coffee Steam", "Morning", 187.0),
        ],
        "music_evening" => vec![track("slow_river", "Slow River", "Evening", 301.0)],
        "pictures" => vec![
            LibraryItem::playable("lake", "The lake", "image", format!("{BASE}/lake.jpg"))
                .mime("image/jpeg".to_owned()),
        ],
        _ => return None,
    })
}

impl Sim {
    /// `library.browse` of the simulated media server.
    pub(crate) fn library(&self, p: LibraryBrowseParams) -> Result<LibraryPage, RpcError> {
        let key = self.key_of(&p.device)?;
        let ty = self
            .devices
            .get(&key)
            .map(|d| d.spec.ty)
            .ok_or_else(|| RpcError::new(code::UNKNOWN_DEVICE, format!("no device {}", p.device)))?;
        if ty != DeviceType::MediaServer || p.part != "main" {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("{} has no library at {}", p.device, p.part),
            ));
        }
        let id = p.container.clone().unwrap_or_else(|| "0".into());
        let all =
            folder(&id).ok_or_else(|| RpcError::new(code::INVALID_ARGUMENTS, format!("no folder {id}")))?;
        let total = all.len() as u32;
        let items = all
            .into_iter()
            .skip(p.start as usize)
            .take(p.count() as usize)
            .collect();
        Ok(LibraryPage::new(id, total, p.start, items))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_holds_together() {
        for (id, n) in [
            ("0", 2),
            ("music", 2),
            ("music_morning", 2),
            ("music_evening", 1),
            ("pictures", 1),
        ] {
            let items = folder(id).unwrap();
            assert_eq!(items.len(), n, "{id}");
            for i in items {
                if i.folder {
                    assert_eq!(folder(&i.id).map(|f| f.len() as u32), i.count, "{}", i.id);
                } else {
                    assert!(i.url.unwrap().starts_with("http://"));
                }
            }
        }
        assert!(folder("elsewhere").is_none());
    }
}
