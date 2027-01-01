//! What a demo forgets of its visitors, and when its home is made anew. That
//! it is made anew is in the program's own tests (crates/homesm/tests/demo.rs).

use homesm_base::time::DAY;

use super::*;

const MB: u64 = 1_000_000;

fn temp(what: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("homesm-{what}-{}", homesm_base::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn when_the_home_is_made_anew() {
    let (long, short) = (QUIET, QUIET - Duration::from_secs(1));
    let of = limits(62 * MB, None);
    assert_eq!(of, (WORN, WORN_OUT));
    assert!(!due(99 * MB, of, long), "it is small enough");
    assert!(due(100 * MB, of, long), "nobody is there");
    assert!(!due(149 * MB, of, short), "someone is");
    assert!(due(150 * MB, of, short), "whoever is there");
    // A story whose home is as large as that at its start is not made for ever.
    let of = limits(170 * MB, Some(900 * MB));
    assert_eq!(of, (195 * MB, 220 * MB));
    assert!(!due(170 * MB, of, long));
    // Where the folder may hold 100 MB, it is before the files find no room.
    assert_eq!(limits(60 * MB, Some(40 * MB)), (84 * MB, 92 * MB));
}

#[test]
fn a_folder_counts_what_is_in_its_folders() {
    let dir = temp("size");
    std::fs::create_dir_all(dir.join("history")).unwrap();
    std::fs::write(dir.join("a"), [0; 10]).unwrap();
    std::fs::write(dir.join("history/b"), [0; 5]).unwrap();
    assert_eq!(size_of(&dir), 15);
    assert_eq!(size_of(&dir.join("none")), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// What visitors did goes, over the end of a week too; what the story told,
/// what the home did by itself and what was done just now stays.
#[tokio::test]
async fn what_visitors_did_is_forgotten() {
    let dir = temp("forget");
    let db = crate::db::Db::open(&dir).unwrap();
    // A Sunday's last minutes: the week ends within what is forgotten.
    let monday = 1_798_416_000_000 / DAY * DAY;
    let monday = monday + (8 - i64::from(homesm_base::time::weekday(monday / DAY))) % 7 * DAY;
    let (opened, until) = (monday - 10 * MINUTE, monday + 10 * MINUTE);
    let rows = [
        (opened - MINUTE, "person"),
        (opened + MINUTE, "person"),
        (opened + MINUTE, "scene"),
        (opened + MINUTE, "rule"),
        (monday + MINUTE, "person"),
        (monday + MINUTE, "scene"),
        (monday + MINUTE, "device"),
        (until + MINUTE, "person"),
    ];
    let left = db
        .call(move |dbs| {
            for (n, (t, by)) in rows.iter().enumerate() {
                dbs.history(*t)?
                    .execute(
                        "INSERT INTO activity (id, t, what, cause_by, h) VALUES (?1, ?2, 'change', ?3, 0)",
                        params![t * 1000 + n as i64, t, by],
                    )
                    .map_err(|e| e.to_string())?;
            }
            assert_eq!(dbs.week_names().len(), 2);
            assert_eq!(forget(dbs, opened, until)?, 4);
            assert_eq!(forget(dbs, opened, until)?, 0);
            let mut left = Vec::new();
            for week in dbs.week_names() {
                let conn = dbs.history_named(&week)?;
                let mut q = conn
                    .prepare("SELECT t, cause_by FROM activity ORDER BY id")
                    .map_err(|e| e.to_string())?;
                let of = q
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
                    .and_then(Iterator::collect::<Result<Vec<_>, _>>)
                    .map_err(|e| e.to_string())?;
                left.extend(of);
            }
            Ok(left)
        })
        .await
        .unwrap();
    assert_eq!(
        left,
        [
            (opened - MINUTE, "person".to_owned()),
            (opened + MINUTE, "rule".to_owned()),
            (monday + MINUTE, "device".to_owned()),
            (until + MINUTE, "person".to_owned()),
        ]
    );
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}
