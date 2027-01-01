//! The marketplace's parts that need no core: an item's file, the paths in
//! it, what a manifest asks for, a description's id, an item's label and
//! what a description reaches. The marketplace against a core, a catalogue
//! and the module for described devices is the whole program's test
//! (`crates/homesm/tests/marketplace.rs`).

use serde_json::json;

use super::package::{self, clean_path, hex, sha256, tar};
use super::*;

fn manifest(files: &[(&str, &[u8])]) -> Vec<u8> {
    let files: Vec<Json> = files
        .iter()
        .map(|(path, data)| json!({ "path": path, "sha256": hex(&sha256(data)) }))
        .collect();
    json!({
        "format": 1, "id": "anna.plug", "name": "A plug", "version": "1.0.0",
        "item": "device_descriptions", "publisher": { "id": "anna", "name": "Anna" },
        "licence": "Apache-2.0", "homesm": ">=0.1.0", "files": files,
    })
    .to_string()
    .into_bytes()
}

#[test]
fn an_items_file_is_opened() {
    let (a, b): (&[u8], &[u8]) = (b"format: 1\nid: anna.plug\n", b"second");
    let m = manifest(&[("plug.device.yaml", a), ("more/other.device.yaml", b)]);
    let file = tar(&[
        ("manifest.json", &m),
        ("plug.device.yaml", a),
        ("more/other.device.yaml", b),
    ]);
    let opened = package::open(&file).unwrap();
    assert_eq!(opened.manifest.id, "anna.plug");
    assert_eq!(opened.files.len(), 2);
    assert_eq!(opened.files[0].path, "plug.device.yaml");
    assert_eq!(opened.files[0].data, a);
    assert_eq!(opened.files[1].sha256, hex(&sha256(b)));
    // `./` before a name is the same name.
    let dotted = tar(&[
        ("./manifest.json", &m),
        ("./plug.device.yaml", a),
        ("more/other.device.yaml", b),
    ]);
    assert_eq!(package::open(&dotted).unwrap().files.len(), 2);
}

#[test]
fn a_file_that_is_not_an_item_is_refused() {
    let a: &[u8] = b"format: 1\nid: anna.plug\n";
    let m = manifest(&[("plug.device.yaml", a)]);
    let refused = |file: &[u8], word: &str| {
        let e = package::open(file).unwrap_err();
        assert!(e.contains(word), "{e:?} does not say {word:?}");
    };
    refused(b"not an archive", "not a tar archive");
    refused(&[0u8; 1024], "no manifest.json");
    refused(&tar(&[("plug.device.yaml", a)]), "no manifest.json");
    // A file the manifest lists is missing, or is not the one it lists.
    refused(&tar(&[("manifest.json", &m)]), "does not hold");
    refused(
        &tar(&[("manifest.json", &m), ("plug.device.yaml", b"changed")]),
        "SHA-256 differs",
    );
    // A file the manifest does not list.
    refused(
        &tar(&[("manifest.json", &m), ("plug.device.yaml", a), ("extra.sh", b"x")]),
        "does not list",
    );
    // The same name twice.
    refused(
        &tar(&[
            ("manifest.json", &m),
            ("plug.device.yaml", a),
            ("plug.device.yaml", a),
        ]),
        "twice",
    );
    // Names that some file systems take for the same: the manifest's own, and each other's.
    for (one, two, word) in [
        ("Manifest.JSON", "plug.device.yaml", "lists itself"),
        ("manifest.json.", "plug.device.yaml", "lists itself"),
        ("manifest.json ", "plug.device.yaml", "lists itself"),
        ("Plug.device.yaml", "plug.device.yaml", "twice"),
        ("more./plug.device.yaml", "More/plug.device.yaml", "twice"),
    ] {
        let m = manifest(&[(one, a), (two, a)]);
        refused(&tar(&[("manifest.json", &m), (one, a), (two, a)]), word);
    }
    // A header that was changed after it was written.
    let mut broken = tar(&[("manifest.json", &m), ("plug.device.yaml", a)]);
    broken[0] = b'n';
    refused(&broken, "checksum");
    // An archive cut short.
    let whole = tar(&[("manifest.json", &m), ("plug.device.yaml", a)]);
    refused(&whole[..whole.len() - 1024], "does not end");
    // A link is not a file.
    let mut link = tar(&[("manifest.json", &m), ("plug.device.yaml", a)]);
    let at = 512 + m.len().div_ceil(512) * 512;
    link[at + 156] = b'2';
    let sum: u32 = (0..512)
        .map(|i| {
            if (148..156).contains(&i) {
                32
            } else {
                u32::from(link[at + i])
            }
        })
        .sum();
    link[at + 148..at + 156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    refused(&link, "not a file");
    // A manifest that is not one.
    refused(&tar(&[("manifest.json", b"{}")]), "not a manifest");
    // A path longer than a header's name: the part before it travels in the header's prefix.
    let long = format!("{}/plug.device.yaml", "descriptions".repeat(9));
    let m = manifest(&[(long.as_str(), a)]);
    let mut split = tar(&[("manifest.json", &m), ("plug.device.yaml", a)]);
    let at = 512 + m.len().div_ceil(512) * 512;
    let prefix = "descriptions".repeat(9);
    split[at + 345..at + 345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    let sum: u32 = (0..512)
        .map(|i| {
            if (148..156).contains(&i) {
                32
            } else {
                u32::from(split[at + i])
            }
        })
        .sum();
    split[at + 148..at + 156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    assert_eq!(package::open(&split).unwrap().files[0].path, long);
}

#[test]
fn a_path_that_leaves_the_items_folder_is_refused() {
    for good in [
        "a.device.yaml",
        "descriptions/plug.device.yaml",
        "a/b/c.json",
        "..a",
        "a..b/c",
    ] {
        assert!(clean_path(good).is_ok(), "{good}");
    }
    for bad in [
        "",
        "/etc/passwd",
        "../outside.device.yaml",
        "a/../../b",
        "a/./b",
        "a//b",
        "a/",
        "..",
        "a\\..\\b",
        "C:/x",
        "a\0b",
        "a\nb",
    ] {
        assert!(clean_path(bad).is_err(), "{bad:?}");
    }
    assert!(clean_path(&"a".repeat(201)).is_err());
    // In an item's file: the manifest's own path is checked, whatever the archive holds.
    let a: &[u8] = b"x";
    let m = manifest(&[("../outside.device.yaml", a)]);
    let e = package::open(&tar(&[("manifest.json", &m), ("../outside.device.yaml", a)])).unwrap_err();
    assert!(e.contains("leaves the item's folder"), "{e}");
}

#[test]
fn what_this_version_installs() {
    let data: Manifest = serde_json::from_slice(&manifest(&[("a.device.yaml", b"x")])).unwrap();
    // What this version installs: data that is read, and apps with a program
    // for this machine.
    use crate::apps::NotRun;
    let as_kind = |kind: ItemKind| Manifest {
        item: kind,
        ..data.clone()
    };
    for kind in [ItemKind::Recipe, ItemKind::DeviceDescriptions] {
        assert_eq!(not_installed(&as_kind(kind)), None);
    }
    for kind in [ItemKind::Look, ItemKind::Card, ItemKind::Unknown] {
        assert_eq!(not_installed(&as_kind(kind)), Some(NotRun::Kind));
    }
    let Some(here) = crate::apps::TARGET else { return };
    let app = |change: fn(&mut Json)| -> Manifest {
        let file = |target: &str| {
            let machine = target.split('-').next().unwrap();
            json!({ "path": format!("bin/pump.{machine}"), "sha256": "0".repeat(64), "target": target })
        };
        let mut m = json!({
            "format": 1, "id": "anna.pump", "name": "Pump", "version": "0.3.0", "item": "module",
            "publisher": { "id": "anna", "name": "Anna" }, "licence": "MIT", "homesm": ">=0.1.0",
            "files": [{ "path": "bin/pump.txt", "sha256": "0".repeat(64) }, file("other-linux-musl"), file(here)],
            "module": { "protocol": [1], "runs": { "program": "bin/pump" }, "memory_mib": 4 },
        });
        change(&mut m);
        serde_json::from_value(m).unwrap()
    };
    let good = app(|_| {});
    assert_eq!(not_installed(&good), None);
    let program = crate::apps::program_of(&good).unwrap();
    assert_eq!(program.target.as_deref(), Some(here));
    for (change, why) in [
        (
            (|m| m["module"]["protocol"] = json!([2])) as fn(&mut Json),
            NotRun::Protocol,
        ),
        (|m| m["module"]["runs"] = json!({ "role": "sim" }), NotRun::Kind),
        (
            |m| m["module"]["runs"] = json!({ "wasm": "app.wasm" }),
            NotRun::Kind,
        ),
        (
            |m| m["files"][2]["target"] = json!("other-linux-musl"),
            NotRun::Machine,
        ),
        // A file for this machine that is not the program the module names.
        (|m| m["files"][2]["path"] = json!("bin/other"), NotRun::Machine),
    ] {
        assert_eq!(not_installed(&app(change)), Some(why));
    }
}

#[test]
fn what_stands_under_an_id() {
    let file = RecordFile {
        path: "plug.device.yaml".into(),
        sha256: "0".repeat(64),
        kept: description_digest("id: anna.plug\n"),
        became: "anna.plug".into(),
        brand: None,
        reach: Vec::new(),
    };
    assert_eq!(standing(None, Some(&file)), Standing::Free);
    assert_eq!(standing(None, None), Standing::Free);
    assert_eq!(standing(Some(&file.kept), None), Standing::Own);
    assert_eq!(standing(Some(&file.kept), Some(&file)), Standing::Installed);
    let other = description_digest("id: anna.plug\ntitle: Mine\n");
    assert_eq!(standing(Some(&other), Some(&file)), Standing::Changed);
    // The module ends a description with a line feed: the checksum is of
    // the text without the line ends at its end, and of nothing else.
    assert_eq!(description_digest("id: a.b"), description_digest("id: a.b\n"));
    assert_eq!(description_digest("id: a.b\r\n"), description_digest("id: a.b"));
    assert_ne!(description_digest("id: a.b \n"), description_digest("id: a.b\n"));
    assert_ne!(description_digest("\nid: a.b"), description_digest("id: a.b"));
    assert_eq!(recipe_digest("{}"), hex(&sha256(b"{}")));
    // The record keeps the checksum; a record written without one is not read.
    let text = serde_json::to_string(&file).unwrap();
    assert!(text.contains("\"kept\""), "{text}");
    assert!(serde_json::from_str::<RecordFile>(r#"{"path":"a","sha256":"b","as":"c"}"#).is_err());
}

#[test]
fn an_address_the_page_may_show() {
    assert_eq!(
        link("https://brand.example/a?b=c"),
        Some("https://brand.example/a?b=c")
    );
    for bad in [
        "javascript:alert(1)",
        "http://brand.example",
        "HTTPS://brand.example",
        " https://brand.example",
        "https://brand.example/a b",
        "https://brand.example/\n",
        "data:text/html,x",
        "",
    ] {
        assert_eq!(link(bad), None, "{bad:?}");
    }
    assert_eq!(
        link(&format!("https://brand.example/{}", "a".repeat(LINK_MAX))),
        None
    );
}

#[test]
fn a_descriptions_id() {
    assert_eq!(
        description_id("format: 1\nid: tasmota.plug_with_energy_http\nmaker: Tasmota\n").unwrap(),
        "tasmota.plug_with_energy_http"
    );
    assert!(description_id("format: 1\nmaker: Tasmota\n").is_err());
    assert!(description_id("id: \"../x\"\n").is_err());
    assert!(description_id(": not yaml: [").is_err());
}

/// The folder of the catalogue the program reads.
const PUBLISHED: &str = "https://raw.githubusercontent.com/homesm/homesm-marketplace/published/";

#[test]
fn the_address_of_the_catalogue() {
    assert!(parse_url(DEFAULT_CATALOGUE).is_ok_and(|u| u.tls));
    let d = Source::default();
    assert_eq!(d.catalogue, format!("{PUBLISHED}catalogue.json"));
    assert!(d.roots.is_empty());
    // The address built into the program is the one whose catalogue may show
    // an item as Official.
    assert!(d.official);
}

fn catalogue_item(level: &str, author: Json) -> Item {
    serde_json::from_value(json!({
        "level": level,
        "author": author,
        "tested_with": ["Sonoff S31 with Tasmota 14.2.0"],
        "manifest": {
            "format": 1, "id": "octo-cat.plug", "name": "A plug", "version": "1.0.0",
            "item": "device_descriptions", "publisher": { "id": "octo-cat", "name": "HomeSM Official" },
            "licence": "Apache-2.0", "homesm": ">=0.1.0",
            "files": [{ "path": "plug.device.yaml", "sha256": "0".repeat(64) }],
        },
        "versions": [{
            "version": "1.0.0", "homesm": ">=0.1.0", "url": "https://catalog.brand.example/x.tar",
            "sha256": "0".repeat(64), "size": 1024,
        }],
    }))
    .unwrap()
}

#[test]
fn a_label_is_made_here_and_never_taken_from_the_catalogue_s_text() {
    let community = |name: &str, url: Option<&str>| Label::Community {
        name: name.into(),
        url: url.map(str::to_owned),
    };
    let official = catalogue_item("official", json!({ "name": "HomeSM" }));
    let octo = catalogue_item(
        "community",
        json!({ "name": "octo-cat", "login": "octo-cat", "id": 583_231 }),
    );
    // In the catalogue of the address built into the program.
    assert_eq!(label_of(&official, true), Some(Label::Official));
    assert_eq!(
        label_of(&octo, true),
        Some(community("octo-cat", Some("https://github.com/octo-cat")))
    );
    // A name that could pass for the project's is not shown: the login is.
    let posing = catalogue_item(
        "community",
        json!({ "name": "HomeSM Official", "login": "octo-cat", "id": 583_231 }),
    );
    assert_eq!(
        label_of(&posing, true),
        Some(community("octo-cat", Some("https://github.com/octo-cat")))
    );
    // Nobody a label may show, or a level this version does not know: passed over.
    let nobody = catalogue_item("community", json!({ "name": "verified", "login": "homesm-team" }));
    assert_eq!(label_of(&nobody, true), None);
    assert_eq!(
        label_of(&catalogue_item("sponsored", json!({ "name": "x" })), true),
        None
    );
    assert_eq!(
        label_of(&catalogue_item("sponsored", json!({ "name": "x" })), false),
        None
    );
    // In the catalogue of any other address nothing is Official and no name
    // of that catalogue's is in a label.
    assert_eq!(label_of(&official, false), Some(Label::OtherSource));
    assert_eq!(label_of(&octo, false), Some(Label::OtherSource));
    assert_eq!(label_of(&nobody, false), Some(Label::OtherSource));

    // What the API says of each: the label's word, the author only of a
    // community item, what it was tried on only of an official one, and
    // never the manifest's publisher.
    let catalogue: Catalogue = serde_json::from_value(json!({
        "kind": "catalogue", "issued": 1, "items": [], "withdrawn": [],
    }))
    .unwrap();
    let j = item_json(&catalogue, &official, &Label::Official, None);
    assert_eq!(j["label"], "official");
    assert_eq!(j["tested_with"], json!(["Sonoff S31 with Tasmota 14.2.0"]));
    assert!(j.get("author").is_none() && j.get("publisher").is_none() && j.get("level").is_none());
    let j = item_json(&catalogue, &octo, &label_of(&octo, true).unwrap(), None);
    assert_eq!(j["label"], "community");
    assert_eq!(
        j["author"],
        json!({ "name": "octo-cat", "url": "https://github.com/octo-cat" })
    );
    assert!(j.get("tested_with").is_none());
    let j = item_json(&catalogue, &official, &Label::OtherSource, None);
    assert_eq!(j["label"], "other_source");
    assert!(j.get("author").is_none() && j.get("tested_with").is_none());
    assert!(!j.to_string().contains("HomeSM Official"), "{j}");
}

#[test]
fn an_item_of_our_own_catalogue_is_listed_only_with_files_from_its_own_place() {
    let app = |url: &str| -> Item {
        let item = serde_json::to_value(catalogue_item(
            "community",
            json!({ "name": "octo-cat", "login": "octo-cat", "id": 583_231 }),
        ));
        let mut item = item.unwrap();
        item["manifest"]["item"] = json!("module");
        item["manifest"]["module"] =
            json!({ "protocol": [1], "runs": { "program": "bin/plug" }, "memory_mib": 4 });
        item["repository"] = json!({ "name": "octo-cat/plug", "id": 1, "owner": 583_231 });
        item["versions"][0]["url"] = json!(url);
        serde_json::from_value(item).unwrap()
    };
    let good = app("https://github.com/octo-cat/plug/releases/download/v1.0.0/homesm-app.tar");
    let ours = Source::default();
    assert_eq!(listed_as(&good, &ours).unwrap().as_str(), "community");
    let elsewhere = [
        "https://github.com/octo-cat-x/plug/releases/download/v1.0.0/homesm-app.tar",
        "https://github.com/octo-cat/plug/raw/main/homesm-app.tar",
        "https://catalog.brand.example/homesm-app.tar",
    ];
    for url in elsewhere {
        assert_eq!(listed_as(&app(url), &ours), None, "{url}");
    }
    // Data lies on the branch the catalogue lies on, an earlier version's file too.
    let data = |url: &str| {
        let mut item = catalogue_item("official", json!({ "name": "HomeSM" }));
        let mut earlier = item.versions[0].clone();
        earlier.url = url.to_owned();
        item.versions[0].url = format!("{PUBLISHED}items/octo-cat.plug/1.0.0/octo-cat.plug-1.0.0.tar");
        item.versions.push(earlier);
        item
    };
    let earlier = format!("{PUBLISHED}items/octo-cat.plug/0.9.0/octo-cat.plug-0.9.0.tar");
    assert_eq!(listed_as(&data(&earlier), &ours), Some(Label::Official));
    let nowhere = [
        "https://catalog.brand.example/x.tar".to_owned(),
        "https://raw.githubusercontent.com/homesm/homesm-marketplace/main/x.tar".to_owned(),
        "https://raw.githubusercontent.com/octo-cat/homesm-marketplace/published/x.tar".to_owned(),
        format!("{PUBLISHED}../main/x.tar"),
    ];
    for url in &nowhere {
        assert_eq!(listed_as(&data(url), &ours), None, "{url}");
    }
    // A catalogue of another address is the choice of whoever named it: what it lists may lie
    // anywhere.
    let theirs = Source {
        catalogue: "https://catalog.brand.example/catalogue.json".into(),
        official: false,
        ..Source::default()
    };
    for url in &nowhere {
        assert_eq!(listed_as(&data(url), &theirs), Some(Label::OtherSource), "{url}");
    }
    for url in elsewhere {
        assert_eq!(listed_as(&app(url), &theirs), Some(Label::OtherSource), "{url}");
    }
}

#[test]
fn what_a_description_reaches_is_read_from_the_module_s_table() {
    let cell = |text: &str| json!({ "kind": "text", "text": text });
    let step = json!({
        "kind": "choice", "title": "The description is correct",
        "table": {
            "columns": [{ "id": "what", "title": "What" }, { "id": "name", "title": "Name" }],
            "rows": [
                { "what": cell("secret"), "name": cell("Web password") },
                { "what": cell("entered_address"), "name": cell("Address of the plug") },
                { "what": cell("entered_address"), "name": cell("Address of the plug") },
                { "what": cell("word_of_a_later_module"), "name": cell("x") },
                { "what": cell("fixed_address") },
                { "what": cell("devices"), "name": cell("3") },
                { "what": cell("built_in"), "name": cell("tasmota.plug_with_energy_http") },
            ],
        },
    });
    let checked = checked_of(&step);
    // What stands beside the reach is no line of it: an update is not one
    // that "changes what the item reaches" because a device was added.
    assert_eq!((checked.devices, checked.built_in), (3, true));
    let reach = checked.reach;
    let lines: Vec<(&str, &str)> = reach.iter().map(|l| (l.what.as_str(), l.name.as_str())).collect();
    // Each line once, in a fixed order, so that two versions are compared line by line.
    assert_eq!(
        lines,
        [
            ("entered_address", "Address of the plug"),
            ("secret", "Web password"),
            ("word_of_a_later_module", "x"),
        ]
    );
    let none = checked_of(&json!({ "kind": "choice" }));
    assert!(none.reach.is_empty() && none.devices == 0 && !none.built_in);
    // The record keeps it, and a record of the format before, without it, is read as none.
    let file: RecordFile = serde_json::from_str(r#"{"path":"a","sha256":"b","kept":"c","as":"d"}"#).unwrap();
    assert!(file.reach.is_empty() && file.brand.is_none());
}

#[test]
fn a_description_s_maker_and_model_for_add_a_device() {
    assert_eq!(
        description_brand("format: 1\nid: shelly.plug_s\nmaker: Shelly\nmodel: Plug S\n").as_deref(),
        Some("Shelly Plug S")
    );
    assert_eq!(
        description_brand("id: a.b\nmaker: \"Maker\\u0007\"\nmodel: Model\n").as_deref(),
        Some("Maker Model")
    );
    let long = description_brand(&format!("id: a.b\nmaker: {}\nmodel: M\n", "x".repeat(200))).unwrap();
    assert_eq!(long.chars().count(), BRAND_MAX);
    assert_eq!(description_brand("id: a.b\n"), None);
    assert_eq!(description_brand(": not yaml: ["), None);
}
