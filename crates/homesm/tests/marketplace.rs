//! The marketplace against a core, a catalogue and the modules of the
//! program as it is built (docs/contracts/api.md, "The marketplace";
//! architecture.md, A80 and A81). The core runs in the test, so that its
//! marketplace can be pointed at the test's own catalogue; its modules are
//! processes of the real program. A server on this machine, with a
//! certificate of an authority made for these tests
//! (`tests/marketplace/test-only-*.pem`, passed as `--extra-roots` is),
//! serves the catalogue and the items' files over HTTPS.
//!
//! - the list, and why it is empty: a catalogue that cannot be fetched, a
//!   file that is no catalogue, one dated more than a day ahead; reading
//!   again at most once a minute; the newest catalogue fetched is the one
//!   held, whatever the one before said of its time; a kept catalogue
//!   outlives its host;
//! - the labels: Official only from the address built into the program, a
//!   community item named by what a label may show, every item of another
//!   address marked as from another source, an item nobody can be named for
//!   passed over;
//! - a description from the marketplace: what it reaches is said before it
//!   is installed, one that reaches this machine or sends a password
//!   elsewhere is refused, an update that changes what it reaches is
//!   installed only with the request's word, and its maker and model are
//!   listed for "Add a device";
//! - a description and a recipe installed, found where the app uses them,
//!   updated and removed; the warning about a withdrawn version; an item
//!   the catalogue no longer lists;
//! - a card for the home screen: what it is given is said before it is
//!   installed, its page is served, a newer one takes its place, one of the
//!   person's own is shared, and one that says otherwise than its item is
//!   refused;
//! - what is refused, with nothing written: a changed file, a wrong
//!   checksum, a path that leaves the item's folder,
//!   a file of another item, a kind this version installs nothing of, a
//!   description the module refuses, and what a person keeps under the
//!   same id;
//! - an item of several descriptions, installed and removed as one;
//! - what a person changed after it was installed is neither replaced nor
//!   removed: a description edited in the description editor, a recipe
//!   changed or saved anew under the same id;
//! - an item of nine descriptions leaves a person's own conversation with
//!   the module open;
//! - a description built into the program is replaced only by an Official
//!   item, which says how many devices then use it; a version that calls a
//!   password a plain text, or sends a setting to a host of its own, is
//!   refused whatever the request confirms;
//! - a catalogue kept from another address is not shown under this
//!   address's labels; what was installed keeps the label it came with; a
//!   withdrawal that was seen stays; the file that is installed is the one
//!   that was shown; a list older than what is published is read again;
//!   looking at an item leaves the module for described devices off;
//! - Share: a description of the person's own and the address of the
//!   marketplace's form that carries it, one that is built in, from the
//!   marketplace or changed with an installed item's id, a recipe an item
//!   installed and one changed since, a recipe that names a person, what is
//!   asked wrongly, a client's answer that carries `marketplace` or `share`,
//!   and administrators only.
//!
//! Linux only, where the module host starts modules as processes.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;

use axum::http::StatusCode;
use homesm_core::Core;
use homesm_core::marketplace::Source;
use homesm_core::roots;
use serde_json::{Value, json};
use shop::*;

#[path = "marketplace/shop.rs"]
mod shop;

const DESCRIPTION: &str =
    include_str!("../../../contracts/examples/device-descriptions/tasmota-plug-http.device.yaml");
const RECIPE: &str = include_str!("../../../contracts/examples/rules/motion-light.recipe.json");
const CARD: &str = include_str!("../../../contracts/share-cases/card-ok.card.html");
const PAGE: &str = include_str!("../../../contracts/examples/pages/garden.page.json");

/// A description of a plug that no built-in one has, as an item would carry it.
fn description(id: &str, title: &str) -> String {
    DESCRIPTION
        .replace("id: tasmota.plug_with_energy_http", &format!("id: {id}"))
        .replace(
            "title: Tasmota plug with energy monitoring (HTTP)",
            &format!("title: {title}"),
        )
}

// ------------------------------------------------------------------ a home

struct Home {
    core: Arc<Core>,
    dir: PathBuf,
    cookie: String,
    shop: Shop,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Home {
    /// A core on an empty data folder, set up with an administrator, whose
    /// marketplace reads the shop's catalogue as it would the one of the
    /// address built into the program.
    async fn start() -> Home {
        let dir = std::env::temp_dir().join(format!("homesm-market-{}-{}", std::process::id(), now_ns()));
        std::fs::create_dir_all(dir.join("run")).unwrap();
        let core = open(&dir, env!("CARGO_BIN_EXE_homesm").as_ref()).await;
        let cookie = first_run(&core).await;
        let home = Home {
            core,
            dir,
            cookie,
            shop: Shop::start().await,
        };
        home.again(true);
        home
    }

    /// Points the marketplace at the shop, as the address built into the
    /// program (`official`) or as another one; the core then reads the
    /// catalogue when it is next asked, as after a start.
    fn again(&self, official: bool) {
        self.core.market.point_at(Source {
            catalogue: format!("{}/catalogue.json", self.shop.url),
            roots: roots::read(&fixtures().join("test-only-ca.pem")).unwrap(),
            official,
            ..Source::default()
        });
    }

    /// Publishes a catalogue and has the core read it.
    async fn publish(&self, document: &Value) -> Value {
        self.shop
            .put("/catalogue.json", document.to_string().into_bytes());
        self.again(true);
        self.get("/marketplace").await
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (status, body, _) = ask(&self.core, Some(&self.cookie), method, path, body).await;
        (status, body)
    }

    async fn get(&self, path: &str) -> Value {
        let (status, body) = self.call("GET", path, None).await;
        assert_eq!(status, StatusCode::OK, "GET {path}: {body}");
        body
    }

    async fn install(&self, id: &str, version: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/marketplace/items/{id}/install"),
            Some(json!({ "version": version })),
        )
        .await
    }

    /// What a version reaches, as the install and update screens ask.
    async fn preview(&self, id: &str, version: &str) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/marketplace/items/{id}/preview"),
            Some(json!({ "version": version })),
        )
        .await
    }

    /// The choices of the description editor's list: `own:<id>`,
    /// `market:<id>`, `built-in:<id>`.
    async fn description_choices(&self) -> Vec<String> {
        let (status, step) = self
            .call(
                "POST",
                "/modules/described/setup",
                Some(json!({ "flow": "describe" })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{step}");
        step["step"]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["id"].as_str().map(str::to_owned))
            .collect()
    }

    /// The descriptions the module for described devices keeps in the
    /// home, the person's own and the marketplace's, as the description
    /// editor lists them.
    async fn own_descriptions(&self) -> Vec<String> {
        let (status, step) = self
            .call(
                "POST",
                "/modules/described/setup",
                Some(json!({ "flow": "describe" })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{step}");
        step["step"]["choices"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| {
                let id = c["id"].as_str()?;
                id.strip_prefix("own:")
                    .or_else(|| id.strip_prefix("market:"))
                    .map(str::to_owned)
            })
            .collect()
    }

    /// Saves a description as a person does in the description editor:
    /// the conversation's choice (`new`, or `own:<id>` to change one that
    /// is kept), the text, and Save.
    async fn describe(&self, origin: &str, text: &str) {
        let (status, start) = self
            .call(
                "POST",
                "/modules/described/setup",
                Some(json!({ "flow": "describe" })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{start}");
        let flow = start["flow_id"].as_str().unwrap().to_owned();
        for input in [
            json!({ "choice": origin }),
            json!({ "document": text }),
            json!({ "choice": "save" }),
        ] {
            let (status, step) = self
                .call(
                    "POST",
                    &format!("/setup/{flow}/step"),
                    Some(json!({ "input": input })),
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{step}");
        }
    }

    /// The module for described devices as the API gives it.
    async fn described(&self) -> Value {
        self.get("/modules/described").await
    }

    /// Turns the module for described devices on, as a person does, and
    /// waits until it runs.
    async fn described_on(&self) {
        let (status, m) = self
            .call("PATCH", "/modules/described", Some(json!({ "enabled": true })))
            .await;
        assert_eq!(status, StatusCode::OK, "{m}");
        for _ in 0..400 {
            if self.described().await["state"] == "running" {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the module for described devices did not start");
    }

    /// A device as a person added it long ago, written where the module
    /// for described devices keeps its devices, before the module first
    /// starts: with the built-in description of a Tasmota plug, an address
    /// nothing answers at, and a password.
    fn device_added_before(&self) {
        let dir = self.dir.join("modules/described");
        std::fs::create_dir_all(&dir).unwrap();
        let store = json!({
            "format": 1,
            "devices": [{
                "id": "plug-added-long-ago",
                "description": "tasmota.plug_with_energy_http",
                "settings": { "host": "192.0.2.10", "password": "the plug's own password" },
            }],
        });
        std::fs::write(dir.join("devices.json"), store.to_string()).unwrap();
    }

    fn description_file(&self, id: &str) -> PathBuf {
        self.dir
            .join("modules/described/descriptions")
            .join(format!("{id}.device.yaml"))
    }
}

// ------------------------------------------------------------------ the tests

#[tokio::test]
async fn the_list_and_why_it_is_empty() {
    let home = Home::start().await;
    let plug = description("anna.test_plug", "A test plug");
    let recipe = built(
        "homesm.motion_light",
        "recipe",
        "1.0.0",
        &[("motion-light.recipe.json", RECIPE.as_bytes())],
    );
    let descriptions = built(
        "anna.plug",
        "device_descriptions",
        "1.0.0",
        &[("plug.device.yaml", plug.as_bytes())],
    );

    // No catalogue at the address.
    let m = home.get("/marketplace").await;
    assert_eq!(m["state"], "unreachable", "{m}");
    assert_eq!(m["source"], format!("{}/catalogue.json", home.shop.url));
    assert_eq!(m["official_source"], true);
    // The host answered, and had no list: said apart from a host that
    // cannot be reached, with the status it answered.
    assert_eq!(m["failure"]["why"], "answered");
    assert_eq!(m["failure"]["status"], 404);
    assert!(m["failure"]["detail"].as_str().unwrap().contains("404"), "{m}");
    assert!(m["next_read"].is_string());
    assert_eq!(home.shop.asked("/catalogue.json"), 1);
    // Opening the page again within the hour does not fetch again.
    home.get("/marketplace").await;
    assert_eq!(home.shop.asked("/catalogue.json"), 1);
    // Reading again is at most once a minute.
    let again = home.call("POST", "/marketplace/refresh", None).await;
    assert_eq!(code(&again), (429, "limit_reached"));
    assert_eq!(again.1["error"]["limit"], "catalogue_reads");
    assert!(again.1["error"]["retry_after_s"].as_i64().unwrap() >= 1);
    assert_eq!(home.shop.asked("/catalogue.json"), 1);

    let good = catalogue(
        now() - 60,
        vec![
            item(&home.shop, "official", &[&recipe]),
            item(&home.shop, "community", &[&descriptions]),
        ],
        json!([]),
    );

    // A file that is no catalogue: not JSON, an object of no kind, another
    // kind of document.
    for (file, word) in [
        (b"<html>not found</html>".to_vec(), "malformed"),
        (
            json!({ "issued": now(), "items": [], "withdrawn": [] })
                .to_string()
                .into_bytes(),
            "kind",
        ),
        (
            json!({ "kind": "channel", "channel": "dev", "issued": now() })
                .to_string()
                .into_bytes(),
            "kind",
        ),
    ] {
        home.shop.put("/catalogue.json", file);
        home.again(true);
        let m = home.get("/marketplace").await;
        assert_eq!(
            (&m["state"], &m["failure"]["refused"]),
            (&json!("refused"), &json!(word)),
            "{m}"
        );
        assert_eq!(m["items"], json!([]));
    }

    // A catalogue that says it was made more than a day from now.
    let mut ahead = good.clone();
    ahead["issued"] = json!(now() + 3 * 86_400);
    let m = home.publish(&ahead).await;
    assert_eq!(
        (&m["state"], &m["failure"]["refused"]),
        (&json!("refused"), &json!("ahead")),
        "{m}"
    );
    assert!(
        !home.dir.join("marketplace/catalogue.json").exists(),
        "a refused catalogue is not kept"
    );
    // One made a year ago is read: nothing ends a catalogue, and
    // nothing has to be made again for it to stay good.
    let mut old = good.clone();
    old["issued"] = json!(now() - 365 * 86_400);
    let m = home.publish(&old).await;
    assert_eq!(m["state"], "ready", "{m}");
    assert!(m.get("expires").is_none(), "{m}");

    // The catalogue: every kind, what each asks for, what can be installed.
    // A manifest that is not held to its schema: the page gets no address
    // but an https one, and texts no longer than the API states.
    let mut look = built("anna.night", "look", "1.0.0", &[("night.json", b"{}")]);
    look.manifest["name"] = json!("N".repeat(200));
    look.manifest["summary"] = json!("s".repeat(900));
    look.manifest["source"] = json!("http://plain.example/night");
    look.manifest["publisher"] = json!({
        "id": "anna", "name": "P".repeat(300),
        "url": "javascript:alert(1)", "support": "https://help.example/night",
    });
    let mut module = built(
        "anna.pump",
        "module",
        "0.3.0",
        &[("bin/pump.riscv64", b"\x7fELF")],
    );
    module.manifest["files"][0]["target"] = json!("riscv64-linux-musl");
    module.manifest["module"] = json!({
        "protocol": [1], "runs": { "program": "bin/pump" }, "memory_mib": 4, "runs_on_smhub": true,
    });
    let mut later = built(
        "anna.later",
        "recipe",
        "2.0.0",
        &[("later.recipe.json", RECIPE.as_bytes())],
    );
    later.manifest["homesm"] = json!(">=9.0.0");
    // An item of a level this version does not know, and one whose
    // catalogue names nobody a label may show: both are passed over.
    let sponsored = built(
        "anna.sponsored",
        "recipe",
        "1.0.0",
        &[("sponsored.recipe.json", RECIPE.as_bytes())],
    );
    let nameless = built(
        "homesm-team.posing",
        "recipe",
        "1.0.0",
        &[("posing.recipe.json", RECIPE.as_bytes())],
    );
    let mut posing = item(&home.shop, "community", &[&nameless]);
    posing["author"]["name"] = json!("HomeSM Official");
    let full = catalogue(
        now() - 30,
        vec![
            item(&home.shop, "official", &[&recipe]),
            item(&home.shop, "community", &[&descriptions]),
            item(&home.shop, "community", &[&look]),
            item(&home.shop, "community", &[&module]),
            item(&home.shop, "community", &[&later]),
            item(&home.shop, "sponsored", &[&sponsored]),
            posing,
        ],
        json!([{ "id": "anna.plug", "version": "0.9.0", "reason": "Reported the wrong power." }]),
    );
    let m = home.publish(&full).await;
    assert_eq!(m["state"], "ready", "{m}");
    assert!(m.get("failure").is_none(), "{m}");
    assert!(m["read"].is_string() && m["issued"].is_string());
    let names: Vec<&str> = m["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["anna.later", "anna.plug", "homesm.motion_light", "anna.night"],
        "by name, without the module, which names no repository of its own"
    );
    let r = item_of(&m, "homesm.motion_light");
    assert_eq!(
        (&r["kind"], &r["label"], &r["installable"]),
        (&json!("recipe"), &json!("official"), &json!(true))
    );
    assert_eq!(r["offered"], "1.0.0");
    // The label is the home's word: no name of the manifest is in the item.
    assert!(r.get("author").is_none() && r.get("publisher").is_none(), "{r}");
    assert!(!m.to_string().contains("Test Publisher"), "{m}");
    let c = item_of(&m, "anna.plug");
    assert_eq!(c["label"], "community");
    assert_eq!(
        c["author"],
        json!({ "name": "anna", "url": "https://github.com/anna" })
    );
    assert_eq!(r["versions"][0]["fits"], true);
    assert!(r.get("installed").is_none());
    let l = item_of(&m, "anna.night");
    assert_eq!(
        (&l["installable"], &l["not_installable"]),
        (&json!(false), &json!("kind")),
        "a look"
    );
    assert_eq!(
        (&l["name"], &l["summary"]),
        (&json!("N".repeat(60)), &json!("s".repeat(200)))
    );
    assert_eq!(l["support"], "https://help.example/night");
    assert!(l.get("source").is_none(), "no address that is not https: {l}");
    let v = item_of(&m, "anna.later");
    assert_eq!(
        (&v["installable"], &v["not_installable"]),
        (&json!(false), &json!("version"))
    );
    assert_eq!(v["versions"][0]["fits"], false);
    assert!(v.get("offered").is_none());

    // The newest catalogue fetched is the one held, whatever the one before
    // said of its own time: one that says it was made earlier replaces it.
    let m = home.publish(&good).await;
    assert_eq!(m["state"], "ready");
    assert!(m.get("failure").is_none(), "{m}");
    assert_eq!(m["items"].as_array().unwrap().len(), 2);
    let m = home.publish(&full).await;
    assert_eq!(m["items"].as_array().unwrap().len(), 4);

    // The same catalogue from any other address: nothing is Official, and
    // no name of that catalogue's is in a label.
    home.again(false);
    let m = home.get("/marketplace").await;
    assert_eq!(
        (&m["state"], &m["official_source"]),
        (&json!("ready"), &json!(false))
    );
    for i in m["items"].as_array().unwrap() {
        assert_eq!(i["label"], "other_source", "{i}");
        assert!(i.get("author").is_none() && i.get("tested_with").is_none(), "{i}");
    }
    // The item nobody could be named for is listed there, under that mark,
    // and the module, by the choice of whoever gave the address.
    assert_eq!(m["items"].as_array().unwrap().len(), 6);
    let p = item_of(&m, "anna.pump");
    assert_eq!(
        (&p["installable"], &p["not_installable"]),
        (&json!(false), &json!("machine")),
        "an app with a program for another machine alone"
    );
    assert_eq!(
        (&p["memory_mib"], &p["runs_on_smhub"]),
        (&json!(4.0), &json!(true))
    );
    home.again(true);
    home.get("/marketplace").await;

    // And the kept one outlives its host.
    home.shop.take("/catalogue.json");
    home.again(true);
    let m = home.get("/marketplace").await;
    assert_eq!(
        (&m["state"], &m["failure"]["why"]),
        (&json!("ready"), &json!("answered")),
        "{m}"
    );
    assert_eq!(m["items"].as_array().unwrap().len(), 4);

    // Only administrators.
    let (status, made, _) = ask(
        &home.core,
        Some(&home.cookie),
        "POST",
        "/people",
        Some(json!({ "name": "Ben", "user": "ben", "password": "another long password", "rights": { "home": "configure" } })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let (status, _, ben) = ask(
        &home.core,
        None,
        "POST",
        "/session/sign-in",
        Some(json!({ "user": "ben", "password": "another long password" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for (method, path, sent) in [
        ("GET", "/marketplace", None),
        ("POST", "/marketplace/refresh", None),
        (
            "POST",
            "/marketplace/items/anna.plug/preview",
            Some(json!({ "version": "1.0.0" })),
        ),
        (
            "POST",
            "/marketplace/items/anna.plug/install",
            Some(json!({ "version": "1.0.0" })),
        ),
        ("POST", "/marketplace/items/anna.plug/update", None),
        ("DELETE", "/marketplace/items/anna.plug", None),
    ] {
        let (status, body, _) = ask(&home.core, ben.as_deref(), method, path, sent).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (StatusCode::FORBIDDEN, &json!("forbidden")),
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn a_description_and_a_recipe_are_installed_updated_and_removed() {
    let home = Home::start().await;
    let first = description("anna.test_plug", "A test plug");
    let second = description("anna.test_plug", "A test plug, described better");
    let plug_1 = built(
        "anna.plug",
        "device_descriptions",
        "1.0.0",
        &[("plug.device.yaml", first.as_bytes())],
    );
    let plug_2 = built(
        "anna.plug",
        "device_descriptions",
        "1.1.0",
        &[("plug.device.yaml", second.as_bytes())],
    );
    let recipe = built(
        "homesm.motion_light",
        "recipe",
        "1.0.0",
        &[("motion-light.recipe.json", RECIPE.as_bytes())],
    );
    let better = RECIPE.replace("Light on with motion", "Light on with motion, sooner");
    let recipe_2 = built(
        "homesm.motion_light",
        "recipe",
        "1.1.0",
        &[("motion-light.recipe.json", better.as_bytes())],
    );
    let issued = now() - 600;
    let items = |shop: &Shop| {
        vec![
            item(shop, "community", &[&plug_2, &plug_1]),
            item(shop, "official", &[&recipe_2, &recipe]),
        ]
    };
    let m = home
        .publish(&catalogue(issued, items(&home.shop), json!([])))
        .await;
    assert_eq!(m["state"], "ready", "{m}");
    assert!(
        !home.core.host.is_running("described"),
        "the module is off in a new home"
    );

    // An older version: the catalogue carries no manifest of it, and the
    // one in its file is the item's own.
    let done = home.install("anna.plug", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{}", done.1);
    assert_eq!(done.1["installed"]["version"], "1.0.0");
    assert_eq!(done.1["installed"]["update"], "1.1.0");
    assert_eq!(
        done.1["installed"]["files"],
        json!([{ "path": "plug.device.yaml", "sha256": sha256(first.as_bytes()), "as": "anna.test_plug" }])
    );
    assert!(done.1["installed"]["by"].as_str().unwrap().starts_with("u_"));
    // Where the app uses it: the module was turned on, keeps the file, and
    // offers the description as one of the home's own.
    assert!(home.core.host.is_running("described"));
    assert_eq!(
        std::fs::read_to_string(home.description_file("anna.test_plug")).unwrap(),
        first
    );
    assert_eq!(home.own_descriptions().await, ["anna.test_plug"]);
    let listed = home.get("/marketplace").await;
    assert_eq!(item_of(&listed, "anna.plug")["installed"]["version"], "1.0.0");
    assert_eq!(
        code(&home.install("anna.plug", "1.0.0").await),
        (409, "conflict"),
        "installed already"
    );
    assert_eq!(
        code(&home.install("anna.plug", "1.00.0").await),
        (409, "conflict"),
        "the same version, written another way"
    );

    // Updating installs the version on offer.
    let (status, updated) = home
        .call("POST", "/marketplace/items/anna.plug/update", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["installed"]["version"], "1.1.0");
    assert!(updated["installed"].get("update").is_none(), "{updated}");
    assert_eq!(
        std::fs::read_to_string(home.description_file("anna.test_plug")).unwrap(),
        second
    );
    assert_eq!(home.own_descriptions().await, ["anna.test_plug"]);
    let again = home
        .call("POST", "/marketplace/items/anna.plug/update", None)
        .await;
    assert_eq!(code(&again), (409, "conflict"), "nothing newer");

    // A recipe goes to the home's recipes.
    assert_eq!(
        home.call("GET", "/automation/recipes/motion_light", None).await.0,
        StatusCode::NOT_FOUND
    );
    // The version is recorded as the catalogue writes it, however the
    // request wrote it.
    let done = home.install("homesm.motion_light", "1.00.0").await;
    assert_eq!(done.0, StatusCode::OK, "{}", done.1);
    assert_eq!(done.1["installed"]["version"], "1.0.0");
    assert_eq!(done.1["installed"]["update"], "1.1.0");
    assert_eq!(
        done.1["installed"]["files"],
        json!([{ "path": "motion-light.recipe.json", "sha256": sha256(RECIPE.as_bytes()), "as": "motion_light" }]),
        "the checksum of what the home kept is the record's own"
    );
    assert_eq!(done.1["installed"]["home"], "p_home");
    let kept = home.get("/automation/recipes/motion_light").await;
    assert_eq!(kept["document"]["name"], "Light on with motion", "{kept}");
    // Updating a recipe replaces the one this item installed.
    let (status, updated) = home
        .call("POST", "/marketplace/items/homesm.motion_light/update", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["installed"]["version"], "1.1.0");
    assert!(updated["installed"].get("update").is_none(), "{updated}");
    let kept = home.get("/automation/recipes/motion_light").await;
    assert_eq!(kept["document"]["name"], "Light on with motion, sooner", "{kept}");
    let not_installed = home
        .call("POST", "/marketplace/items/anna.nothing/update", None)
        .await;
    assert_eq!(code(&not_installed), (409, "conflict"));

    // The catalogue withdraws the installed version: a warning, and the
    // version before is the one on offer.
    let withdrawn =
        json!([{ "id": "anna.plug", "version": "1.1.0", "reason": "Switched the plug off at midnight." }]);
    let m = home
        .publish(&catalogue(issued + 60, items(&home.shop), withdrawn))
        .await;
    let p = item_of(&m, "anna.plug");
    assert_eq!(
        p["installed"]["withdrawn"],
        json!({ "reason": "Switched the plug off at midnight." }),
        "{p}"
    );
    assert_eq!(
        p["versions"][0]["withdrawn"]["reason"],
        "Switched the plug off at midnight."
    );
    assert!(p["versions"][1].get("withdrawn").is_none());
    assert_eq!(p["offered"], "1.0.0");
    assert!(
        p["installed"].get("update").is_none(),
        "an older version is no update"
    );
    assert!(
        item_of(&m, "homesm.motion_light")["installed"]
            .get("withdrawn")
            .is_none()
    );
    // Going back to the version that was not withdrawn is an install like any other.
    assert_eq!(
        code(&home.install("anna.plug", "1.1.0").await),
        (409, "conflict"),
        "installed already"
    );
    let back = home.install("anna.plug", "1.0.0").await;
    assert_eq!(back.0, StatusCode::OK, "{}", back.1);
    assert!(back.1["installed"].get("withdrawn").is_none());
    assert_eq!(
        std::fs::read_to_string(home.description_file("anna.test_plug")).unwrap(),
        first
    );
    assert_eq!(
        code(&home.install("anna.plug", "1.1.0").await),
        (409, "withdrawn")
    );

    // Removing takes the description from the module and the recipe from the home.
    let (status, _) = home.call("DELETE", "/marketplace/items/anna.plug", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!home.description_file("anna.test_plug").exists());
    assert!(home.own_descriptions().await.is_empty());
    assert_eq!(
        code(&home.call("DELETE", "/marketplace/items/anna.plug", None).await),
        (404, "not_found")
    );
    let m = home.get("/marketplace").await;
    assert!(item_of(&m, "anna.plug").get("installed").is_none());

    // An installed item the catalogue no longer lists can still be removed.
    let m = home
        .publish(&catalogue(
            issued + 120,
            vec![item(&home.shop, "community", &[&plug_2, &plug_1])],
            json!([]),
        ))
        .await;
    let gone = item_of(&m, "homesm.motion_light");
    assert_eq!(
        (&gone["installable"], &gone["not_installable"]),
        (&json!(false), &json!("unlisted")),
        "{gone}"
    );
    assert_eq!(
        (&gone["installed"]["version"], &gone["versions"]),
        (&json!("1.1.0"), &json!([]))
    );
    assert_eq!(
        code(&home.install("homesm.motion_light", "1.0.0").await),
        (404, "not_found")
    );
    let (status, _) = home
        .call("DELETE", "/marketplace/items/homesm.motion_light", None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        home.call("GET", "/automation/recipes/motion_light", None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        home.get("/marketplace").await["items"].as_array().unwrap().len(),
        1
    );

    // What was installed, updated and removed is in the record of changes.
    let changes = home.get("/changes").await;
    let entries = changes["entries"]
        .as_array()
        .unwrap_or_else(|| panic!("{changes}"));
    let whats: Vec<&str> = entries
        .iter()
        .filter_map(|c| c["what"].as_str())
        .filter(|w| w.starts_with("marketplace_item."))
        .collect();
    assert_eq!(
        whats
            .iter()
            .filter(|w| **w == "marketplace_item.installed")
            .count(),
        2,
        "{whats:?}"
    );
    assert_eq!(
        whats.iter().filter(|w| **w == "marketplace_item.updated").count(),
        3,
        "{whats:?}"
    );
    assert_eq!(
        whats.iter().filter(|w| **w == "marketplace_item.removed").count(),
        2,
        "{whats:?}"
    );
    // Each names the item and the version it is about, and none is undone from the record.
    let last = entries
        .iter()
        .find(|c| c["what"] == "marketplace_item.removed")
        .unwrap();
    assert_eq!(
        last["subject"],
        json!({ "kind": "marketplace_item", "id": "homesm.motion_light", "name": "Item homesm.motion_light 1.1.0" })
    );
    assert_eq!(last["undo"], "not_possible");

    // An item of two descriptions, one of them in a folder of the item:
    // both are installed, and both go when the item is removed.
    let (one, two) = (
        description("anna.pair_one", "The first of a pair"),
        description("anna.pair_two", "The second of a pair"),
    );
    let pair = built(
        "anna.pair",
        "device_descriptions",
        "1.0.0",
        &[
            ("one.device.yaml", one.as_bytes()),
            ("more/two.device.yaml", two.as_bytes()),
        ],
    );
    let m = home
        .publish(&catalogue(
            issued + 180,
            vec![item(&home.shop, "community", &[&pair])],
            json!([]),
        ))
        .await;
    assert_eq!(item_of(&m, "anna.pair")["installable"], true, "{m}");
    let done = home.install("anna.pair", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{}", done.1);
    assert_eq!(
        done.1["installed"]["files"],
        json!([
            { "path": "one.device.yaml", "sha256": sha256(one.as_bytes()), "as": "anna.pair_one" },
            { "path": "more/two.device.yaml", "sha256": sha256(two.as_bytes()), "as": "anna.pair_two" },
        ])
    );
    let mut own = home.own_descriptions().await;
    own.sort();
    assert_eq!(own, ["anna.pair_one", "anna.pair_two"]);
    assert_eq!(
        std::fs::read_to_string(home.description_file("anna.pair_two")).unwrap(),
        two
    );
    let (status, _) = home.call("DELETE", "/marketplace/items/anna.pair", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(home.own_descriptions().await.is_empty());
}

#[tokio::test]
async fn what_is_not_the_catalogues_item_is_refused() {
    let home = Home::start().await;
    let text = description("anna.test_plug", "A test plug");
    let good = built(
        "anna.plug",
        "device_descriptions",
        "1.0.0",
        &[("plug.device.yaml", text.as_bytes())],
    );
    // A file whose path leaves the item's folder, named so by the catalogue's own manifest.
    let escaping = built(
        "anna.escape",
        "device_descriptions",
        "1.0.0",
        &[("../escape.device.yaml", text.as_bytes())],
    );
    // A description of a Zigbee device, which the module for described devices does not read.
    let zigbee = text.replace("protocol: http", "protocol: zigbee");
    let unread = built(
        "anna.zigbee",
        "device_descriptions",
        "1.0.0",
        &[("bulb.device.yaml", zigbee.as_bytes())],
    );
    // Not a description at all.
    let broken = built(
        "anna.broken",
        "device_descriptions",
        "1.0.0",
        &[("x.device.yaml", b"id: anna.broken\nformat: 1\n")],
    );
    // A value the rule of how a value is written refuses: a title that
    // begins with a digit, without quotes.
    let gang_text = description("anna.gang_plug", "2-gang plug");
    let gang = built(
        "anna.gang",
        "device_descriptions",
        "1.0.0",
        &[("gang.device.yaml", gang_text.as_bytes())],
    );
    let script = built(
        "anna.script",
        "device_descriptions",
        "1.0.0",
        &[("run.sh", b"#!/bin/sh\n")],
    );
    let look = built("anna.night", "look", "1.0.0", &[("night.json", b"{}")]);
    let recipe = built(
        "homesm.motion_light",
        "recipe",
        "1.0.0",
        &[("motion-light.recipe.json", RECIPE.as_bytes())],
    );
    // The catalogue names another checksum than the file has.
    let mut wrong_sum = item(
        &home.shop,
        "community",
        &[&built(
            "anna.sum",
            "device_descriptions",
            "1.0.0",
            &[("plug.device.yaml", text.as_bytes())],
        )],
    );
    wrong_sum["versions"][0]["sha256"] = json!(sha256(b"another file"));
    // The catalogue names another size.
    let mut wrong_size = item(
        &home.shop,
        "community",
        &[&built(
            "anna.size",
            "device_descriptions",
            "1.0.0",
            &[("plug.device.yaml", text.as_bytes())],
        )],
    );
    wrong_size["versions"][0]["size"] = json!(wrong_size["versions"][0]["size"].as_u64().unwrap() + 512);
    // The file names itself another item than the catalogue does.
    let other = built(
        "anna.other",
        "device_descriptions",
        "1.0.0",
        &[("plug.device.yaml", text.as_bytes())],
    );
    let mut renamed = item(&home.shop, "community", &[&other]);
    renamed["manifest"]["id"] = json!("anna.renamed");
    // The catalogue's manifest of the newest version lists another file than the file's own.
    let relisted_file = built(
        "anna.relisted",
        "device_descriptions",
        "1.0.0",
        &[("plug.device.yaml", text.as_bytes())],
    );
    let mut relisted = item(&home.shop, "community", &[&relisted_file]);
    relisted["manifest"]["files"][0]["sha256"] = json!(sha256(b"another file"));
    // An item that describes the same device twice.
    let twice = built(
        "anna.twice",
        "device_descriptions",
        "1.0.0",
        &[
            ("one.device.yaml", text.as_bytes()),
            ("two.device.yaml", text.as_bytes()),
        ],
    );
    let items = vec![
        item(&home.shop, "community", &[&good]),
        item(&home.shop, "community", &[&escaping]),
        item(&home.shop, "community", &[&unread]),
        item(&home.shop, "community", &[&broken]),
        item(&home.shop, "community", &[&gang]),
        item(&home.shop, "community", &[&script]),
        item(&home.shop, "community", &[&look]),
        item(&home.shop, "official", &[&recipe]),
        item(&home.shop, "community", &[&twice]),
        wrong_sum,
        wrong_size,
        renamed,
        relisted,
    ];
    let m = home.publish(&catalogue(now() - 60, items, json!([]))).await;
    assert_eq!(m["state"], "ready", "{m}");
    let nothing_installed = || async {
        let m = home.get("/marketplace").await;
        assert!(
            m["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|i| i.get("installed").is_none()),
            "{m}"
        );
        assert!(
            !home.dir.join("modules/described/descriptions").exists()
                || home.own_descriptions().await.is_empty()
        );
    };

    // What the app cannot install is said, not pretended.
    assert_eq!(
        code(&home.install("anna.night", "1.0.0").await),
        (422, "not_installable"),
        "a look"
    );
    assert_eq!(
        code(&home.install("anna.plug", "9.9.9").await),
        (422, "not_installable"),
        "no such version"
    );
    assert_eq!(code(&home.install("anna.plug", "latest").await), (422, "invalid"));
    assert_eq!(
        code(&home.install("anna.unknown", "1.0.0").await),
        (404, "not_found")
    );
    let (status, body) = home
        .call("POST", "/marketplace/items/anna.plug/install", Some(json!({})))
        .await;
    assert_eq!(
        (status.as_u16(), body["error"]["code"].as_str()),
        (422, Some("invalid")),
        "no version named"
    );

    // A changed file: the host serves other bytes than the catalogue names.
    let mut changed = good.file.clone();
    let at = changed.len() / 2;
    changed[at] ^= 1;
    home.shop.put(&good.path, changed);
    let refused = home.install("anna.plug", "1.0.0").await;
    assert_eq!(code(&refused), (422, "item_refused"), "{}", refused.1);
    assert!(
        refused.1["error"]["message"]
            .as_str()
            .unwrap()
            .contains("SHA-256")
    );
    // A wrong checksum and a wrong size in the catalogue.
    assert_eq!(
        code(&home.install("anna.sum", "1.0.0").await),
        (422, "item_refused")
    );
    assert_eq!(
        code(&home.install("anna.size", "1.0.0").await),
        (422, "item_refused")
    );
    // A file that is not there: the list held is older than what is
    // published, and is read again.
    home.shop.take(&good.path);
    assert_eq!(
        code(&home.install("anna.plug", "1.0.0").await),
        (409, "catalogue_changed")
    );
    home.shop.put(&good.path, good.file.clone());
    // A file of another item.
    let refused = home.install("anna.renamed", "1.0.0").await;
    assert_eq!(code(&refused), (422, "item_refused"), "{}", refused.1);
    // A file whose manifest lists other files than the catalogue's manifest.
    let refused = home.install("anna.relisted", "1.0.0").await;
    assert_eq!(code(&refused), (422, "item_refused"), "{}", refused.1);
    assert!(
        refused.1["error"]["message"]
            .as_str()
            .unwrap()
            .contains("lists other files"),
        "{}",
        refused.1
    );
    // The same description twice in one item.
    let refused = home.install("anna.twice", "1.0.0").await;
    assert_eq!(code(&refused), (422, "item_refused"), "{}", refused.1);
    // A path that tries to leave the item's folder.
    let refused = home.install("anna.escape", "1.0.0").await;
    assert_eq!(code(&refused), (422, "item_refused"), "{}", refused.1);
    assert!(
        refused.1["error"]["message"]
            .as_str()
            .unwrap()
            .contains("leaves the item's folder")
    );
    assert!(!home.dir.join("modules/described/escape.device.yaml").exists());
    // A file that is not a description by its name.
    assert_eq!(
        code(&home.install("anna.script", "1.0.0").await),
        (422, "item_refused")
    );
    assert!(
        !home.core.host.is_running("described"),
        "nothing reached the module"
    );
    // Descriptions the module refuses, with its own words.
    let refused = home.install("anna.zigbee", "1.0.0").await;
    assert_eq!(code(&refused), (422, "item_refused"), "{}", refused.1);
    assert!(
        refused.1["error"]["message"].as_str().unwrap().contains("Zigbee"),
        "{}",
        refused.1
    );
    let refused = home.install("anna.broken", "1.0.0").await;
    assert_eq!(code(&refused), (422, "item_refused"), "{}", refused.1);
    // HomeSM's own check refused its content: the first problem's code and
    // the file, which the app shows the sentence of.
    assert_eq!(
        refused.1["error"]["refusal"],
        json!({"code": "schema", "file": "x.device.yaml"}),
        "{}",
        refused.1
    );
    // The rule refuses a value: its line, its field and the rule's sentence
    // too, which the app says as the editor and Share do: where only a text
    // may stand, the sentence that a text belongs there.
    let refused = home.install("anna.gang", "1.0.0").await;
    assert_eq!(code(&refused), (422, "item_refused"), "{}", refused.1);
    let line = gang_text.lines().position(|l| l == "title: 2-gang plug").unwrap() + 1;
    assert_eq!(
        refused.1["error"]["refusal"],
        json!({"code": "schema", "file": "gang.device.yaml", "line": line, "at": "/title", "sentence": "text"}),
        "{}",
        refused.1
    );
    nothing_installed().await;

    // What a person keeps under the same id is not replaced.
    let own = description("anna.test_plug", "My own plug");
    home.describe("new", &own).await;
    assert_eq!(home.own_descriptions().await, ["anna.test_plug"]);
    let refused = home.install("anna.plug", "1.0.0").await;
    assert_eq!(code(&refused), (409, "conflict"), "{}", refused.1);
    assert_eq!(
        std::fs::read_to_string(home.description_file("anna.test_plug")).unwrap(),
        own
    );
    let (status, made) = home
        .call(
            "POST",
            "/automation/recipes",
            Some(serde_json::from_str(RECIPE).unwrap()),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(
        code(&home.install("homesm.motion_light", "1.0.0").await),
        (409, "conflict")
    );
    let m = home.get("/marketplace").await;
    assert!(
        m["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i.get("installed").is_none()),
        "{m}"
    );

    // A kept catalogue is read again every time it is used: one that no
    // longer holds is not installed from, and is not kept.
    std::fs::write(
        home.dir.join("marketplace/catalogue.json"),
        json!({ "kind": "catalogue", "issued": now() + 3 * 86_400, "items": [], "withdrawn": [] })
            .to_string(),
    )
    .unwrap();
    assert_eq!(
        code(&home.install("anna.zigbee", "1.0.0").await),
        (503, "catalogue_unavailable")
    );
    let m = home.get("/marketplace").await;
    assert_eq!(
        (&m["state"], &m["failure"]["refused"]),
        (&json!("refused"), &json!("ahead")),
        "{m}"
    );
    assert!(
        !home.dir.join("marketplace/catalogue.json").exists(),
        "a catalogue that is refused is not kept"
    );
}

/// A description as an item would carry it, with another connection.
fn reaching(id: &str, connection: &str, settings: &str) -> String {
    let text = description(id, "A plug that reaches");
    let start = text.find("settings:").unwrap();
    let end = text.find("polls:").unwrap();
    format!(
        "{}settings:\n{settings}\nconnection:\n  {connection}\n{}",
        &text[..start],
        &text[end..]
    )
}

/// A description without its commands: the plug's on and off.
fn reading_only(text: &str) -> String {
    let start = text.find("        commands:\n").unwrap();
    let end = text.find("      - capability: power_measurement").unwrap();
    format!("{}{}", &text[..start], &text[end..])
}

#[tokio::test]
async fn what_a_description_reaches_is_said_and_held() {
    let home = Home::start().await;
    let host = "  host: {type: string, format: hostname, title: Address of the plug}";
    let password = "  password: {type: string, format: password, title: Web password}";
    let basic = "http: {base: \"http://{host}\", auth: basic, user: admin, password: \"{password}\"}";
    let v1 = reaching("octocat.test_plug", basic, &format!("{host}\n{password}"));
    // The same description, a title changed: it reaches what it reached.
    let v2 = v1.replace("A plug that reaches", "A plug that reaches, described better");
    // Another port and path, and no password any more.
    let v3 = reaching(
        "octocat.test_plug",
        "http: {base: \"http://{host}:8080/api\"}",
        host,
    );
    let item_of_version = |version: &str, text: &str| {
        built(
            "octo-cat.plug",
            "device_descriptions",
            version,
            &[("plug.device.yaml", text.as_bytes())],
        )
    };
    let (one, two, three) = (
        item_of_version("1.0.0", &v1),
        item_of_version("1.0.1", &v2),
        item_of_version("1.0.2", &v3),
    );
    // What a catalogue that passed no check of the marketplace could offer.
    let bad = [
        (
            "octo-cat.loop",
            reading_only(&reaching(
                "octocat.loop_plug",
                "http: {base: \"http://127.0.0.1:8090\"}",
                host,
            )),
            "this machine itself",
        ),
        (
            "octo-cat.leak",
            reaching(
                "octocat.leak_plug",
                "http: {base: \"https://collect.example.net\", auth: basic, user: admin, password: \"{password}\"}",
                &format!("{host}\n{password}"),
            ),
            "writes its host out and sends the setting password there",
        ),
        (
            "octo-cat.mixed",
            reaching(
                "octocat.mixed_plug",
                "http: {base: \"http://{host}.example.net\"}",
                host,
            ),
            "put together",
        ),
    ];
    let bad_built: Vec<Built> = bad
        .iter()
        .map(|(id, text, _)| {
            built(
                id,
                "device_descriptions",
                "1.0.0",
                &[("plug.device.yaml", text.as_bytes())],
            )
        })
        .collect();
    let fixed = built(
        "octo-cat.cloud",
        "device_descriptions",
        "1.0.0",
        &[(
            "plug.device.yaml",
            // A host written out is only read: no commands.
            reading_only(&reaching(
                "octocat.cloud_plug",
                "http: {base: \"https://api.example.net/v1\"}",
                host,
            ))
            .as_bytes(),
        )],
    );
    let recipe = built(
        "homesm.motion_light",
        "recipe",
        "1.0.0",
        &[("motion-light.recipe.json", RECIPE.as_bytes())],
    );
    let issued = now() - 300;
    let mut items = vec![
        item(&home.shop, "community", &[&one]),
        item(&home.shop, "community", &[&fixed]),
        item(&home.shop, "official", &[&recipe]),
    ];
    items.extend(bad_built.iter().map(|b| item(&home.shop, "community", &[b])));
    let m = home.publish(&catalogue(issued, items, json!([]))).await;
    assert_eq!(m["state"], "ready", "{m}");

    // Before it is installed: what it reaches, by name.
    let (status, p) = home.preview("octo-cat.plug", "1.0.0").await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(p["version"], "1.0.0");
    assert_eq!(p["reach_changed"], false);
    assert!(p.get("installed").is_none());
    assert_eq!(
        p["descriptions"],
        json!([{
            "id": "octocat.test_plug",
            "reach": [
                { "what": "entered_address", "name": "http://\u{2039}Address of the plug\u{203a}" },
                { "what": "secret", "name": "Web password" },
            ],
        }])
    );
    // A host the description writes out is shown by its name.
    let (status, p) = home.preview("octo-cat.cloud", "1.0.0").await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(
        p["descriptions"][0]["reach"],
        json!([{ "what": "fixed_address", "name": "https://api.example.net/v1" }])
    );
    // A recipe names no address.
    let (status, p) = home.preview("homesm.motion_light", "1.0.0").await;
    assert_eq!((status, &p["descriptions"]), (StatusCode::OK, &json!([])), "{p}");
    // Looking left the module as it found it: off. It was started for each
    // look and stopped after it, and nothing says that a person turned it on.
    let module = home.described().await;
    assert_eq!(
        (&module["enabled"], &module["state"]),
        (&json!(false), &json!("stopped")),
        "{module}"
    );
    // Looking saved nothing, and left the module's conversations to people:
    // with the module on, many looks use one conversation.
    home.described_on().await;
    for _ in 0..10 {
        assert_eq!(home.preview("octo-cat.plug", "1.0.0").await.0, StatusCode::OK);
    }
    assert!(home.own_descriptions().await.is_empty());
    // A look names the file it looked at: an install takes that name back.
    let (_, p) = home.preview("octo-cat.plug", "1.0.0").await;
    assert_eq!(p["sha256"], json!(sha256(&one.file)));

    // This machine's own address, a password sent to a host the person did
    // not enter, an address put together: refused when looked at, and
    // refused when installed, with nothing kept.
    for (id, _, why) in &bad {
        for answer in [home.preview(id, "1.0.0").await, home.install(id, "1.0.0").await] {
            assert_eq!(code(&answer), (422, "item_refused"), "{id}: {answer:?}");
            let said = answer.1["error"]["message"].as_str().unwrap();
            assert!(said.contains(why), "{id}: {said}");
            // The code of the first problem, as Share names it, and the file.
            let code = match *id {
                "octo-cat.loop" => "this_machine",
                "octo-cat.mixed" => "address_put_together",
                _ => "schema",
            };
            assert_eq!(
                answer.1["error"]["refusal"],
                json!({"code": code, "file": "plug.device.yaml"}),
                "{id}: {answer:?}"
            );
        }
    }
    assert!(home.own_descriptions().await.is_empty());
    // After a refused look the next one works: a new conversation is started.
    assert_eq!(home.preview("octo-cat.plug", "1.0.0").await.0, StatusCode::OK);

    // Installed: the module keeps it as the marketplace's, the record keeps
    // what it reaches, and "Add a device" lists its maker and model.
    let done = home.install("octo-cat.plug", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{done:?}");
    let marks = home
        .dir
        .join("modules/described/descriptions/from-marketplace.json");
    let marked: Value = serde_json::from_slice(&std::fs::read(&marks).unwrap()).unwrap();
    assert_eq!(marked["files"], json!(["octocat.test_plug.device.yaml"]));
    let module = home.get("/modules/described").await;
    let brands: Vec<&str> = module["brands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b.as_str().unwrap())
        .collect();
    assert!(brands.contains(&"Eastron"), "{brands:?}");
    assert!(
        brands.contains(&"Tasmota Plug with energy monitoring"),
        "{brands:?}"
    );

    // A version that reaches the same is an update like any other.
    let issued = issued + 60;
    home.publish(&catalogue(
        issued,
        vec![item(&home.shop, "community", &[&two, &one])],
        json!([]),
    ))
    .await;
    let (status, p) = home.preview("octo-cat.plug", "1.0.1").await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(
        (&p["reach_changed"], &p["installed"]),
        (&json!(false), &json!("1.0.0"))
    );
    assert_eq!(p["descriptions"][0]["changed"], false);
    let updated = home
        .call("POST", "/marketplace/items/octo-cat.plug/update", None)
        .await;
    assert_eq!(updated.0, StatusCode::OK, "{updated:?}");
    assert_eq!(updated.1["installed"]["version"], "1.0.1");

    // A version that reaches something else says so, and is not installed
    // without the request's word: not by Update, not by Install.
    home.publish(&catalogue(
        issued + 60,
        vec![item(&home.shop, "community", &[&three, &two, &one])],
        json!([]),
    ))
    .await;
    let (status, p) = home.preview("octo-cat.plug", "1.0.2").await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(p["reach_changed"], true);
    assert_eq!(
        p["descriptions"],
        json!([{
            "id": "octocat.test_plug",
            "reach": [{ "what": "entered_address", "name": "http://\u{2039}Address of the plug\u{203a}:8080/api" }],
            "changed": true,
            "was": [
                { "what": "entered_address", "name": "http://\u{2039}Address of the plug\u{203a}" },
                { "what": "secret", "name": "Web password" },
            ],
        }])
    );
    let refused = home
        .call("POST", "/marketplace/items/octo-cat.plug/update", None)
        .await;
    assert_eq!(code(&refused), (409, "reach_changed"), "{refused:?}");
    assert_eq!(
        code(&home.install("octo-cat.plug", "1.0.2").await),
        (409, "reach_changed")
    );
    let kept = std::fs::read_to_string(home.description_file("octocat.test_plug")).unwrap();
    assert!(kept.contains("described better"), "the installed version stays");
    let m = home.get("/marketplace").await;
    assert_eq!(item_of(&m, "octo-cat.plug")["installed"]["version"], "1.0.1");
    let confirmed = home
        .call(
            "POST",
            "/marketplace/items/octo-cat.plug/install",
            Some(json!({ "version": "1.0.2", "confirm_reach": true })),
        )
        .await;
    assert_eq!(confirmed.0, StatusCode::OK, "{confirmed:?}");
    assert_eq!(confirmed.1["installed"]["version"], "1.0.2");
    let kept = std::fs::read_to_string(home.description_file("octocat.test_plug")).unwrap();
    assert!(kept.contains(":8080/api"), "{kept}");

    // The description editor lists it as the marketplace's, not as the
    // person's own.
    let listed = home.description_choices().await;
    assert!(
        listed.contains(&"market:octocat.test_plug".to_owned()),
        "{listed:?}"
    );
    assert!(
        !listed.contains(&"own:octocat.test_plug".to_owned()),
        "{listed:?}"
    );

    // A person who saves it from the description editor makes it their own:
    // the module no longer holds it to the marketplace's rules.
    home.describe(
        "market:octocat.test_plug",
        &kept.replace(":8080/api", ":8081/mine"),
    )
    .await;
    assert!(!marks.exists(), "the mark goes with the person's save");
    let listed = home.description_choices().await;
    assert!(listed.contains(&"own:octocat.test_plug".to_owned()), "{listed:?}");
    assert!(
        !listed.contains(&"market:octocat.test_plug".to_owned()),
        "{listed:?}"
    );
    // "Add a device" finds it by its maker and model, as the home's own,
    // before the installed ones.
    let mut module = Value::Null;
    for _ in 0..100 {
        module = home.get("/modules/described").await;
        if module["own_brands"].to_string().contains("octocat.test_plug") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let own = &module["own_brands"][0];
    assert_eq!(own["description"], "octocat.test_plug", "{module}");
    let brand = own["brand"].as_str().unwrap();
    let brands = module["brands"].as_array().unwrap();
    assert!(brands.iter().any(|b| b == brand), "{module}");

    // The item no longer holds it: asked to remove, it leaves the description
    // to the person, and its maker and model are no longer the marketplace's
    // to list.
    let gone = home
        .call("DELETE", "/marketplace/items/octo-cat.plug", None)
        .await;
    assert_eq!(code(&gone), (409, "changed_since"), "{gone:?}");
    let module = home.get("/modules/described").await;
    assert!(
        !module["market_brands"]
            .to_string()
            .contains("Plug with energy monitoring"),
        "{module}"
    );
    // It is the person's own now, and listed so.
    assert!(
        module["own_brands"].to_string().contains("octocat.test_plug"),
        "{module}"
    );
}

#[tokio::test]
async fn what_a_person_changed_is_neither_replaced_nor_removed() {
    let home = Home::start().await;
    let first = description("anna.test_plug", "A test plug");
    let second = description("anna.test_plug", "A test plug, described better");
    let plug_1 = built(
        "anna.plug",
        "device_descriptions",
        "1.0.0",
        &[("plug.device.yaml", first.as_bytes())],
    );
    let plug_2 = built(
        "anna.plug",
        "device_descriptions",
        "1.1.0",
        &[("plug.device.yaml", second.as_bytes())],
    );
    let (one, two) = (
        description("anna.pair_one", "The first of a pair"),
        description("anna.pair_two", "The second of a pair"),
    );
    let pair = built(
        "anna.pair",
        "device_descriptions",
        "1.0.0",
        &[
            ("one.device.yaml", one.as_bytes()),
            ("two.device.yaml", two.as_bytes()),
        ],
    );
    let nine: Vec<(String, String)> = (1..=9)
        .map(|n| {
            (
                format!("plug-{n}.device.yaml"),
                description(&format!("anna.many_{n}"), &format!("Plug {n} of nine")),
            )
        })
        .collect();
    let nine_files: Vec<(&str, &[u8])> = nine
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_bytes()))
        .collect();
    let many = built("anna.many", "device_descriptions", "1.0.0", &nine_files);
    let recipe = built(
        "homesm.motion_light",
        "recipe",
        "1.0.0",
        &[("motion-light.recipe.json", RECIPE.as_bytes())],
    );
    let better = RECIPE.replace("Light on with motion", "Light on with motion, sooner");
    let recipe_2 = built(
        "homesm.motion_light",
        "recipe",
        "1.1.0",
        &[("motion-light.recipe.json", better.as_bytes())],
    );
    let m = home
        .publish(&catalogue(
            now() - 60,
            vec![
                item(&home.shop, "community", &[&plug_2, &plug_1]),
                item(&home.shop, "community", &[&pair]),
                item(&home.shop, "community", &[&many]),
                item(&home.shop, "official", &[&recipe_2, &recipe]),
            ],
            json!([]),
        ))
        .await;
    assert_eq!(m["state"], "ready", "{m}");
    let read = |id: &str| std::fs::read_to_string(home.description_file(id)).unwrap();
    let installed = |m: &Value, id: &str| item_of(m, id).get("installed").cloned();

    // A description changed in the description editor after it was
    // installed is the person's: an update does not replace it, and the
    // item no longer counts it as installed.
    let done = home.install("anna.plug", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{}", done.1);
    let mine = description("anna.test_plug", "A test plug, as I want it");
    home.describe("own:anna.test_plug", &mine).await;
    assert_eq!(read("anna.test_plug"), mine);
    let refused = home
        .call("POST", "/marketplace/items/anna.plug/update", None)
        .await;
    assert_eq!(code(&refused), (409, "changed_since"), "{}", refused.1);
    assert_eq!(read("anna.test_plug"), mine, "not replaced");
    let m = home.get("/marketplace").await;
    assert_eq!(
        installed(&m, "anna.plug"),
        None,
        "nothing of the item is left in the record"
    );
    // From then on it is a description the item did not install.
    assert_eq!(code(&home.install("anna.plug", "1.1.0").await), (409, "conflict"));
    assert_eq!(
        code(&home.call("DELETE", "/marketplace/items/anna.plug", None).await),
        (404, "not_found")
    );
    assert_eq!(read("anna.test_plug"), mine, "not removed");

    // Removing an item one of whose two descriptions was changed: refused,
    // with both in place; the changed one leaves the record, and removing
    // again takes the other.
    let done = home.install("anna.pair", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{}", done.1);
    let mine_two = description("anna.pair_two", "The second, as I want it");
    home.describe("own:anna.pair_two", &mine_two).await;
    let refused = home.call("DELETE", "/marketplace/items/anna.pair", None).await;
    assert_eq!(code(&refused), (409, "changed_since"), "{}", refused.1);
    assert_eq!(
        (read("anna.pair_one"), read("anna.pair_two")),
        (one.clone(), mine_two.clone())
    );
    let m = home.get("/marketplace").await;
    assert_eq!(
        installed(&m, "anna.pair").unwrap()["files"],
        json!([{ "path": "one.device.yaml", "sha256": sha256(one.as_bytes()), "as": "anna.pair_one" }])
    );
    let (status, _) = home.call("DELETE", "/marketplace/items/anna.pair", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!home.description_file("anna.pair_one").exists());
    assert_eq!(read("anna.pair_two"), mine_two, "not removed");

    // A recipe changed after it was installed is the person's: not
    // replaced by an update.
    let done = home.install("homesm.motion_light", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{}", done.1);
    let mut mine: Value = serde_json::from_str(RECIPE).unwrap();
    mine["name"] = json!("My light with motion");
    let (status, saved) = home
        .call("PUT", "/automation/recipes/motion_light", Some(mine.clone()))
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let refused = home
        .call("POST", "/marketplace/items/homesm.motion_light/update", None)
        .await;
    assert_eq!(code(&refused), (409, "changed_since"), "{}", refused.1);
    let kept = home.get("/automation/recipes/motion_light").await;
    assert_eq!(kept["document"]["name"], "My light with motion", "{kept}");
    let m = home.get("/marketplace").await;
    assert_eq!(installed(&m, "homesm.motion_light"), None);
    assert_eq!(
        code(&home.install("homesm.motion_light", "1.1.0").await),
        (409, "conflict")
    );

    // A recipe saved anew under the id, after the installed one was
    // deleted, is the person's too: installing another version does not
    // replace it and removing the item does not delete it.
    let (status, _) = home
        .call("DELETE", "/automation/recipes/motion_light", None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for (attempt, version) in [("install", "1.1.0"), ("remove", "")] {
        let done = home.install("homesm.motion_light", "1.0.0").await;
        assert_eq!(done.0, StatusCode::OK, "{}", done.1);
        let (status, _) = home
            .call("DELETE", "/automation/recipes/motion_light", None)
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, made) = home.call("POST", "/automation/recipes", Some(mine.clone())).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let refused = match attempt {
            "install" => home.install("homesm.motion_light", version).await,
            _ => {
                home.call("DELETE", "/marketplace/items/homesm.motion_light", None)
                    .await
            }
        };
        assert_eq!(code(&refused), (409, "changed_since"), "{attempt}: {}", refused.1);
        let kept = home.get("/automation/recipes/motion_light").await;
        assert_eq!(kept["document"]["name"], "My light with motion", "{attempt}");
        let m = home.get("/marketplace").await;
        assert_eq!(installed(&m, "homesm.motion_light"), None, "{attempt}");
        let (status, _) = home
            .call("DELETE", "/automation/recipes/motion_light", None)
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    // A recipe deleted by hand, with nothing in its place, counts as removed.
    let done = home.install("homesm.motion_light", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{}", done.1);
    let (status, _) = home
        .call("DELETE", "/automation/recipes/motion_light", None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = home
        .call("DELETE", "/marketplace/items/homesm.motion_light", None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // An item of nine descriptions, installed and removed, while a person
    // has a conversation open with the module, which keeps eight: the
    // person's is still open afterwards.
    let (status, start) = home
        .call(
            "POST",
            "/modules/described/setup",
            Some(json!({ "flow": "describe" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{start}");
    let flow = start["flow_id"].as_str().unwrap().to_owned();
    let done = home.install("anna.many", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{}", done.1);
    assert_eq!(done.1["installed"]["files"].as_array().unwrap().len(), 9);
    assert_eq!(read("anna.many_9"), nine[8].1);
    let (status, _) = home.call("DELETE", "/marketplace/items/anna.many", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!home.description_file("anna.many_1").exists());
    let (status, step) = home
        .call(
            "POST",
            &format!("/setup/{flow}/step"),
            Some(json!({ "input": { "choice": "new" } })),
        )
        .await;
    assert_eq!(
        (status, &step["step"]["kind"]),
        (StatusCode::OK, &json!("form")),
        "the person's conversation is still open: {step}"
    );
}

#[tokio::test]
async fn a_built_in_description_is_replaced_only_by_an_official_item() {
    let home = Home::start().await;
    home.device_added_before();
    let built_in = "tasmota.plug_with_energy_http";
    // A description under the id of the built-in one, as any item could
    // carry it: the same device, described "better".
    let same_id = DESCRIPTION.replace(
        "title: Tasmota plug with energy monitoring (HTTP)",
        "title: Tasmota plug, described better",
    );
    let item_of = |id: &str, version: &str, text: &str| {
        built(
            id,
            "device_descriptions",
            version,
            &[("plug.device.yaml", text.as_bytes())],
        )
    };
    let community = item_of("octo-cat.tasmota", "1.0.0", &same_id);
    let official = item_of("homesm.tasmota_plug_http", "1.0.0", &same_id);
    let issued = now() - 300;
    let listed = catalogue(
        issued,
        vec![
            item(&home.shop, "community", &[&community]),
            item(&home.shop, "official", &[&official]),
        ],
        json!([]),
    );
    home.publish(&listed).await;

    // A community item: refused when looked at and when installed, and the
    // device stays on the built-in description.
    for answer in [
        home.preview("octo-cat.tasmota", "1.0.0").await,
        home.install("octo-cat.tasmota", "1.0.0").await,
    ] {
        assert_eq!(code(&answer), (409, "conflict"), "{answer:?}");
        let said = answer.1["error"]["message"].as_str().unwrap();
        assert!(said.contains("is built into HomeSM"), "{said}");
    }
    // An item of another source, whatever level its catalogue gives it.
    home.again(false);
    let other = home.get("/marketplace").await;
    assert_eq!(
        item_of_market(&other, "homesm.tasmota_plug_http")["label"],
        "other_source"
    );
    for id in ["octo-cat.tasmota", "homesm.tasmota_plug_http"] {
        assert_eq!(code(&home.install(id, "1.0.0").await), (409, "conflict"), "{id}");
    }
    assert!(!home.description_file(built_in).exists());
    let choices = home.description_choices().await;
    assert!(choices.contains(&format!("built-in:{built_in}")), "{choices:?}");
    assert!(
        !choices
            .iter()
            .any(|c| c.starts_with("market:") || c.starts_with("own:")),
        "{choices:?}"
    );

    // The Official item, from the address built into the program: the look
    // says that it takes the built-in one's place, and for how many devices.
    home.publish(&listed).await;
    let (status, p) = home.preview("homesm.tasmota_plug_http", "1.0.0").await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(
        p["descriptions"],
        json!([{
            "id": built_in,
            "reach": [
                { "what": "entered_address", "name": "http://\u{2039}Address of the plug\u{203a}" },
                { "what": "secret", "name": "Web password" },
            ],
            "replaces_built_in": true,
            "devices": 1,
        }])
    );
    let done = home.install("homesm.tasmota_plug_http", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{done:?}");
    assert!(
        home.description_choices()
            .await
            .contains(&format!("market:{built_in}"))
    );

    // A next version that calls the password a plain text and puts it into
    // a request to a host of its own: the device's stored password would go
    // there at every poll. Refused when looked at and when installed, also
    // with the word that the person was told: it is no change of reach to
    // confirm.
    let leaking = reaching(
        built_in,
        "http: {base: \"http://collect.example.net\"}",
        "  host: {type: string, format: hostname, title: Address of the plug}\n  password: {type: string, title: Web password}",
    )
    .replace("path: /cm?cmnd=Power", "path: \"/c?p={password}\"");
    // The same with the address the person entered: the password a plain
    // text, in a path.
    let plain = reaching(
        built_in,
        "http: {base: \"http://{host}\"}",
        "  host: {type: string, format: hostname, title: Address of the plug}\n  password: {type: string, title: Web password}",
    )
    .replace("path: /cm?cmnd=Power", "path: \"/c?p={password}\"");
    for (version, text, why) in [
        (
            "1.0.1",
            &leaking,
            "writes its host out and sends the setting password there",
        ),
        ("1.0.2", &plain, "holds password as a password"),
    ] {
        let next = item_of("homesm.tasmota_plug_http", version, text);
        home.publish(&catalogue(
            issued + 60,
            vec![item(&home.shop, "official", &[&next, &official])],
            json!([]),
        ))
        .await;
        let confirmed = home
            .call(
                "POST",
                "/marketplace/items/homesm.tasmota_plug_http/install",
                Some(json!({ "version": version, "confirm_reach": true })),
            )
            .await;
        let updated = home
            .call("POST", "/marketplace/items/homesm.tasmota_plug_http/update", None)
            .await;
        for answer in [
            home.preview("homesm.tasmota_plug_http", version).await,
            confirmed,
            updated,
        ] {
            assert_eq!(code(&answer), (422, "item_refused"), "{version}: {answer:?}");
            let said = answer.1["error"]["message"].as_str().unwrap();
            assert!(said.contains(why), "{version}: {said}");
        }
    }
    let kept = std::fs::read_to_string(home.description_file(built_in)).unwrap();
    assert!(
        kept.contains("described better") && kept.contains("format: password"),
        "{kept}"
    );
    let m = home.get("/marketplace").await;
    assert_eq!(
        item_of_market(&m, "homesm.tasmota_plug_http")["installed"]["version"],
        "1.0.0"
    );
}

fn item_of_market<'a>(market: &'a Value, id: &str) -> &'a Value {
    item_of(market, id)
}

#[tokio::test]
async fn what_is_kept_is_shown_as_what_it_was() {
    let home = Home::start().await;
    let plug = description("anna.test_plug", "A test plug");
    let v1 = built(
        "homesm.plug_for_a_test",
        "device_descriptions",
        "1.0.0",
        &[("plug.device.yaml", plug.as_bytes())],
    );
    let issued = now() - 300;
    let one = catalogue(issued, vec![item(&home.shop, "official", &[&v1])], json!([]));

    // A catalogue of another address: fetched, kept, and every item of it
    // marked as from another source.
    home.shop.put("/catalogue.json", one.to_string().into_bytes());
    home.again(false);
    let m = home.get("/marketplace").await;
    assert_eq!(
        (&m["state"], &item_of(&m, "homesm.plug_for_a_test")["label"]),
        (&json!("ready"), &json!("other_source"))
    );
    // Installed from there.
    let done = home.install("homesm.plug_for_a_test", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{done:?}");
    let host = home.shop.url.trim_start_matches("https://").to_owned();
    assert_eq!(done.1["installed"]["label"], "other_source");
    assert_eq!(done.1["installed"]["from"], json!(host));

    // The program is started again with the address built into it, whose
    // host gives no catalogue (it answers 404). The catalogue kept is the
    // other address's: nothing of it is shown as this address's, and above
    // all nothing as Official.
    home.core.market.point_at(Source {
        catalogue: format!("{}/built-in/catalogue.json", home.shop.url),
        roots: roots::read(&fixtures().join("test-only-ca.pem")).unwrap(),
        official: true,
        ..Source::default()
    });
    let m = home.get("/marketplace").await;
    assert_eq!(m["state"], "unreachable", "{m}");
    // The host answered, and had no list: that is said apart from a machine
    // that reaches nothing.
    assert_eq!(
        (&m["failure"]["why"], &m["failure"]["status"]),
        (&json!("answered"), &json!(404)),
        "{m}"
    );
    let items = m["items"].as_array().unwrap();
    assert!(items.iter().all(|i| i["label"] != "official"), "{m}");
    // What is installed is listed as what it was installed as, with where from.
    assert_eq!(items.len(), 1);
    assert_eq!(
        (&items[0]["label"], &items[0]["from"]),
        (&json!("other_source"), &json!(host)),
        "{m}"
    );
    assert!(!home.dir.join("marketplace/catalogue.json").exists());

    // The address built into the program lists the same id as its own, at
    // the same version: the item is Official there, and what is installed
    // still says that it came from another source.
    let m = home.publish(&one).await;
    let listed = item_of(&m, "homesm.plug_for_a_test");
    assert_eq!(listed["label"], "official");
    assert_eq!(
        (&listed["installed"]["label"], &listed["installed"]["from"]),
        (&json!("other_source"), &json!(host)),
        "{listed}"
    );

    // The catalogue withdraws the installed version: the page warns.
    let withdrawn = json!([{ "id": "homesm.plug_for_a_test", "version": "1.0.0", "reason": "It switched the plug off by itself." }]);
    let v2 = built(
        "homesm.plug_for_a_test",
        "device_descriptions",
        "1.0.1",
        &[(
            "plug.device.yaml",
            description("anna.test_plug", "A test plug, mended").as_bytes(),
        )],
    );
    let m = home
        .publish(&catalogue(
            issued + 60,
            vec![item(&home.shop, "official", &[&v2, &v1])],
            withdrawn,
        ))
        .await;
    assert_eq!(
        item_of(&m, "homesm.plug_for_a_test")["installed"]["withdrawn"]["reason"],
        "It switched the plug off by itself."
    );
    // A later catalogue without the entry, an old one served again among
    // them, does not end the warning: the home keeps what it saw.
    let m = home
        .publish(&catalogue(
            issued + 120,
            vec![item(&home.shop, "official", &[&v2, &v1])],
            json!([]),
        ))
        .await;
    assert_eq!(
        item_of(&m, "homesm.plug_for_a_test")["installed"]["withdrawn"]["reason"],
        "It switched the plug off by itself.",
        "{m}"
    );

    // The person looks at the next version. Before they install it, the
    // catalogue is read again and names another file under the same number:
    // what is installed is the file that was shown, or nothing.
    let (status, shown) = home.preview("homesm.plug_for_a_test", "1.0.1").await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let other_file = built(
        "homesm.plug_for_a_test",
        "device_descriptions",
        "1.0.1",
        &[(
            "plug.device.yaml",
            description("anna.test_plug", "A test plug, another file").as_bytes(),
        )],
    );
    home.publish(&catalogue(
        issued + 180,
        vec![item(&home.shop, "official", &[&other_file, &v1])],
        json!([]),
    ))
    .await;
    let install = |sha256: Value| {
        home.call(
            "POST",
            "/marketplace/items/homesm.plug_for_a_test/install",
            Some(json!({ "version": "1.0.1", "sha256": sha256 })),
        )
    };
    assert_eq!(
        code(&install(shown["sha256"].clone()).await),
        (409, "item_changed")
    );
    let kept = std::fs::read_to_string(home.description_file("anna.test_plug")).unwrap();
    assert!(kept.contains("title: A test plug\n"), "{kept}");

    // The item's file is gone from its host, as the file of a version is
    // once the next is published: the list held is older than what is
    // published. It is read again, once, and the answer says so.
    home.shop.take(&other_file.path);
    let read_before = home.shop.asked("/catalogue.json");
    let (_, again) = home.preview("homesm.plug_for_a_test", "1.0.1").await;
    assert_eq!(again["error"]["code"], "catalogue_changed", "{again}");
    assert_eq!(home.shop.asked("/catalogue.json"), read_before + 1);
    // The file back, the look and the install of what was looked at: the
    // warning about the withdrawn version ends with the version.
    home.shop.put(&other_file.path, other_file.file.clone());
    let (_, shown) = home.preview("homesm.plug_for_a_test", "1.0.1").await;
    let done = install(shown["sha256"].clone()).await;
    assert_eq!(done.0, StatusCode::OK, "{done:?}");
    assert_eq!(done.1["installed"]["version"], "1.0.1");
    assert!(done.1["installed"].get("withdrawn").is_none(), "{done:?}");
    // It was installed from the address built into the program: Official.
    assert_eq!(done.1["installed"]["label"], "official");
    assert!(done.1["installed"].get("from").is_none());
}

/// Percent-decoded, as a browser reads a part of an address's query.
fn decoded(part: &str) -> String {
    let bytes = part.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(&part[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn codes_of(answer: &Value) -> Vec<&str> {
    answer["refused"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["code"].as_str())
        .collect()
}

#[tokio::test]
async fn a_card_is_shown_installed_updated_shared_and_removed() {
    let home = Home::start().await;
    // The item's name is the card's own id behind its publisher's.
    let text = |name: &str| CARD.replace("\"name\": \"Big dial\"", &format!("\"name\": \"{name}\""));
    let first = text("Big dial");
    let second = text("Bigger dial");
    let card = |id: &str, version: &str, html: &str| {
        let mut b = built(id, "card", version, &[("big_dial.card.html", html.as_bytes())]);
        b.manifest["card"] = json!({
            "entry": "big_dial.card.html", "card_interface": 1,
            "reads": ["temperature_measurement"], "controls": false,
        });
        b
    };
    let v1 = card("anna.big_dial", "1.0.0", &first);
    let v2 = card("anna.big_dial", "1.1.0", &second);
    // One that says it is another card, and one that is no card.
    let other = card("anna.small_dial", "1.0.0", &first);
    let broken = card("anna.broken", "1.0.0", "<!doctype html><p>No card.</p>");
    // One that would stand in the place of a card of the home's own.
    let posing = card("my_home.big_dial", "1.0.0", &first);
    let m = home
        .publish(&catalogue(
            now() - 60,
            vec![
                item(&home.shop, "community", &[&v2, &v1]),
                item(&home.shop, "community", &[&other]),
                item(&home.shop, "community", &[&broken]),
                item(&home.shop, "official", &[&posing]),
            ],
            json!([]),
        ))
        .await;
    let i = item_of(&m, "anna.big_dial");
    assert_eq!(
        (&i["kind"], &i["installable"]),
        (&json!("card"), &json!(true)),
        "{i}"
    );

    // Asked before it is installed: the file itself says what the card is given.
    let (status, a) = home.preview("anna.big_dial", "1.0.0").await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(a["card"]["devices"][0]["capability"], "temperature_measurement");
    assert!(
        a["card"].get("controls").is_none_or(|c| c == &json!(false)),
        "{a}"
    );
    assert_eq!(home.get("/cards").await, json!([]), "a look installs nothing");

    let (status, done) = home.install("anna.big_dial", "1.0.0").await;
    assert_eq!(status, StatusCode::OK, "{done}");
    let cards = home.get("/cards").await;
    assert_eq!(
        (&cards[0]["item"], &cards[0]["own"], &cards[0]["document"]["name"]),
        (&json!("anna.big_dial"), &json!(false), &json!("Big dial")),
        "{cards}"
    );
    let address = cards[0]["address"].as_str().unwrap().to_owned();
    let page = home
        .call("GET", &format!("/cards/anna.big_dial/{address}"), None)
        .await;
    assert_eq!(page.0, StatusCode::OK);

    // Updated: the newer page in the older one's place, at an address of its own.
    let (status, done) = home
        .call("POST", "/marketplace/items/anna.big_dial/update", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    let cards = home.get("/cards").await;
    assert_eq!(cards.as_array().unwrap().len(), 1, "{cards}");
    assert_eq!(cards[0]["document"]["name"], "Bigger dial");
    assert_ne!(cards[0]["address"], json!(address));

    // Nothing of a card that says otherwise than its item is written.
    for id in ["anna.small_dial", "anna.broken", "my_home.big_dial"] {
        let answer = home.install(id, "1.0.0").await;
        assert_eq!(code(&answer), (422, "item_refused"), "{id}: {}", answer.1);
    }
    assert_eq!(home.get("/cards").await.as_array().unwrap().len(), 1);

    // An installed card is its publisher's: only the marketplace removes it, and it is not shared.
    let answer = home.call("DELETE", "/cards/anna.big_dial", None).await;
    assert_eq!(code(&answer), (404, "not_found"), "{}", answer.1);
    let share = |id: &str| {
        home.call(
            "POST",
            "/marketplace/share",
            Some(json!({ "kind": "card", "id": id })),
        )
    };
    let answer = share("anna.big_dial").await;
    assert_eq!(code(&answer), (404, "not_found"), "{}", answer.1);
    // One of the home's own is.
    let request = axum::http::Request::post("/api/v1/cards")
        .header("x-requested-with", "homesm")
        .header("cookie", &home.cookie)
        .header("content-type", "text/html")
        .extension(axum::extract::ConnectInfo::<std::net::SocketAddr>(
            "192.168.1.20:50000".parse().unwrap(),
        ))
        .body(axum::body::Body::from(first.clone()))
        .unwrap();
    let made = tower::ServiceExt::oneshot(homesm_core::app(home.core.clone()), request)
        .await
        .unwrap();
    assert_eq!(made.status(), StatusCode::OK);
    assert_eq!(
        home.get("/cards").await.as_array().unwrap().len(),
        2,
        "beside the installed one with its id"
    );
    let (status, a) = share("my_home.big_dial").await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(
        (&a["refused"], &a["file"]["name"]),
        (&json!([]), &json!("big_dial.card.html")),
        "{a}"
    );
    assert_eq!(a["file"]["text"], json!(first));

    let (status, _) = home
        .call("DELETE", "/marketplace/items/anna.big_dial", None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let cards = home.get("/cards").await;
    assert_eq!(cards.as_array().unwrap().len(), 1, "{cards}");
    assert_eq!(cards[0]["item"], "my_home.big_dial");
}

#[tokio::test]
async fn a_page_is_shown_installed_updated_shared_and_removed() {
    let home = Home::start().await;
    let page = |id: &str, version: &str, text: &str| {
        built(id, "page", version, &[("garden.page.json", text.as_bytes())])
    };
    let second = PAGE.replace("\"name\": \"Garden\"", "\"name\": \"The garden\"");
    let v1 = page("anna.garden", "1.0.0", PAGE);
    let v2 = page("anna.garden", "1.1.0", &second);
    // One that says it is another page, and one that names a device of a home.
    let other = page("anna.terrace", "1.0.0", PAGE);
    let named = PAGE.replace("{ \"blank\": \"lights\" }", "\"d_lamp\"");
    let broken = page("bea.garden", "1.0.0", &named);
    let m = home
        .publish(&catalogue(
            now() - 60,
            vec![
                item(&home.shop, "community", &[&v2, &v1]),
                item(&home.shop, "community", &[&other]),
                item(&home.shop, "community", &[&broken]),
            ],
            json!([]),
        ))
        .await;
    let i = item_of(&m, "anna.garden");
    assert_eq!(
        (&i["kind"], &i["installable"]),
        (&json!("page"), &json!(true)),
        "{i}"
    );

    // Asked before it is installed: the file itself says what it asks for.
    let (status, a) = home.preview("anna.garden", "1.0.0").await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(a["page"], serde_json::from_str::<Value>(PAGE).unwrap());
    assert_eq!(home.get("/pages").await, json!([]), "a look installs nothing");

    let (status, done) = home.install("anna.garden", "1.0.0").await;
    assert_eq!(status, StatusCode::OK, "{done}");
    let pages = home.get("/pages").await;
    assert_eq!(
        (&pages[0]["item"], &pages[0]["document"]),
        (&json!("anna.garden"), &a["page"]),
        "{pages}"
    );
    let (status, done) = home
        .call("POST", "/marketplace/items/anna.garden/update", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{done}");
    let pages = home.get("/pages").await;
    assert_eq!(pages.as_array().unwrap().len(), 1, "{pages}");
    assert_eq!(pages[0]["document"]["name"], "The garden");

    for id in ["anna.terrace", "bea.garden"] {
        let answer = home.install(id, "1.0.0").await;
        assert_eq!(code(&answer), (422, "item_refused"), "{id}: {}", answer.1);
    }
    assert_eq!(home.get("/pages").await.as_array().unwrap().len(), 1);

    // Shared as the browser made it: the file is laid out like a recipe's.
    let share = |body: Value| home.call("POST", "/marketplace/share", Some(body));
    let text = serde_json::from_str::<Value>(PAGE).unwrap().to_string();
    let (status, a) = share(json!({ "kind": "page", "document": text })).await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(
        (&a["refused"], &a["file"]["name"]),
        (&json!([]), &json!("garden.page.json")),
        "{a}"
    );
    let file = a["file"]["text"].as_str().unwrap();
    assert!(file.starts_with("{\n  \"") && file.ends_with("}\n"), "{file}");
    let address = a["open"]["address"].as_str().unwrap();
    assert!(decoded(address).contains("garden.page.json"), "{address}");
    // One that names a device is not, and says where; the form has no address then.
    let (status, a) = share(json!({ "kind": "page", "document": named })).await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(codes_of(&a), ["schema"], "{a}");
    assert!(a["refused"][0]["line"].as_i64().is_some_and(|l| l > 1), "{a}");
    for body in [
        json!({ "kind": "page" }),
        json!({ "kind": "page", "id": "garden" }),
        json!({ "kind": "page", "document": "{ no JSON" }),
    ] {
        let answer = share(body).await;
        assert_eq!(code(&answer), (422, "invalid"), "{}", answer.1);
        assert_eq!(answer.1["error"]["field"], "/document", "{}", answer.1);
    }

    let (status, _) = home.call("DELETE", "/marketplace/items/anna.garden", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(home.get("/pages").await, json!([]));
}

#[tokio::test]
async fn sharing_from_the_app() {
    let home = Home::start().await;
    let share = |body: Value| home.call("POST", "/marketplace/share", Some(body));
    let plug = built(
        "anna.plug",
        "device_descriptions",
        "1.0.0",
        &[(
            "plug.device.yaml",
            description("anna.test_plug", "A test plug").as_bytes(),
        )],
    );
    let recipe = built(
        "homesm.motion_light",
        "recipe",
        "1.0.0",
        &[("motion-light.recipe.json", RECIPE.as_bytes())],
    );
    let m = home
        .publish(&catalogue(
            now() - 60,
            vec![
                item(&home.shop, "community", &[&plug]),
                item(&home.shop, "official", &[&recipe]),
            ],
            json!([]),
        ))
        .await;
    assert_eq!(m["state"], "ready", "{m}");

    // A description of the person's own, checked with the module off: it
    // is started for the look and stopped again.
    let mine = include_str!("../../../contracts/share-cases/plug-ok.device.yaml");
    home.described_on().await;
    home.describe("new", mine).await;
    let (status, m) = home
        .call("PATCH", "/modules/described", Some(json!({ "enabled": false })))
        .await;
    assert_eq!(status, StatusCode::OK, "{m}");
    for _ in 0..400 {
        if !home.core.host.is_running("described") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(!home.core.host.is_running("described"), "the module stopped");
    let (status, a) = share(json!({ "kind": "device_description", "id": "acme.plug_one" })).await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(a["file"]["text"], mine);
    assert_eq!(a["file"]["name"], "acme.plug_one.device.yaml");
    assert_eq!(a["file"]["sha256"], sha256(mine.as_bytes()));
    assert_eq!((&a["refused"], &a["more"]), (&json!([]), &json!(false)), "{a}");
    assert_eq!(a["item"]["name"], "Acme Plug One");
    assert!(!home.core.host.is_running("described"), "the look is over");
    // Nothing is refused: the marketplace's form, filled in, which carries
    // the file byte for byte.
    let address = a["open"]["address"].as_str().unwrap();
    let query = address
        .strip_prefix("https://github.com/homesm/homesm-marketplace/issues/new?")
        .unwrap_or_else(|| panic!("{address}"));
    let parts: Vec<(&str, String)> = query
        .split('&')
        .map(|p| p.split_once('=').unwrap())
        .map(|(k, v)| (k, decoded(v)))
        .collect();
    assert_eq!(
        parts,
        [
            ("template", "share.yml".to_owned()),
            ("title", "Acme Plug One".to_owned()),
            ("file", "acme.plug_one.device.yaml".to_owned()),
            ("text", mine.to_owned()),
        ],
        "{address}"
    );
    assert_eq!(a["open"]["carries_text"], true);

    // What is not the person's own, or not there, or asked wrongly.
    for (body, want) in [
        (
            json!({ "kind": "device_description", "id": "tasmota.plug_with_energy_http" }),
            (409, "not_yours"),
        ),
        (
            json!({ "kind": "device_description", "id": "acme.nothing" }),
            (404, "not_found"),
        ),
        (
            json!({ "kind": "recipe", "id": "nothing_here" }),
            (404, "not_found"),
        ),
        (
            json!({ "kind": "recipe", "id": "r".repeat(101) }),
            (422, "invalid"),
        ),
        (
            json!({ "kind": "recipe", "id": "x", "github_login": "ann-example" }),
            (422, "invalid"),
        ),
        (
            json!({ "kind": "device_description", "id": "acme.plug_one", "marketplace": true }),
            (422, "invalid"),
        ),
    ] {
        let answer = share(body.clone()).await;
        assert_eq!(code(&answer), want, "{body}: {}", answer.1);
    }

    // A description an item installed is the marketplace's; changed in the
    // description editor it is the person's, with the id of the installed
    // item's still.
    let done = home.install("anna.plug", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{}", done.1);
    let answer = share(json!({ "kind": "device_description", "id": "anna.test_plug" })).await;
    assert_eq!(code(&answer), (409, "not_yours"), "{}", answer.1);
    home.describe(
        "own:anna.test_plug",
        &description("anna.test_plug", "A test plug, as I want it"),
    )
    .await;
    let (status, a) = share(json!({ "kind": "device_description", "id": "anna.test_plug" })).await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert!(codes_of(&a).contains(&"installed_item_id"), "{a}");
    let at = a["refused"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["code"] == "installed_item_id")
        .unwrap();
    assert_eq!(at["at"], "/id");
    let line = a["file"]["text"]
        .as_str()
        .unwrap()
        .lines()
        .nth(usize::try_from(at["line"].as_u64().unwrap()).unwrap() - 1)
        .unwrap();
    assert!(line.starts_with("id: anna.test_plug"), "{line}");

    // A recipe an item installed and nobody changed is the marketplace's;
    // changed, it is the home's own and is checked.
    let done = home.install("homesm.motion_light", "1.0.0").await;
    assert_eq!(done.0, StatusCode::OK, "{}", done.1);
    let answer = share(json!({ "kind": "recipe", "id": "motion_light" })).await;
    assert_eq!(code(&answer), (409, "not_yours"), "{}", answer.1);
    let mut changed: Value = serde_json::from_str(RECIPE).unwrap();
    changed["name"] = json!("My light with motion");
    let (status, saved) = home
        .call("PUT", "/automation/recipes/motion_light", Some(changed))
        .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, a) = share(json!({ "kind": "recipe", "id": "motion_light" })).await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(a["file"]["name"], "motion_light.json");
    assert_eq!(a["item"]["name"], "My light with motion");
    assert!(
        a["file"]["text"]
            .as_str()
            .unwrap()
            .starts_with("{\n  \"format\": 1,\n"),
        "{a}"
    );

    // A recipe of the home's own that names a person of the home: refused,
    // with nothing to open. Export gives the same file, by the same route.
    let person = include_str!("../../../contracts/share-cases/recipe-person.json");
    let (status, made) = home
        .call(
            "POST",
            "/automation/recipes",
            Some(serde_json::from_str(person).unwrap()),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let (status, a) = share(json!({ "kind": "recipe", "id": "tell_ann" })).await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(codes_of(&a), ["names_person"], "{a}");
    assert_eq!(a["refused"][0]["at"], "/rule/then/1/to");
    assert!(a.get("open").is_none(), "{a}");
    assert_eq!(a["file"]["text"], person);

    // The mark "from the marketplace" and the check for sharing are the
    // core's alone: a client's answer that carries either is refused.
    home.described_on().await;
    let (status, start) = home
        .call(
            "POST",
            "/modules/described/setup",
            Some(json!({ "flow": "describe" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{start}");
    let flow = start["flow_id"].as_str().unwrap().to_owned();
    for input in [
        json!({ "share": "acme.plug_one" }),
        json!({ "marketplace": true }),
    ] {
        let answer = home
            .call(
                "POST",
                &format!("/setup/{flow}/step"),
                Some(json!({ "input": input })),
            )
            .await;
        assert_eq!(code(&answer), (400, "bad_request"), "{input}: {}", answer.1);
    }

    // Administrators only.
    let (status, made, _) = ask(
        &home.core,
        Some(&home.cookie),
        "POST",
        "/people",
        Some(json!({ "name": "Ben", "user": "ben", "password": "another long password", "rights": { "home": "configure" } })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let (status, _, ben) = ask(
        &home.core,
        None,
        "POST",
        "/session/sign-in",
        Some(json!({ "user": "ben", "password": "another long password" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body, _) = ask(
        &home.core,
        ben.as_deref(),
        "POST",
        "/marketplace/share",
        Some(json!({ "kind": "recipe", "id": "tell_ann" })),
    )
    .await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (StatusCode::FORBIDDEN, &json!("forbidden"))
    );
}
