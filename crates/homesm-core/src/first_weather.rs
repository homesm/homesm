//! The weather a new home starts with (docs/running.md, "The first visit").
//! When the first run gives the home's place and asks for the weather, the
//! core turns the online services module on and adds a weather forecast from
//! MET Norway for that place, as a person would under "Add a device", so the
//! home's first screen shows the weather. A failure leaves the home as it is:
//! the weather can be added by hand later.

use std::sync::Arc;
use std::time::Duration;

use homesm_protocol::method;
use serde_json::json;

use crate::core::{Core, lock};

/// The module with the weather (docs/modules/online.md).
const MODULE: &str = "online";
/// How long the module may take to start.
const START_WAIT: Duration = Duration::from_secs(60);

/// What the first run asks of the weather.
pub struct FirstWeather {
    /// The first administrator, who turns the module on and adds the device.
    pub person: String,
    pub home: String,
    pub latitude: f64,
    pub longitude: f64,
    pub time_zone: String,
    pub language: Option<String>,
    /// The device's name, in the person's language.
    pub name: String,
}

/// Adds the weather in the background; the first run does not wait for it.
pub fn add(core: &Arc<Core>, w: FirstWeather) {
    if core.is_safe_mode() {
        return;
    }
    let core = core.clone();
    tokio::spawn(async move {
        match run(&core, &w).await {
            Ok(()) => tracing::info!("the first run added the weather"),
            Err(e) => tracing::warn!("the first run could not add the weather: {e}"),
        }
    });
}

async fn run(core: &Arc<Core>, w: &FirstWeather) -> Result<(), String> {
    if lock(&core.host.mods).get(MODULE).is_none() {
        return Err(format!("this program has no module {MODULE}"));
    }
    crate::api::turn_module(core, MODULE, true, &w.person)
        .await
        .map_err(|e| e.message)?;
    let since = tokio::time::Instant::now();
    while !core.host.is_running(MODULE) {
        if since.elapsed() > START_WAIT {
            return Err(format!("the module {MODULE} did not start"));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let mut params = json!({ "flow": "weather" });
    if let Some(l) = &w.language {
        params["language"] = json!(l);
    }
    let step = core
        .host
        .setup_call(MODULE, method::SETUP_START, params)
        .await
        .map_err(|e| e.message)?;
    let flow = step["flow_id"]
        .as_str()
        .ok_or("the module began no conversation")?
        .to_owned();
    // What the conversation adds is the first home's, added by its first
    // administrator, as when a person adds it.
    core.host.remember_flow(&flow, MODULE, Some(&w.person));
    lock(&core.adding).flow(MODULE, &flow, &w.home, homesm_base::time::now_ms(), Some(false));
    let input = json!({
        "name": w.name,
        "location": format!("{:.4}, {:.4}", w.latitude, w.longitude),
        "time_zone": w.time_zone,
    });
    let done = core
        .host
        .setup_call(
            MODULE,
            method::SETUP_STEP,
            json!({ "flow_id": flow, "input": input }),
        )
        .await
        .map_err(|e| e.message)?;
    // The answer is `{flow_id, step}` (module-protocol.md, "Set-up").
    let step = &done["step"];
    match step["kind"].as_str() {
        Some("done") => Ok(()),
        _ => Err(step["text"]
            .as_str()
            .or(step["title"].as_str())
            .unwrap_or("the module did not add it")
            .to_owned()),
    }
}
