//! The set-up conversations:
//!
//! - `add`: a console's address and a local account's user name and
//!   password, and how long a followed phone may go unseen; the module signs
//!   in, accepting and keeping the certificate the console shows, finds its
//!   site, its name and whether it runs Protect, and adds it (or gives one
//!   already here its new login).
//! - `follow`: the console (when there are several), then one of the
//!   clients it knows, connected ones first; it becomes a phone whose
//!   presence is the console's.
//! - `forget`: one of the consoles; its devices leave HomeSM, the console
//!   stays as it is.

use std::time::Duration;

use homesm_base::time::format_rfc3339;
use homesm_protocol::{Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::console::ToConsole;
use crate::network::{self, Known};
use crate::session::{self, Probed};
use crate::store::{Console, Followed, Login};
use crate::{AWAY_AFTER, MAX_CONSOLES, MAX_FOLLOWED, Module};

/// Open conversations, at most; and how long one lasts.
const MAX_FLOWS: usize = 8;
const FLOW_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_ADDRESS: usize = 259;
const MAX_USER: usize = 64;
const MAX_PASSWORD: usize = 128;
/// The longest a console has to list its clients.
const LISTING: Duration = Duration::from_secs(20);
/// The hold a person may choose, in minutes.
const AWAY_MIN: u64 = 1;
const AWAY_MAX: u64 = 30;

pub enum Event {
    Probed {
        flow: String,
        result: Box<Result<Added, String>>,
    },
    Listed {
        flow: String,
        console: String,
        result: Result<Vec<Known>, String>,
    },
}

/// A console that answered, ready to be added.
pub struct Added {
    host: String,
    port: u16,
    login: Login,
    away_after_s: u64,
    probed: Probed,
}

#[derive(Debug, Clone)]
enum FlowState {
    Address,
    Probing,
    /// Which console to follow a client of.
    PickConsole(Vec<String>),
    Listing,
    Clients(String, Vec<Known>),
    /// Which console to forget.
    Forget(Vec<String>),
    Ended(Step),
}

pub struct Flow {
    at: Instant,
    state: FlowState,
}

fn picked(input: &Map<String, Value>) -> Option<String> {
    ["choice", "id", "value"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str).map(str::to_owned))
}

fn failed(title: &str, text: String) -> Step {
    Step::error(title, Some(text))
}

fn address_step(text: Option<String>) -> Step {
    Step::form(
        "The UniFi console",
        Some(text.unwrap_or_else(|| {
            "Its address, and a local account you made on it for HomeSM: in UniFi OS, Admins & Users › \
             Create New, with Restrict to Local Access Only, the Network application's Site Admin role and \
             Protect's View Only or Full Management. An account with two-step sign-in cannot be used. \
             The user name and password are kept only in this module's files."
                .into()
        })),
        json!({
            "type": "object",
            "required": ["address", "user", "password"],
            "order": ["address", "user", "password", "away_minutes"],
            "properties": {
                "address": {
                    "type": "string", "title": "Address", "minLength": 1, "maxLength": MAX_ADDRESS,
                    "description": "Such as 192.168.1.1; with :8443 for a Network application of its own"
                },
                "user": {"type": "string", "title": "User name", "minLength": 1, "maxLength": MAX_USER},
                "password": {"type": "string", "title": "Password", "format": "password", "maxLength": MAX_PASSWORD},
                "away_minutes": {
                    "type": "integer", "title": "Away after", "minimum": AWAY_MIN, "maximum": AWAY_MAX,
                    "default": AWAY_AFTER.as_secs() / 60,
                    "description": "Minutes a followed phone may go unseen on the network before it counts as away"
                }
            }
        }),
    )
}

impl Module {
    fn open(&mut self, state: FlowState) -> String {
        self.flows.retain(|_, f| f.at.elapsed() < FLOW_TTL);
        if self.flows.len() >= MAX_FLOWS
            && let Some(oldest) = self
                .flows
                .iter()
                .min_by_key(|(_, f)| f.at)
                .map(|(k, _)| k.clone())
        {
            self.flows.remove(&oldest);
        }
        let id = format!("f_{}", homesm_base::ids::random(10));
        self.flows.insert(
            id.clone(),
            Flow {
                at: Instant::now(),
                state,
            },
        );
        id
    }

    fn set_state(&mut self, flow_id: &str, state: FlowState) {
        if let Some(f) = self.flows.get_mut(flow_id) {
            f.state = state;
            f.at = Instant::now();
        }
    }

    fn console_title(&self, id: &str) -> String {
        self.store
            .consoles
            .iter()
            .find(|c| c.id == id)
            .map(|c| {
                if c.name.is_empty() {
                    format!("The UniFi console at {}", c.host)
                } else {
                    c.name.clone()
                }
            })
            .unwrap_or_else(|| "The console".into())
    }

    fn consoles_step(&self, title: &str, ids: &[String]) -> Step {
        let choices = ids
            .iter()
            .filter_map(|id| self.store.consoles.iter().find(|c| &c.id == id))
            .map(|c| {
                let title = if c.name.is_empty() {
                    c.host.clone()
                } else {
                    c.name.clone()
                };
                Choice::new(c.id.clone(), title).text(format!("{}:{}", c.host, c.port))
            })
            .collect();
        Step::choice(title, None, choices)
    }

    pub(crate) fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if let Some(why) = &self.broken {
            return Ok(SetupStep::new(
                format!("f_{}", homesm_base::ids::random(10)),
                Step::error("The list of consoles cannot be read", Some(why.clone())),
            ));
        }
        let ids: Vec<String> = self.store.consoles.iter().map(|c| c.id.clone()).collect();
        match p.flow.as_str() {
            "add" => {
                let flow = self.open(FlowState::Address);
                Ok(SetupStep::new(flow, address_step(None)))
            }
            "follow" => match ids.len() {
                0 => Ok(SetupStep::new(
                    format!("f_{}", homesm_base::ids::random(10)),
                    failed(
                        "No UniFi console yet",
                        "Add the UniFi console first; then follow the phones it sees.".into(),
                    ),
                )),
                1 => {
                    let flow = self.open(FlowState::Probing);
                    let step = self.list(&flow, ids[0].clone());
                    Ok(SetupStep::new(flow, step))
                }
                _ => {
                    let step = self.consoles_step("Which console sees the phone?", &ids);
                    let flow = self.open(FlowState::PickConsole(ids));
                    Ok(SetupStep::new(flow, step))
                }
            },
            "forget" => {
                if ids.is_empty() {
                    return Ok(SetupStep::new(
                        format!("f_{}", homesm_base::ids::random(10)),
                        Step::done("No UniFi console is added", None),
                    ));
                }
                let step = self.consoles_step("Which console to forget?", &ids);
                let flow = self.open(FlowState::Forget(ids));
                Ok(SetupStep::new(flow, step))
            }
            other => Err(RpcError::new(
                code::INVALID_PARAMS,
                format!("no set-up flow {other}: add, follow, forget"),
            )),
        }
    }

    /// Asks a console for its clients; the list follows as an event.
    fn list(&mut self, flow: &str, console: String) -> Step {
        let title = self.console_title(&console);
        let Some(h) = self.consoles.get(&console) else {
            let step = failed(
                "The console cannot be asked",
                format!("{title} has no login; add it again."),
            );
            self.set_state(flow, FlowState::Ended(step.clone()));
            return step;
        };
        let (tx, rx) = oneshot::channel();
        if h.tx.try_send(ToConsole::Clients(tx)).is_err() {
            let step = failed("The console is busy", "Try again in a moment.".into());
            self.set_state(flow, FlowState::Ended(step.clone()));
            return step;
        }
        self.set_state(flow, FlowState::Listing);
        let events = self.events_tx.clone();
        let f = flow.to_owned();
        tokio::spawn(async move {
            let result = match tokio::time::timeout(LISTING, rx).await {
                Ok(Ok(r)) => r,
                Ok(Err(_)) => Err("The console's task stopped.".into()),
                Err(_) => Err("The console did not list its clients in time.".into()),
            };
            let _ = events
                .send(Event::Listed {
                    flow: f,
                    console,
                    result,
                })
                .await;
        });
        Step::progress(
            "Asking the console",
            Some(format!("{title} lists the clients it knows.")),
            0.0,
        )
    }

    fn clients_step(&self, console: &str, known: &[Known]) -> Step {
        let c = self.store.consoles.iter().find(|c| c.id == console);
        let followed: Vec<String> = c
            .map(|c| c.followed.iter().map(|f| f.mac.clone()).collect())
            .unwrap_or_default();
        let choices: Vec<Choice> = known
            .iter()
            .filter(|k| !followed.contains(&k.mac))
            .map(|k| {
                let when = if k.connected {
                    "connected now".to_owned()
                } else {
                    k.last_seen_ms.map_or("not seen lately".to_owned(), |ms| {
                        format!("last seen {}", format_rfc3339(ms))
                    })
                };
                Choice::new(k.mac.clone(), k.name.clone()).text(format!("{}, {when}", k.mac))
            })
            .collect();
        if choices.is_empty() {
            return Step::done(
                "Nothing more to follow",
                Some("The console knows no client that is not followed already.".into()),
            );
        }
        Step::choice(
            "Which phone?",
            Some(
                "A phone is followed by its Wi-Fi address; on an iPhone, keep Private Wi-Fi Address set to Fixed for \
                 this network, not Rotating."
                    .into(),
            ),
            choices,
        )
    }

    pub(crate) async fn setup_step(&mut self, p: SetupStepParams) -> SetupStep {
        let flow_id = p.flow_id.clone();
        let Some(flow) = self.flows.get(&flow_id) else {
            return SetupStep::new(
                flow_id,
                Step::error(
                    "This conversation has ended",
                    Some("Start it again from the module's page.".into()),
                ),
            );
        };
        let step = match flow.state.clone() {
            FlowState::Ended(step) => step,
            FlowState::Probing => Step::progress("Connecting", Some("Still signing in.".into()), 0.0),
            FlowState::Listing => Step::progress("Asking the console", Some("Still listing.".into()), 0.0),
            FlowState::Address => self.address(&flow_id, &p.input),
            FlowState::PickConsole(ids) => match picked(&p.input).filter(|c| ids.contains(c)) {
                Some(c) => self.list(&flow_id, c),
                None => self.consoles_step("Which console sees the phone?", &ids),
            },
            FlowState::Clients(console, known) => match picked(&p.input).and_then(|m| {
                let m = network::mac(&m)?;
                known.iter().find(|k| k.mac == m).cloned()
            }) {
                Some(k) => {
                    let step = self.follow(&console, &k);
                    self.set_state(&flow_id, FlowState::Ended(step.clone()));
                    step
                }
                None => self.clients_step(&console, &known),
            },
            FlowState::Forget(ids) => match picked(&p.input).filter(|c| ids.contains(c)) {
                Some(c) => {
                    let step = self.forget(&c).await;
                    self.set_state(&flow_id, FlowState::Ended(step.clone()));
                    step
                }
                None => self.consoles_step("Which console to forget?", &ids),
            },
        };
        SetupStep::new(flow_id, step)
    }

    fn address(&mut self, flow_id: &str, input: &Map<String, Value>) -> Step {
        let text = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or_default();
        let Some((host, port)) = homesm_modkit::local::parse_host(text("address"), 443) else {
            return address_step(Some("An address such as 192.168.1.1 is needed.".into()));
        };
        let user = text("user").trim();
        let password = text("password");
        if user.is_empty() || user.chars().count() > MAX_USER {
            return address_step(Some(format!(
                "A user name of 1 to {MAX_USER} characters is needed."
            )));
        }
        if password.is_empty() || password.chars().count() > MAX_PASSWORD {
            return address_step(Some(format!(
                "A password of 1 to {MAX_PASSWORD} characters is needed."
            )));
        }
        let minutes = input
            .get("away_minutes")
            .and_then(Value::as_u64)
            .unwrap_or(AWAY_AFTER.as_secs() / 60)
            .clamp(AWAY_MIN, AWAY_MAX);
        let login = Login {
            user: user.to_owned(),
            password: password.to_owned(),
        };
        self.set_state(flow_id, FlowState::Probing);
        let events = self.events_tx.clone();
        let flow = flow_id.to_owned();
        let shown = format!("{host}:{port}");
        tokio::spawn(async move {
            let result = session::probe(&host, port, login.clone())
                .await
                .map(|probed| Added {
                    host,
                    port,
                    login,
                    away_after_s: minutes * 60,
                    probed,
                })
                .map_err(|e| e.to_string());
            let _ = events
                .send(Event::Probed {
                    flow,
                    result: Box::new(result),
                })
                .await;
        });
        Step::progress(
            "Connecting",
            Some(format!("Signing in to the console at {shown}.")),
            0.0,
        )
    }

    pub(crate) async fn event(&mut self, e: Event) {
        let (flow, step) = match e {
            Event::Probed { flow, result } => {
                if !self
                    .flows
                    .get(&flow)
                    .is_some_and(|f| matches!(f.state, FlowState::Probing))
                {
                    return;
                }
                let step = match *result {
                    Ok(a) => self.add(a).await,
                    Err(why) => failed("The console was not added", why),
                };
                self.set_state(&flow, FlowState::Ended(step.clone()));
                (flow, step)
            }
            Event::Listed {
                flow,
                console,
                result,
            } => {
                if !self
                    .flows
                    .get(&flow)
                    .is_some_and(|f| matches!(f.state, FlowState::Listing))
                {
                    return;
                }
                match result {
                    Ok(known) => {
                        let step = self.clients_step(&console, &known);
                        let state = if matches!(step.kind, homesm_protocol::StepKind::Choice) {
                            FlowState::Clients(console, known)
                        } else {
                            FlowState::Ended(step.clone())
                        };
                        self.set_state(&flow, state);
                        (flow, step)
                    }
                    Err(why) => {
                        let step = failed("The console did not list its clients", why);
                        self.set_state(&flow, FlowState::Ended(step.clone()));
                        (flow, step)
                    }
                }
            }
        };
        self.notifier.setup_updated(SetupStep::new(flow, step));
    }

    /// Adds a console, or gives one already here (the same address, or the
    /// same certificate) its new login.
    async fn add(&mut self, a: Added) -> Step {
        let name = if a.probed.name.is_empty() {
            format!("the UniFi console at {}", a.host)
        } else {
            a.probed.name.clone()
        };
        let at = self
            .store
            .consoles
            .iter()
            .position(|c| (c.host == a.host && c.port == a.port) || c.pin == a.probed.pin);
        if at.is_none() && self.store.consoles.len() >= MAX_CONSOLES {
            return failed(
                "The console was not added",
                format!("This module serves at most {MAX_CONSOLES} consoles."),
            );
        }
        let id = match at {
            Some(i) => self.store.consoles[i].id.clone(),
            None => format!("c{}", homesm_base::ids::random(10)),
        };
        let (followed, known) = match at {
            Some(i) => (
                self.store.consoles[i].followed.clone(),
                self.store.consoles[i].known.clone(),
            ),
            None => (Vec::new(), Vec::new()),
        };
        let c = Console {
            id: id.clone(),
            host: a.host.clone(),
            port: a.port,
            os: a.probed.session.os(),
            pin: a.probed.pin.clone(),
            site: a.probed.site.clone(),
            name: a.probed.name.clone(),
            protect: a.probed.protect,
            away_after_s: a.away_after_s,
            followed,
            removed: Vec::new(),
            known,
        };
        self.stop(&id).await;
        match at {
            Some(i) => self.store.consoles[i] = c.clone(),
            None => self.store.consoles.push(c.clone()),
        }
        self.secrets.logins.insert(id.clone(), a.login.clone());
        self.problems.remove(&id);
        self.untrusted.remove(&id);
        self.save();
        self.save_secrets();
        self.spawn(&c);
        self.report_health();
        tracing::info!("added console {id} at {}:{}", c.host, c.port);
        let what = if c.protect {
            "its access points, switches and gateways, and Protect's cameras, doorbells, lights and sensors"
        } else {
            "its access points, switches and gateways"
        };
        let title = if at.is_some() {
            format!("{name} is already here")
        } else {
            format!("Added {name}")
        };
        Step::done(
            title,
            Some(format!(
                "Signed in as {} over TLS, its certificate kept; {what} follow as the console reports them. \
                 To tell who is home by a phone, follow it with \"Follow a phone on UniFi\".",
                a.login.user
            )),
        )
    }

    fn follow(&mut self, console: &str, k: &Known) -> Step {
        let Some(c) = self.store.consoles.iter_mut().find(|c| c.id == console) else {
            return failed(
                "The phone was not followed",
                "The console was forgotten meanwhile.".into(),
            );
        };
        if c.followed.len() >= MAX_FOLLOWED {
            return failed(
                "The phone was not followed",
                format!("A console follows at most {MAX_FOLLOWED} clients."),
            );
        }
        c.followed.push(Followed {
            mac: k.mac.clone(),
            name: k.name.clone(),
        });
        let list = c.followed.clone();
        let minutes = c.away_after_s.div_ceil(60);
        self.save();
        if let Some(h) = self.consoles.get(console) {
            let _ = h.tx.try_send(ToConsole::Followed(list));
        }
        Step::done(
            format!("Following {}", k.name),
            Some(format!(
                "It is present while the console lists it connected, and away {minutes} minutes after it was last \
                 seen. Link it to a person on their page."
            )),
        )
    }

    async fn forget(&mut self, console: &str) -> Step {
        let title = self.console_title(console);
        self.stop(console).await;
        let Some(i) = self.store.consoles.iter().position(|c| c.id == console) else {
            return Step::done(format!("{title} is forgotten"), None);
        };
        let c = self.store.consoles.remove(i);
        for d in &c.known {
            self.notifier.removed(&d.device);
        }
        for f in &c.followed {
            self.notifier.removed(&network::client_id(&f.mac));
        }
        self.secrets.logins.remove(console);
        self.problems.remove(console);
        self.untrusted.remove(console);
        self.save();
        self.save_secrets();
        self.report_health();
        Step::done(
            format!("Forgot {title}"),
            Some("Its devices left HomeSM; the console itself is as it was.".into()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_form_asks_for_a_local_account() {
        let s = address_step(None);
        let form = s.form.unwrap();
        assert_eq!(form["required"], json!(["address", "user", "password"]));
        assert_eq!(form["properties"]["password"]["format"], "password");
        assert_eq!(form["properties"]["away_minutes"]["default"], 5);
    }

    #[test]
    fn a_choice_is_read() {
        let mut m = Map::new();
        m.insert("choice".into(), json!("cabc"));
        assert_eq!(picked(&m).as_deref(), Some("cabc"));
    }
}
