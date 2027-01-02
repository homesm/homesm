//! The module's internet radio: the device `radio` with one part per
//! station the home keeps, its set-up conversations `radio` (find a station
//! and keep it) and `radio_remove`, and the command `tune`. The directory's
//! answers are read in [`crate::radio`].

use std::time::Duration;

use homesm_base::{Cause, Data};
use homesm_modkit::Reply;
use homesm_protocol::{
    Availability, Choice, CommandParams, Device, Identifier, OpState, Operation, Part, PartCapability,
    Reading, RpcError, SetupStep, Step, code,
};
use serde_json::{Value, json};

use crate::radio::{self, Found, Query, Station};
use crate::{FlowState, Job, Module, Purpose, http, waiting};

/// A search may take this long, the directory's servers tried in turn.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(20);
/// A listen is asked for while a person or a rule waits to hear it.
const TUNE_TIMEOUT: Duration = Duration::from_secs(8);
/// What the device is called until the person names it.
const SUGGESTED_NAME: &str = "Radio";

impl Module {
    pub(crate) fn radio_device(&self) -> Device {
        Device::new(
            radio::DEVICE,
            vec![Identifier::new("vendor", format!("online:{}", radio::DEVICE))],
            Availability::Online,
            self.radio
                .stations
                .iter()
                .map(|s| {
                    let mut values = Vec::new();
                    if s.codec.is_some() {
                        values.push("codec");
                    }
                    if s.bitrate.is_some() {
                        values.push("bitrate");
                    }
                    Part::new(
                        s.part(),
                        vec![PartCapability::new(radio::CAPABILITY).with_values(&values)],
                    )
                    .label(s.name.clone())
                })
                .collect(),
        )
        .maker("radio-browser.info")
        .model("Internet radio")
        .kind("radio")
        .service(true)
        .suggested_name(self.names.get(radio::DEVICE).cloned())
        .description("Radio stations from radio-browser.info, a directory its community keeps.")
    }

    /// Sends a station's values: its address, format and bit rate.
    pub(crate) fn publish_station(&self, s: &Station, cause: Option<Cause>) {
        let part = s.part();
        let reading = |value: &str, data: Data, cause: Option<Cause>| {
            Reading::new(radio::DEVICE, part.clone(), radio::CAPABILITY, value, data).cause(cause)
        };
        self.notifier
            .reading(reading("url", Data::Text(s.url.clone()), cause));
        if let Some(c) = &s.codec {
            self.notifier
                .reading(reading("codec", Data::Text(c.clone()), None));
        }
        if let Some(b) = s.bitrate {
            self.notifier
                .reading(reading("bitrate", Data::Number(f64::from(b) * 1000.0), None));
        }
    }

    /// The device and every station's values, when there are stations.
    pub(crate) fn start_radio(&mut self) {
        if self.radio.stations.is_empty() {
            return;
        }
        self.notifier.device(self.radio_device());
        for s in &self.radio.stations {
            self.publish_station(s, None);
        }
    }

    pub(crate) fn save_radio(&self) {
        if self.radio_broken.is_some() {
            return;
        }
        if let Err(e) = radio::save(&self.dir, &self.radio) {
            tracing::warn!("writing {} failed: {e}", radio::FILE);
        }
    }

    /// `device.remove` of the radio: every station goes.
    pub(crate) fn remove_radio(&mut self) -> Result<(), RpcError> {
        if self.radio.stations.is_empty() {
            return Err(RpcError::new(code::UNKNOWN_DEVICE, "no device radio"));
        }
        self.radio.stations.clear();
        self.names.remove(radio::DEVICE);
        self.save_radio();
        self.notifier.removed(radio::DEVICE);
        self.report_health();
        tracing::info!("removed the radio and its stations");
        Ok(())
    }

    // ------------------------------------------------------------ tune

    /// `tune` on a station: checked at once, then the directory is asked.
    pub(crate) fn radio_command(&mut self, p: CommandParams, reply: Reply<()>) {
        let refuse = |c: i32, m: String| Err(RpcError::new(c, m));
        let answer = if p.device != radio::DEVICE || self.radio.stations.is_empty() {
            refuse(code::UNKNOWN_DEVICE, format!("no device {}", p.device))
        } else if p.capability != radio::CAPABILITY || p.command != "tune" {
            refuse(
                code::UNSUPPORTED_COMMAND,
                format!("a radio station has no command {}.{}", p.capability, p.command),
            )
        } else if !p.args.is_empty() {
            refuse(code::INVALID_ARGUMENTS, "tune takes no arguments".into())
        } else {
            match self.radio.stations.iter().find(|s| s.part() == p.part) {
                None => refuse(
                    code::UNKNOWN_DEVICE,
                    format!("the radio has no station {}", p.part),
                ),
                Some(s) => {
                    let mut get = http::Get::new(
                        format!("{}{}", self.urls.radio, radio::tune_path(&s.uuid)),
                        radio::TUNE_LIMIT,
                    );
                    get.spread = true;
                    get.timeout = TUNE_TIMEOUT.min(Duration::from_millis(p.deadline_ms.max(100)));
                    let job = Job {
                        purpose: Purpose::Tune {
                            op: p.op.clone(),
                            part: p.part.clone(),
                            cause: p.cause.clone(),
                        },
                        req: http::Request::from(&get),
                    };
                    if self.jobs.try_send(job).is_ok() {
                        Ok(())
                    } else {
                        refuse(code::BUSY, "the module is busy with other requests".into())
                    }
                }
            }
        };
        let _ = reply.send(answer);
    }

    pub(crate) fn on_tune(
        &mut self,
        op: &str,
        part: &str,
        cause: Cause,
        result: Result<http::Response, String>,
    ) {
        let kept = "the address it gave before stays";
        let outcome = match result {
            Err(e) => Err(format!("radio-browser.info cannot be reached: {e}; {kept}")),
            Ok(r) if r.status == 200 => {
                radio::parse_tune(&r.body).map_err(|e| format!("radio-browser.info: {e}; {kept}"))
            }
            Ok(r) if r.status == 404 => {
                Err(format!("radio-browser.info no longer lists this station; {kept}"))
            }
            Ok(r) => Err(format!("radio-browser.info answered HTTP {}; {kept}", r.status)),
        };
        let Some(i) = self.radio.stations.iter().position(|s| s.part() == part) else {
            // Removed while the directory was asked.
            self.notifier
                .operation(Operation::new(op, OpState::Failed).error("the station was removed"));
            return;
        };
        match outcome {
            Ok(url) => {
                let changed = self.radio.stations[i].url != url;
                if changed {
                    self.radio.stations[i].url = url;
                    self.save_radio();
                }
                let s = self.radio.stations[i].clone();
                self.publish_station(&s, Some(cause));
                self.notifier
                    .operation(Operation::new(op, OpState::Confirmed).evidence(if changed {
                    "radio-browser.info gave the stream's address, which has changed, and counted the listen"
                } else {
                    "radio-browser.info gave the stream's address and counted the listen"
                }));
            }
            Err(e) => {
                tracing::warn!("tuning {part}: {e}");
                // The protocol carries at most 300 characters of an error.
                let e: String = e.chars().take(300).collect();
                self.notifier
                    .operation(Operation::new(op, OpState::Failed).error(e));
            }
        }
    }

    // ------------------------------------------------------------ set-up

    /// The first step of `radio` or `radio_remove`.
    pub(crate) fn radio_setup_start(&mut self, flow: &str) -> SetupStep {
        let ended = |title: &str, text: String| {
            SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error(title, Some(text)),
            )
        };
        if let Some(why) = &self.radio_broken {
            return ended("The stations cannot be read", why.clone());
        }
        if flow == "radio_remove" {
            if self.radio.stations.is_empty() {
                return ended("No stations", "The home keeps no radio stations yet.".into());
            }
            let step = self.remove_choice();
            let flow_id = self.open(FlowState::RadioRemove);
            return SetupStep::new(flow_id, step);
        }
        if self.radio.stations.len() >= radio::MAX_STATIONS {
            return ended(
                "No more stations",
                format!(
                    "The home keeps at most {} radio stations: remove one first.",
                    radio::MAX_STATIONS
                ),
            );
        }
        let step = search_form(None, &Default::default());
        let flow_id = self.open(FlowState::RadioForm);
        SetupStep::new(flow_id, step)
    }

    fn remove_choice(&self) -> Step {
        Step::choice(
            "Which station?",
            Some("It is removed from the home's stations; rules that play it can no longer do so.".into()),
            self.radio
                .stations
                .iter()
                .map(|s| Choice::new(s.part(), s.name.clone()).text(s.url.clone()))
                .collect(),
        )
    }

    pub(crate) fn radio_setup_step(
        &mut self,
        flow_id: &str,
        state: FlowState,
        input: &serde_json::Map<String, Value>,
    ) -> Step {
        let choice = input.get("choice").and_then(Value::as_str).unwrap_or_default();
        match state {
            FlowState::RadioForm | FlowState::RadioAgain => {
                if matches!(state, FlowState::RadioAgain) {
                    self.set_flow(flow_id, FlowState::RadioForm);
                    return search_form(None, &Default::default());
                }
                let q = match Query::from_input(input) {
                    Ok(q) => q,
                    Err(note) => return search_form(Some(note), input),
                };
                let mut get = http::Get::new(format!("{}{}", self.urls.radio, q.path()), radio::SEARCH_LIMIT);
                get.spread = true;
                get.timeout = SEARCH_TIMEOUT;
                let job = Job {
                    purpose: Purpose::RadioSearch(flow_id.to_owned()),
                    req: http::Request::from(&get),
                };
                if self.jobs.try_send(job).is_err() {
                    return search_form(
                        Some("The module is busy with other requests; try again in a minute.".into()),
                        input,
                    );
                }
                self.set_flow(flow_id, FlowState::RadioSearching(input.clone()));
                searching()
            }
            FlowState::RadioSearching(_) => searching(),
            FlowState::RadioFound(found) => {
                if choice == "search" {
                    self.set_flow(flow_id, FlowState::RadioForm);
                    return search_form(None, &Default::default());
                }
                match found.iter().find(|f| f.station.uuid == choice) {
                    Some(f) => {
                        let step = self.keep(&f.station);
                        self.flows.remove(flow_id);
                        step
                    }
                    None => self.found_choice(&found),
                }
            }
            FlowState::RadioRemove => {
                let Some(i) = self.radio.stations.iter().position(|s| s.part() == choice) else {
                    return self.remove_choice();
                };
                self.flows.remove(flow_id);
                let s = self.radio.stations.remove(i);
                self.save_radio();
                if self.radio.stations.is_empty() {
                    self.names.remove(radio::DEVICE);
                    self.notifier.removed(radio::DEVICE);
                } else {
                    self.notifier.device(self.radio_device());
                }
                self.report_health();
                tracing::info!("removed the station {}", s.part());
                Step::done(
                    format!("{} removed", s.name),
                    Some(if self.radio.stations.is_empty() {
                        "It was the last station, so the radio is gone from the devices too.".into()
                    } else {
                        "It is no longer among the home's stations.".into()
                    }),
                )
            }
            _ => Step::error("This conversation has ended", None),
        }
    }

    /// Keeps a station the person chose.
    fn keep(&mut self, s: &Station) -> Step {
        if self.radio.stations.iter().any(|k| k.uuid == s.uuid) {
            return Step::done(
                format!("{} is kept already", s.name),
                Some("It is among the home's stations.".into()),
            );
        }
        if self.radio.stations.iter().any(|k| k.part() == s.part()) {
            return Step::error(
                "This station cannot be kept",
                Some("Another station the home keeps has an id too much like it.".into()),
            );
        }
        if self.radio.stations.len() >= radio::MAX_STATIONS {
            return Step::error(
                "No more stations",
                Some(format!(
                    "The home keeps at most {} radio stations: remove one first.",
                    radio::MAX_STATIONS
                )),
            );
        }
        if self.radio.stations.is_empty() {
            self.names.insert(radio::DEVICE.into(), SUGGESTED_NAME.into());
        }
        self.radio.stations.push(s.clone());
        self.save_radio();
        self.notifier.device(self.radio_device());
        self.publish_station(s, None);
        self.report_health();
        tracing::info!("kept the station {}", s.part());
        Step::done(
            format!("{} added", s.name),
            Some(
                "It is among the home's stations: play it from the page of a speaker or a media player."
                    .into(),
            ),
        )
    }

    fn found_choice(&self, found: &[Found]) -> Step {
        let mut choices: Vec<Choice> = found
            .iter()
            .map(|f| {
                let kept = self.radio.stations.iter().any(|k| k.uuid == f.station.uuid);
                Choice::new(f.station.uuid.clone(), f.station.name.clone()).text(
                    Some(if kept {
                        format!("{} · kept already", f.text)
                    } else {
                        f.text.clone()
                    })
                    .filter(|t| !t.is_empty()),
                )
            })
            .collect();
        choices.push(Choice::new("search", "Search again"));
        Step::choice(
            if found.len() == 1 {
                "1 station found".to_owned()
            } else {
                format!("{} stations found", found.len())
            },
            Some(
                "The ones listened to most come first. Choose one to keep it among the home's stations."
                    .into(),
            ),
            choices,
        )
    }

    pub(crate) fn on_radio_search(&mut self, flow_id: &str, result: Result<http::Response, String>) {
        let Some(FlowState::RadioSearching(input)) = self.flows.get(flow_id).map(|f| f.state.clone()) else {
            return;
        };
        let failed = |title: &str, text: String| (Step::error(title, Some(text)), FlowState::RadioAgain);
        let (step, state) = match result {
            Err(e) => failed(
                "radio-browser.info cannot be reached",
                format!("{e}. Check the internet connection and try again."),
            ),
            Ok(r) if r.status == 200 => match radio::parse_search(&r.body) {
                Ok(found) if found.is_empty() => (
                    search_form(
                        Some("No working station matches. Try fewer words, or another spelling.".into()),
                        &input,
                    ),
                    FlowState::RadioForm,
                ),
                Ok(found) => (self.found_choice(&found), FlowState::RadioFound(found)),
                Err(e) => failed("radio-browser.info answered strangely", format!("{e}.")),
            },
            Ok(r) => failed(
                "radio-browser.info answered with an error",
                format!("HTTP {}. Try again later.", r.status),
            ),
        };
        self.set_flow(flow_id, state);
        self.notifier
            .setup_updated(SetupStep::new(flow_id.to_owned(), step));
    }

    fn set_flow(&mut self, flow_id: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = state;
            f.at = tokio::time::Instant::now();
        }
    }
}

fn searching() -> Step {
    waiting(
        "Asking radio-browser.info",
        Some("The directory is searched for stations that play now.".into()),
    )
}

/// The search form; `values` are what was given, kept when it is shown again.
fn search_form(note: Option<String>, values: &serde_json::Map<String, Value>) -> Step {
    let given = |k: &str| {
        values
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    Step::form(
        "Find a radio station",
        Some(note.unwrap_or_else(|| {
            "radio-browser.info is a free directory of radio stations on the internet, kept by its community. Search by name, country, language or kind of music; the stations listened to most come first. It needs the internet.".into()
        })),
        json!({
            "type": "object",
            "order": ["name", "country", "language", "tag"],
            "properties": {
                "name": {"type": "string", "title": "Name", "maxLength": 100, "default": given("name"),
                         "description": "All or part of the station's name, such as Café."},
                "country": {"type": "string", "title": "Country", "maxLength": 2, "pattern": "^([A-Za-z]{2})?$",
                            "default": given("country"), "description": "Its two-letter code, such as IE, DE or GB."},
                "language": {"type": "string", "title": "Language", "maxLength": 40, "default": given("language"),
                             "description": "In English, such as english or german."},
                "tag": {"type": "string", "title": "Kind of music", "maxLength": 40, "default": given("tag"),
                        "description": "A tag the directory knows, such as jazz, news or classical."}
            }
        }),
    )
}
