use std::sync::{Arc, Mutex};

use axum::extract::{Query, RawQuery};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get as aget;
use homesm_base::time::{MINUTE, SECOND, parse_rfc3339};
use homesm_modkit::https::crc32;

use super::png::read;
use super::watch::{Spot, is_rain, nearest};
use super::*;

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    let mut c = kind.to_vec();
    c.extend_from_slice(body);
    out.extend_from_slice(&c);
    out.extend_from_slice(&crc32(&c).to_be_bytes());
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i16::from(a), i16::from(b), i16::from(c));
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// A PNG of raw rows (`bpp` bytes a pixel), each row filtered by its number
/// (types 0 to 4 in turn), as an encoder would.
fn encode(
    w: u32,
    h: u32,
    color: u8,
    depth: u8,
    rows: &[Vec<u8>],
    bpp: usize,
    extra: &[(&[u8; 4], Vec<u8>)],
) -> Vec<u8> {
    let mut raw = Vec::new();
    let mut above = vec![0u8; rows[0].len()];
    for (y, row) in rows.iter().enumerate() {
        let kind = (y % 5) as u8;
        raw.push(kind);
        for i in 0..row.len() {
            let a = if i >= bpp { row[i - bpp] } else { 0 };
            let b = above[i];
            let c = if i >= bpp { above[i - bpp] } else { 0 };
            raw.push(row[i].wrapping_sub(match kind {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((u16::from(a) + u16::from(b)) / 2) as u8,
                _ => paeth(a, b, c),
            }));
        }
        above.clone_from(row);
    }
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut head = Vec::new();
    head.extend_from_slice(&w.to_be_bytes());
    head.extend_from_slice(&h.to_be_bytes());
    head.extend_from_slice(&[depth, color, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &head);
    for (k, b) in extra {
        chunk(&mut out, k, b);
    }
    // In two pieces, as an encoder may split its data.
    let z = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    let mid = z.len() / 2;
    chunk(&mut out, b"IDAT", &z[..mid]);
    chunk(&mut out, b"IDAT", &z[mid..]);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn rgba_png(w: u32, h: u32, px: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let rows: Vec<Vec<u8>> = (0..h).map(|y| (0..w).flat_map(|x| px(x, y)).collect()).collect();
    encode(w, h, 6, 8, &rows, 4, &[])
}

const RAIN: [u8; 4] = [1, 153, 52, 255];
const CLEAR: [u8; 4] = [0, 0, 0, 0];

#[test]
fn a_png_is_read_row_by_row_with_every_filter() {
    let px = |x: u32, y: u32| [(x * 7) as u8, (y * 13) as u8, (x ^ y) as u8, (x + y) as u8];
    let png = rgba_png(37, 23, px);
    let p = read(&png).unwrap();
    assert_eq!((p.width, p.height), (37, 23));
    let mut seen = 0;
    p.rows(23, |y, row| {
        for (x, got) in row.iter().enumerate() {
            assert_eq!(*got, px(x as u32, y), "pixel {x}, {y}");
        }
        seen += 1;
    })
    .unwrap();
    assert_eq!(seen, 23);
    // The unpacker is all the picture costs beside two rows (docs/maps.md).
    let state = std::mem::size_of::<miniz_oxide::inflate::stream::InflateState>();
    assert!(state < 48 * 1024, "{state} B");
    // Only the rows asked for are unpacked.
    let mut last = 0;
    p.rows(5, |y, _| last = y).unwrap();
    assert_eq!(last, 4);
}

#[test]
fn a_palette_png_with_transparency_is_read() {
    // 4 bits a pixel: index x % 3, the first colour transparent.
    let (w, h) = (9u32, 4u32);
    let rows: Vec<Vec<u8>> = (0..h)
        .map(|_| {
            let idx: Vec<u8> = (0..w).map(|x| (x % 3) as u8).collect();
            idx.chunks(2)
                .map(|p| (p[0] << 4) | p.get(1).copied().unwrap_or(0))
                .collect()
        })
        .collect();
    let palette = vec![0, 0, 0, 255, 0, 0, 0, 0, 255];
    let png = encode(w, h, 3, 4, &rows, 1, &[(b"PLTE", palette), (b"tRNS", vec![0])]);
    let p = read(&png).unwrap();
    p.rows(h, |_, row| {
        assert_eq!(row[0], [0, 0, 0, 0]);
        assert_eq!(row[1], [255, 0, 0, 255]);
        assert_eq!(row[2], [0, 0, 255, 255]);
        assert_eq!(row[8], [0, 0, 255, 255]);
    })
    .unwrap();
}

#[test]
fn a_png_that_is_not_read_says_why() {
    assert!(read(b"<ServiceExceptionReport/>").is_err());
    let mut png = rgba_png(4, 4, |_, _| RAIN);
    png[8 + 8 + 12] = 1; // interlaced
    assert!(read(&png).unwrap_err().contains("interlaced"));
    let png = rgba_png(64, 64, |_, _| RAIN);
    let cut = &png[..png.len() / 2];
    let p = read(cut);
    assert!(p.is_err() || p.unwrap().rows(64, |_, _| {}).is_err());
}

#[test]
fn rain_is_coloured_and_opaque() {
    assert!(is_rain(RAIN, true));
    assert!(is_rain([51, 255, 255, 255], true), "DWD's lightest rain");
    assert!(is_rain([204, 0, 152, 255], true), "DWD's 75 to 100 mm/h");
    assert!(!is_rain([126, 126, 126, 77], true), "DWD's veil beyond its reach");
    assert!(
        !is_rain([251, 0, 255, 255], true),
        "DWD's line where its reach ends"
    );
    assert!(!is_rain([195, 50, 230, 255], true));
    assert!(is_rain([251, 0, 255, 255], false), "magenta is rain elsewhere");
    assert!(!is_rain([255, 255, 255, 255], false));
    assert!(!is_rain(CLEAR, false));
    assert!(!is_rain([8, 70, 254, 100], false), "less than half opaque");
}

#[test]
fn the_nearest_rain_is_measured_from_the_home() {
    let km = 2.0 * watch::REACH_M / 1000.0 / f64::from(watch::WINDOW_PX);
    let at = Spot {
        x: 32.0,
        y: 32.0,
        km_x: km,
        km_y: km,
        edge: 0,
    };
    let dry = rgba_png(64, 64, |_, _| CLEAR);
    assert_eq!(nearest(&read(&dry).unwrap(), at, false).unwrap(), None);
    // Rain 10 pixels east of the home: about 8 km.
    let east = rgba_png(64, 64, |x, y| if x == 42 && y == 32 { RAIN } else { CLEAR });
    let d = nearest(&read(&east).unwrap(), at, false).unwrap().unwrap();
    assert!((d - 10.0 * km).abs() < 0.5, "{d}");
    // Rain on the home and further away: the home's.
    let here = rgba_png(64, 64, |x, y| {
        if (x == 32 && y == 31) || x == 5 {
            RAIN
        } else {
            CLEAR
        }
    });
    let d = nearest(&read(&here).unwrap(), at, false).unwrap().unwrap();
    assert!(d < 1.0, "{d}");
    // A corner is more than 25 km away.
    let corner = rgba_png(64, 64, |x, y| if x == 0 && y == 0 { RAIN } else { CLEAR });
    assert_eq!(nearest(&read(&corner).unwrap(), at, false).unwrap(), None);
    // A picture's edge is left out where the source draws its area's edge.
    let framed = rgba_png(64, 64, |x, _| if x == 63 { [255, 0, 0, 255] } else { CLEAR });
    let near_edge = Spot {
        x: 60.0,
        edge: 3,
        ..at
    };
    assert_eq!(nearest(&read(&framed).unwrap(), near_edge, false).unwrap(), None);
}

fn source_at(lat: f64, lon: f64) -> Result<&'static str, None_> {
    plan_for(AUTO, Some((lat, lon))).map(|p| p.source.id)
}

#[test]
fn each_place_takes_the_first_source_whose_area_holds_it() {
    for (lat, lon, want) in [
        (46.0569, 14.5058, "arso"),     // Ljubljana
        (46.6247, 14.3053, "arso"),     // Klagenfurt
        (47.0707, 15.4395, "arso"),     // Graz
        (45.8150, 15.9819, "arso"),     // Zagreb
        (52.52, 13.405, "dwd"),         // Berlin
        (47.6603, 9.1758, "dwd"),       // Konstanz
        (46.948, 7.4474, "dwd"),        // Bern
        (47.2692, 11.4041, "dwd"),      // Innsbruck
        (50.0755, 14.4378, "dwd"),      // Prague
        (40.7128, -74.006, "noaa"),     // New York
        (47.6062, -122.3321, "noaa"),   // Seattle
        (42.3314, -83.0458, "noaa"),    // Detroit
        (42.8864, -78.8784, "noaa"),    // Buffalo
        (61.2181, -149.9003, "noaa"),   // Anchorage
        (21.3069, -157.8583, "noaa"),   // Honolulu
        (43.6532, -79.3832, "geomet"),  // Toronto
        (45.5019, -73.5674, "geomet"),  // Montreal
        (45.4215, -75.6972, "geomet"),  // Ottawa
        (44.6488, -63.5752, "geomet"),  // Halifax
        (49.2827, -123.1207, "geomet"), // Vancouver
        (48.4284, -123.3656, "geomet"), // Victoria
        (51.0447, -114.0719, "geomet"), // Calgary
    ] {
        assert_eq!(source_at(lat, lon), Ok(want), "{lat}, {lon}");
    }
    for (lat, lon) in [
        (46.2044, 6.1432),
        (48.2082, 16.3738),
        (50.4501, 30.5234),
        (48.8566, 2.3522),
        (35.68, 139.69),
    ] {
        assert_eq!(source_at(lat, lon), Err(None_::NotCovered), "{lat}, {lon}");
    }
    assert_eq!(plan_for(OFF, Some((52.5, 13.4))).err(), Some(None_::Off));
    assert_eq!(plan_for(AUTO, None).err(), Some(None_::NoPlace));
    // Chosen by hand, a source is taken anywhere.
    assert_eq!(
        plan_for("dwd", Some((48.2082, 16.3738))).map(|p| p.source.id),
        Ok("dwd")
    );
    // NOAA's layer follows the place.
    let ak = plan_for(AUTO, Some((61.2181, -149.9003))).ok().unwrap();
    assert_eq!(ak.layer.map(|l| l.layer), Some("alaska_bref_qcd"));
    let hi = plan_for(AUTO, Some((21.3069, -157.8583))).ok().unwrap();
    assert_eq!(hi.layer.map(|l| l.layer), Some("hawaii_bref_qcd"));
}

#[test]
fn a_wms_area_is_four_tiles_with_the_home_inside_its_middle() {
    for (lat, lon) in [
        (52.52, 13.405),
        (47.6603, 9.1758),
        (40.7128, -74.006),
        (61.2181, -149.9003),
        (-33.9, 18.4),
    ] {
        let p = plan_for("dwd", Some((lat, lon))).ok().unwrap();
        let bd = p.bounds;
        let (w, h) = (bd.east - bd.west, bd.north - bd.south);
        assert!((w - 2.0 * 360.0 / 128.0).abs() < 1e-9, "{w}");
        assert!(
            lon - bd.west >= w / 4.0 - 1e-9 && bd.east - lon >= w / 4.0 - 1e-9,
            "{lat}, {lon}: {bd:?}"
        );
        // In latitude the quarter is of Mercator's metres, so a little less in degrees.
        assert!(
            lat - bd.south >= h / 5.0 && bd.north - lat >= h / 5.0,
            "{lat}, {lon}: {bd:?}"
        );
        let parts: Vec<&str> = p.area.split('-').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "7");
        let m = p.mercator.unwrap();
        assert!((m[2] - m[0] - (m[3] - m[1])).abs() < 1e-6, "square");
    }
    let si = plan_for(AUTO, Some((46.0569, 14.5058))).ok().unwrap();
    assert_eq!(si.area, "all");
    assert_eq!(si.bounds.north, 47.42);
}

#[test]
fn times_come_from_a_wms_time_dimension() {
    let t = |s: &str| parse_rfc3339(s).unwrap();
    let now = t("2026-11-11T23:17:00Z");
    // DWD's: four days, two hours ahead with its nowcast.
    let dwd = "2026-11-08T00:00:00.000Z/2026-11-12T01:10:00.000Z/PT5M";
    let analysed = t("2026-11-11T23:10:00Z");
    let times = wms_times(dwd, now - BACK - 15 * MINUTE, analysed);
    let frames = thin(&times);
    assert_eq!(frames.len(), MAX_FRAMES);
    assert_eq!(*frames.last().unwrap(), analysed);
    assert_eq!(frames[0], analysed - BACK + SLOT);
    // GeoMet's: three hours of six minutes.
    let geomet = "2026-11-11T20:12:00Z/2026-11-11T23:12:00Z/PT6M";
    let frames = thin(&wms_times(geomet, now - BACK - 15 * MINUTE, now));
    assert_eq!(frames.len(), 20);
    assert_eq!(*frames.last().unwrap(), t("2026-11-11T23:12:00Z"));
    // NOAA's: instants about two minutes apart, shown one each 5 minutes.
    let mut list = Vec::new();
    let mut at = t("2026-11-11T21:18:07Z");
    let mut i = 0;
    while at <= t("2026-11-11T23:16:15Z") {
        list.push(format_rfc3339(at));
        at += 2 * MINUTE + (i % 3) * 7 * SECOND;
        i += 1;
    }
    let frames = thin(&wms_times(&list.join(","), now - BACK - 15 * MINUTE, now));
    assert!(
        frames.len() <= MAX_FRAMES && frames.len() >= 22,
        "{}",
        frames.len()
    );
    assert!(frames.windows(2).all(|w| w[1] - w[0] >= 3 * MINUTE), "{frames:?}");
    assert!(frames.last().unwrap() - frames[0] <= BACK);
    // Later pictures change only the newest: a browser keeps the others.
    list.push(format_rfc3339(at));
    list.push(format_rfc3339(at + 2 * MINUTE));
    let later = thin(&wms_times(&list.join(","), now - BACK, now + 5 * MINUTE));
    let new = later.iter().filter(|t| !frames.contains(t)).count();
    assert!(new <= 1, "{frames:?} {later:?}");
    assert_eq!(period("PT1H30M"), Some(90 * MINUTE));
    assert_eq!(period("P1D"), None);
    assert_eq!(unstamp("20261111T231015Z.png"), Some(t("2026-11-11T23:10:15Z")));
    assert_eq!(stamp(t("2026-11-11T23:10:15Z")), "20261111T231015Z");
    assert_eq!(unstamp("2026-11-11.png"), None);
}

#[test]
fn a_dimension_is_found_by_its_name() {
    let caps = r#"<Layer><Dimension name="time" default="current" units="ISO8601">2026-11-08T00:00:00Z/2026-11-12T01:10:00Z/PT5M</Dimension>
<Dimension name="REFERENCE_TIME" default="2026-11-11T23:10:00.000Z" units="ISO8601">2026-11-08T00:00:00.000Z,2026-11-08T00:05:00.000Z</Dimension></Layer>"#;
    assert_eq!(
        dimension(caps, "time").unwrap().0,
        "2026-11-08T00:00:00Z/2026-11-12T01:10:00Z/PT5M"
    );
    assert_eq!(
        dimension(caps, "reference_time").unwrap().1,
        Some("2026-11-11T23:10:00.000Z")
    );
    assert!(dimension(caps, "elevation").is_none());
}

#[test]
fn arsos_list_gives_each_pictures_path() {
    let j = json!([
        { "valid": "2026-11-11T23:05:00Z", "mode": "ANL", "path": "/api/1.0/static/inca/inca_si0zm_20261111-2305+0000.png" },
        { "valid": "2026-11-11T23:10:00Z", "mode": "ANL", "path": "/api/1.0/static/inca/inca_si0zm_20261111-2310+0000.png" },
        { "valid": "2026-11-11T23:15:00Z", "mode": "FCT", "path": "/api/1.0/static/inca/x.png" },
        { "valid": "2026-11-11T23:20:00Z", "path": "/../../etc/passwd.png" },
        { "valid": "nonsense", "path": "/a.png" }
    ]);
    let l = listed(&j);
    assert_eq!(l.len(), 2);
    assert_eq!(l[1].1, "/api/1.0/static/inca/inca_si0zm_20261111-2310+0000.png");
}

/// A fake DWD and ARSO on this machine, counting the pictures asked for.
async fn fake(newest: i64) -> (String, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (a1, a2) = (asked.clone(), asked.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let caps = format!(
        r#"<WMS_Capabilities><Layer><Dimension name="time" default="current">{}/{}/PT5M</Dimension><Dimension name="REFERENCE_TIME" default="{}">x</Dimension></Layer></WMS_Capabilities>"#,
        format_rfc3339(newest - 4 * 3600 * SECOND),
        format_rfc3339(newest + 2 * 3600 * SECOND),
        format_rfc3339(newest)
    );
    let arso = json!([
        { "valid": format_rfc3339(newest - 5 * MINUTE), "mode": "ANL", "path": "/api/1.0/static/inca/a.png" },
        { "valid": format_rfc3339(newest), "mode": "ANL", "path": "/api/1.0/static/inca/b.png" }
    ]);
    let app = axum::Router::new()
        .route(
            "/maps.dwd.de/geoserver/dwd/Niederschlagsradar/wms",
            aget(move || {
                let c = caps.clone();
                async move { ([(header::CONTENT_TYPE, "application/vnd.ogc.wms_xml")], c) }
            }),
        )
        .route(
            "/maps.dwd.de/geoserver/dwd/wms",
            aget(
                move |RawQuery(q): RawQuery, Query(p): Query<std::collections::HashMap<String, String>>| {
                    let a = a1.clone();
                    async move {
                        a.lock().unwrap().push(q.unwrap_or_default());
                        let side: u32 = p.get("WIDTH").and_then(|w| w.parse().ok()).unwrap_or(1);
                        if p.get("TIME").is_some_and(|t| t.starts_with("1999")) {
                            // DWD's way of saying it has no such time.
                            return (
                                [(header::CONTENT_TYPE, "text/xml")],
                                b"<ServiceExceptionReport/>".to_vec(),
                            )
                                .into_response();
                        }
                        // Rain 4 pixels east of the middle.
                        let png = rgba_png(side, side, |x, y| {
                            if x == side / 2 + 4 && y == side / 2 {
                                RAIN
                            } else {
                                CLEAR
                            }
                        });
                        ([(header::CONTENT_TYPE, "image/png")], png).into_response()
                    }
                },
            ),
        )
        .route(
            "/vreme.arso.gov.si/api/1.0/inca_precip_data/",
            aget(move || {
                let j = arso.clone();
                async move { axum::Json(j) }
            }),
        )
        .route(
            "/vreme.arso.gov.si/api/1.0/static/inca/{name}",
            aget(move |axum::extract::Path(name): axum::extract::Path<String>| {
                let a = a2.clone();
                async move {
                    a.lock().unwrap().push(name);
                    // Rain over the middle of Slovenia.
                    let png = rgba_png(800, 600, |x, y| {
                        if (355..365).contains(&x) && (292..302).contains(&y) {
                            [0, 120, 254, 255]
                        } else {
                            CLEAR
                        }
                    });
                    ([(header::CONTENT_TYPE, "image/png")], png).into_response()
                }
            }),
        )
        .fallback(|| async { StatusCode::NOT_FOUND });
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (base, asked)
}

fn radar_at(dir: &std::path::Path, base: &str) -> Radar {
    Radar::with(dir, vec!["127.0.0.1".into()], Some(base.to_owned()))
}

#[tokio::test]
async fn pictures_are_listed_fetched_once_and_kept() {
    let now = now_ms();
    let newest = (now - 5 * MINUTE) / (5 * MINUTE) * (5 * MINUTE);
    let (base, asked) = fake(newest).await;
    let dir = std::env::temp_dir().join(format!("homesm-radar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let r = radar_at(&dir, &base);
    let plan = plan_for(AUTO, Some((52.52, 13.405))).ok().unwrap();
    let l = r.listing(&plan, now).await;
    assert_eq!(l.problem, None);
    assert_eq!(l.frames.len(), MAX_FRAMES);
    assert_eq!(
        l.frames.last().unwrap().0,
        newest,
        "nothing past the newest analysis"
    );
    let due = newest + 10 * MINUTE;
    assert_eq!(l.next, if due > now { due } else { now + RELIST });
    let a = r.picture(&plan, newest, &l).await.unwrap();
    let b = r.picture(&plan, newest, &l).await.unwrap();
    assert_eq!(a, b);
    assert_eq!(asked.lock().unwrap().len(), 1, "the second came from the store");
    let q = asked.lock().unwrap()[0].clone();
    assert!(
        q.contains("CRS=EPSG:3857") && q.contains("WIDTH=512") && q.contains("FORMAT=image%2Fpng8"),
        "{q}"
    );
    // A time that is not listed is not fetched.
    let e = r.picture(&plan, newest - 3 * MINUTE, &l).await.unwrap_err();
    assert_eq!(e.code, "not_found");
    // A service answering an error as XML gives no picture.
    let mut odd = l.clone();
    let y1999 = parse_rfc3339("1999-01-01T00:00:00Z").unwrap();
    odd.frames.push((y1999, None));
    let e = r.picture(&plan, y1999, &odd).await.unwrap_err();
    assert_eq!(e.code, "service_unavailable");
    // The rain radar device's window: the rain 4 of 64 pixels east, about 3 km.
    let png = r.window(&plan, newest).await.unwrap();
    let p = read(&png).unwrap();
    assert_eq!(p.width, watch::WINDOW_PX);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn arsos_pictures_are_its_own() {
    let now = now_ms();
    let newest = (now - 10 * MINUTE) / (5 * MINUTE) * (5 * MINUTE);
    let (base, asked) = fake(newest).await;
    let dir = std::env::temp_dir().join(format!("homesm-radar-arso-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let r = radar_at(&dir, &base);
    let plan = plan_for(AUTO, Some((46.0569, 14.5058))).ok().unwrap();
    let l = r.listing(&plan, now).await;
    assert_eq!(l.frames.len(), 2);
    assert_eq!(l.frames[1].1.as_deref(), Some("/api/1.0/static/inca/b.png"));
    let png = r.picture(&plan, newest, &l).await.unwrap();
    assert_eq!(asked.lock().unwrap().as_slice(), ["b.png"]);
    // Ljubljana is at about pixel (360, 297): the rain is within 2 km.
    let p = read(&png).unwrap();
    let sp = Spot {
        x: (14.5058 - 12.1) / (17.44 - 12.1) * 800.0,
        y: (47.42 - 46.0569) / (47.42 - 44.67) * 600.0,
        km_x: 5.34 / 800.0 * 111.32 * 46.0569f64.to_radians().cos(),
        km_y: 2.75 / 600.0 * 110.57,
        edge: 3,
    };
    let d = nearest(&p, sp, false).unwrap().unwrap();
    assert!(d < 2.0, "{d}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_unreachable_service_is_said_and_asked_again_in_a_minute() {
    let dir = std::env::temp_dir().join(format!("homesm-radar-down-{}", std::process::id()));
    let r = radar_at(&dir, "http://127.0.0.1:9");
    let plan = plan_for(AUTO, Some((52.52, 13.405))).ok().unwrap();
    let now = now_ms();
    let l = r.listing(&plan, now).await;
    assert!(l.problem.is_some());
    assert!(l.frames.is_empty());
    assert_eq!(l.next, now + RELIST);
    // Within the minute the kept answer is given.
    let again = r.listing(&plan, now + 10 * SECOND).await;
    assert_eq!(again.next, l.next);
}
