//! The module's set-up conversations (module-protocol.md, "Calendars"):
//!
//! - `link_calendar`: an account's calendars, or a calendar's shared link.
//!   Google signs in on its own page with the authorization code and
//!   PKCE, the person pasting back the address the website's
//!   `/signed-in/` page shows, asking to read only; Microsoft with a code
//!   entered at Microsoft (the device flow), asking to read; iCloud and any
//!   CalDAV server with a user name and a password; a link by its address.
//! - `allow_writing`: Google's or Microsoft's second consent, to write, for
//!   one calendar's account. Its `done` comes once `calendar.state` says
//!   `granted`.
//! - `sign_in_again`: the account of one calendar signed in again; the next
//!   read sends no events.
//! - `own_app`: the household's own Google or Microsoft app, under More
//!   options, kept in the module's `private/`.

use homesm_base::time::now_ms;
use homesm_oauth::Secret;
use homesm_oauth::oauth::{App, DeviceAnswer, DeviceCode, Started, TokenError, Tokens};
use homesm_protocol::{
    AccountWrite, Choice, RpcError, SetupStartParams, SetupStep, SetupStepParams, Step, code,
};
use serde_json::{Map, Value, json};

use crate::store::{Account, Cal, Secrets};
use crate::{Done, Module, caldav, google, graph, link};

pub const LINK: &str = "link_calendar";
pub const WRITE: &str = "allow_writing";
pub const AGAIN: &str = "sign_in_again";
pub const OWN_APP: &str = "own_app";
/// Conversations open at once.
const MAX_FLOWS: usize = 8;
/// iCloud's CalDAV server.
pub const ICLOUD: &str = "https://caldav.icloud.com";

/// What a conversation is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Purpose {
    Link,
    /// The permission to write, for the account of this calendar.
    Write(String),
    /// A new sign-in for the account of this calendar.
    Again(String),
}

/// A calendar of an account, to choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pick {
    pub remote: String,
    pub name: String,
    pub writable: bool,
    pub own: bool,
    pub zone: Option<String>,
}

pub(crate) enum Flow {
    Provider,
    LinkForm(Purpose),
    Caldav {
        icloud: bool,
        purpose: Purpose,
    },
    Google {
        started: Started,
        client: google::Client,
        app: &'static str,
        purpose: Purpose,
    },
    /// Waiting for Microsoft's code or the person, or another task.
    Busy(Purpose),
    Choose {
        account: Box<Account>,
        picks: Vec<Pick>,
    },
    OwnAppKind,
    OwnApp {
        google: bool,
    },
}

/// What a conversation's task found.
pub(crate) enum FlowDone {
    /// Microsoft's code, to show the person.
    Code {
        flow: String,
        code: Result<DeviceCode, String>,
    },
    /// Signed in (or the link read): the account and its calendars.
    Signed {
        flow: String,
        purpose: Purpose,
        result: Result<Box<(Account, Vec<Pick>)>, String>,
    },
}

fn text(input: &Map<String, Value>, key: &str) -> String {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

fn waiting(title: &str, text: Option<String>) -> Step {
    Step::waiting(title, text)
}

fn error(title: &str, text: impl Into<String>) -> Step {
    Step::error(title, Some(text.into()))
}

fn new_account(provider: &str) -> Account {
    Account {
        id: format!("acc_{}", homesm_base::ids::random(10).to_ascii_lowercase()),
        provider: provider.to_owned(),
        app: None,
        client_id: None,
        user: None,
        base: None,
        write: AccountWrite::None,
        signed_in: true,
        own: Vec::new(),
        secrets: Secrets::default(),
    }
}

impl Module {
    fn flow_step(&self, id: &str, step: Step) -> Result<SetupStep, RpcError> {
        let _ = self;
        Ok(SetupStep::new(id, step))
    }

    pub(crate) fn setup_start(&mut self, p: SetupStartParams) -> Result<SetupStep, RpcError> {
        if self.flows.len() >= MAX_FLOWS {
            self.flows.clear();
            self.rooms.clear();
        }
        let id = format!("f_{}", homesm_base::ids::random(10).to_ascii_lowercase());
        let device = p.device_id().map(str::to_owned);
        let step = match p.flow.as_str() {
            LINK => {
                if let Some(r) = p.room {
                    self.rooms.insert(id.clone(), r);
                }
                self.flows.insert(id.clone(), Flow::Provider);
                self.provider_step()
            }
            OWN_APP => {
                self.flows.insert(id.clone(), Flow::OwnAppKind);
                Step::choice(
                    "Your own app",
                    Some("HomeSM signs in to Google and Microsoft with an app of its own. A household can use an app it registered itself instead; new sign-ins then use it, and each calendar keeps refreshing with the app it was signed in with.".into()),
                    vec![
                        Choice::new("google", "Use your own Google app").text("A client id and secret from your Google Cloud project"),
                        Choice::new("microsoft", "Use your own Microsoft app").text("A client id of a public client in Microsoft Entra"),
                    ],
                )
            }
            WRITE | AGAIN => {
                let Some(d) = device.filter(|d| self.cals.contains_key(d)) else {
                    return Err(RpcError::new(
                        code::UNKNOWN_DEVICE,
                        "the conversation needs one of the module's calendars",
                    ));
                };
                let purpose = if p.flow == WRITE {
                    Purpose::Write(d.clone())
                } else {
                    Purpose::Again(d.clone())
                };
                let provider = self
                    .cals
                    .get(&d)
                    .map(|l| self.provider_of(&l.cal))
                    .unwrap_or_default();
                match (provider.as_str(), &purpose) {
                    ("google", _) => self.google_start(&id, purpose),
                    ("microsoft", _) => self.microsoft_start(&id, purpose),
                    ("caldav" | "icloud", Purpose::Write(_)) => Step::done(
                        "Saving is allowed",
                        Some("This account's password lets HomeSM save. Choose Show and edit on the calendar's page.".into()),
                    ),
                    ("caldav" | "icloud", _) => {
                        self.flows.insert(id.clone(), Flow::Caldav { icloud: provider == "icloud", purpose });
                        self.caldav_form(provider == "icloud", None)
                    }
                    (_, Purpose::Write(_)) => Step::error("A link is read only", Some("HomeSM reads a calendar from its link and never writes to it.".into())),
                    _ => {
                        self.flows.insert(id.clone(), Flow::LinkForm(purpose));
                        self.link_form(None)
                    }
                }
            }
            other => {
                return Err(RpcError::new(
                    code::INVALID_ARGUMENTS,
                    format!("no set-up conversation {other}"),
                ));
            }
        };
        self.flow_step(&id, step)
    }

    fn provider_step(&self) -> Step {
        let mut choices = Vec::new();
        if self.own_google().is_some() || self.apps.google.is_some() {
            choices.push(Choice::new("google", "Google").text("Sign in at Google"));
        }
        if self.microsoft_app().is_some() {
            choices.push(
                Choice::new("microsoft", "Outlook (a Microsoft account)").text("A code entered at Microsoft"),
            );
        }
        choices.push(Choice::new("icloud", "iCloud").text("Your Apple Account and an app-specific password"));
        choices.push(
            Choice::new("caldav", "Another calendar server (CalDAV)")
                .text("Nextcloud, Fastmail, Synology, mailbox.org, Radicale and others"),
        );
        choices.push(Choice::new("link", "A link").text(
            "A calendar's shared iCalendar address: Outlook's published calendar, a school's, the bins'",
        ));
        Step::choice(
            "Link a calendar",
            Some("HomeSM reads every calendar it links, and writes into an account only once its owner allows it, when something is first saved there.".into()),
            choices,
        )
    }

    fn link_form(&self, note: Option<String>) -> Step {
        let _ = self;
        Step::form(
            "A calendar's link",
            Some(note.unwrap_or_else(|| "Paste the calendar's secret address in iCal format. Outlook: Settings › Calendar › Shared calendars › Publish a calendar, the ICS link. Google: the calendar's settings, Integrate calendar, Secret address in iCal format. HomeSM only reads it.".into())),
            json!({"type": "object", "required": ["url"], "order": ["url"], "properties": {
                "url": {"type": "string", "title": "Calendar's address", "format": "password", "minLength": 8, "maxLength": 2000,
                        "description": "Begins with https:// or webcal://. Whoever has it can read the calendar: it is kept only in this module's private folder, in no backup."}}}),
        )
    }

    fn caldav_form(&self, icloud: bool, note: Option<String>) -> Step {
        let _ = self;
        if icloud {
            return Step::form(
                "iCloud",
                Some(note.unwrap_or_else(|| "iCloud lets other programs read and write calendars with an app-specific password: at account.apple.com, Sign-In and Security › App-Specific Passwords, add one named HomeSM, and paste it here. Your Apple Account's own password never goes to HomeSM. Reminders are not read.".into())),
                json!({"type": "object", "required": ["user", "password"], "order": ["user", "password"], "properties": {
                    "user": {"type": "string", "title": "Apple Account (e-mail address)", "minLength": 3, "maxLength": 200},
                    "password": {"type": "string", "title": "App-specific password", "format": "password", "minLength": 8, "maxLength": 200}}}),
            );
        }
        Step::form(
            "A calendar server",
            Some(note.unwrap_or_else(|| "The server's address, or its CalDAV address (Nextcloud: https://cloud.example/remote.php/dav), with your user name and password, or an app password where the server has them.".into())),
            json!({"type": "object", "required": ["url", "user", "password"], "order": ["url", "user", "password"], "properties": {
                "url": {"type": "string", "title": "Server's address", "minLength": 8, "maxLength": 500},
                "user": {"type": "string", "title": "User name", "minLength": 1, "maxLength": 200},
                "password": {"type": "string", "title": "Password", "format": "password", "minLength": 1, "maxLength": 200}}}),
        )
    }

    /// The Google app a new sign-in uses: the household's own, else
    /// HomeSM's.
    fn google_app_now(&self) -> Option<(google::Client, &'static str)> {
        self.own_google()
            .map(|c| (c, "own"))
            .or_else(|| self.apps.google.clone().map(|c| (c, "built_in")))
    }

    fn google_start(&mut self, id: &str, purpose: Purpose) -> Step {
        let Some((client, app_kind)) = (match &purpose {
            Purpose::Link => self.google_app_now(),
            // A new consent for an account goes through the app it came from.
            Purpose::Write(d) | Purpose::Again(d) => self
                .cals
                .get(d)
                .and_then(|l| self.accounts.get(&l.cal.account))
                .and_then(|a| {
                    let c = self.google_client_for(a)?;
                    // Tokens of the old device client sign in again with the web client.
                    let device = self.apps.google_device.as_ref().is_some_and(|x| x.id == c.id);
                    if device {
                        self.google_app_now()
                    } else {
                        Some((
                            c,
                            if a.app.as_deref() == Some("own") {
                                "own"
                            } else {
                                "built_in"
                            },
                        ))
                    }
                }),
        }) else {
            return error(
                "No Google app",
                "This HomeSM has no Google app to sign in with. Add your own under More options, or link the calendar by its secret address.",
            );
        };
        let scopes: &[&str] = match purpose {
            Purpose::Write(_) => &[google::SCOPE_WRITE],
            _ => &[google::SCOPE_LIST, google::SCOPE_READ],
        };
        let app = google::app(&self.urls.google, &client, scopes);
        let started = app.start(google::AUTH_EXTRA);
        let url = started.url.clone();
        self.flows.insert(
            id.to_owned(),
            Flow::Google {
                started,
                client,
                app: app_kind,
                purpose: purpose.clone(),
            },
        );
        let what = match purpose {
            Purpose::Write(_) => "Google asks once more, for the permission to save events in this account.",
            _ => {
                "Sign in at Google. HomeSM asks to read your calendars; it asks again before it first saves anything there."
            }
        };
        Step::form(
            "Sign in at Google",
            Some(format!(
                "{what} When Google has signed you in, the page home-sm.com/signed-in/ shows an address: copy it and paste it here. That page sends nothing anywhere."
            )),
            json!({"type": "object", "required": ["answer"], "order": ["answer"], "properties": {
                "answer": {"type": "string", "title": "The address the page shows", "minLength": 10, "maxLength": 4000}}}),
        )
        .with_link(url, "Sign in at Google")
    }

    fn microsoft_start(&mut self, id: &str, purpose: Purpose) -> Step {
        let client = match &purpose {
            Purpose::Link => self.microsoft_app(),
            Purpose::Write(d) | Purpose::Again(d) => self
                .cals
                .get(d)
                .and_then(|l| self.accounts.get(&l.cal.account))
                .and_then(|a| a.client_id.clone())
                .or_else(|| self.microsoft_app()),
        };
        let Some(client) = client else {
            return error(
                "No Microsoft app",
                "This HomeSM has no Microsoft app to sign in with. Add your own under More options, or link the calendar by its published address.",
            );
        };
        let scopes = if matches!(purpose, Purpose::Write(_)) {
            graph::SCOPES_WRITE
        } else {
            graph::SCOPES_READ
        };
        let app = graph::app(&self.urls.graph, &client, scopes);
        self.flows.insert(id.to_owned(), Flow::Busy(purpose.clone()));
        let (http, tx, flow, urls) = (
            self.http.clone(),
            self.done.clone(),
            id.to_owned(),
            self.urls.graph.clone(),
        );
        let own_app = self
            .store
            .meta("own_microsoft_id")
            .ok()
            .flatten()
            .is_some_and(|o| o == client);
        let existing = match &purpose {
            Purpose::Write(d) | Purpose::Again(d) => self
                .cals
                .get(d)
                .and_then(|l| self.accounts.get(&l.cal.account))
                .cloned(),
            Purpose::Link => None,
        };
        tokio::spawn(async move {
            let code = app.device_start(&http).await.map_err(|e| e.to_string());
            let ok = code.clone();
            let _ = tx
                .send(Done::Flow(FlowDone::Code {
                    flow: flow.clone(),
                    code,
                }))
                .await;
            let Ok(code) = ok else { return };
            let result = microsoft_wait(&http, &app, &code, &urls, existing, own_app, &client).await;
            let _ = tx
                .send(Done::Flow(FlowDone::Signed {
                    flow,
                    purpose,
                    result: result.map(Box::new),
                }))
                .await;
        });
        waiting("Asking Microsoft for a code", None)
    }

    pub(crate) fn setup_step(&mut self, p: SetupStepParams) -> Result<SetupStep, RpcError> {
        let id = p.flow_id.clone();
        let Some(flow) = self.flows.remove(&id) else {
            return Err(RpcError::new(
                code::INVALID_ARGUMENTS,
                "no such set-up conversation; start again",
            ));
        };
        let input = p.input;
        let step = match flow {
            Flow::Provider => match text(&input, "choice").as_str() {
                "google" => self.google_start(&id, Purpose::Link),
                "microsoft" => self.microsoft_start(&id, Purpose::Link),
                "icloud" => {
                    self.flows.insert(
                        id.clone(),
                        Flow::Caldav {
                            icloud: true,
                            purpose: Purpose::Link,
                        },
                    );
                    self.caldav_form(true, None)
                }
                "caldav" => {
                    self.flows.insert(
                        id.clone(),
                        Flow::Caldav {
                            icloud: false,
                            purpose: Purpose::Link,
                        },
                    );
                    self.caldav_form(false, None)
                }
                "link" => {
                    self.flows.insert(id.clone(), Flow::LinkForm(Purpose::Link));
                    self.link_form(None)
                }
                _ => {
                    self.flows.insert(id.clone(), Flow::Provider);
                    self.provider_step()
                }
            },
            Flow::LinkForm(purpose) => {
                let url = text(&input, "url").replacen("webcal://", "https://", 1);
                if !(url.starts_with("https://") || url.starts_with("http://")) {
                    self.flows.insert(id.clone(), Flow::LinkForm(purpose));
                    self.link_form(Some(
                        "That is not an address beginning with https:// or webcal://.".into(),
                    ))
                } else {
                    self.flows.insert(id.clone(), Flow::Busy(purpose.clone()));
                    let (http, tx, flow) = (self.http.clone(), self.done.clone(), id.clone());
                    tokio::spawn(async move {
                        let result = match link::read(&http, &url, None, None).await {
                            Ok(_) => {
                                let mut a = new_account("link");
                                a.secrets.url = Some(Secret::new(url));
                                Ok((
                                    a,
                                    vec![Pick {
                                        remote: "link".into(),
                                        name: "Calendar".into(),
                                        writable: false,
                                        own: true,
                                        zone: None,
                                    }],
                                ))
                            }
                            Err(e) => Err(format!(
                                "HomeSM could not read the calendar at that address: {e}."
                            )),
                        };
                        let _ = tx
                            .send(Done::Flow(FlowDone::Signed {
                                flow,
                                purpose,
                                result: result.map(Box::new),
                            }))
                            .await;
                    });
                    waiting("Reading the calendar", None)
                }
            }
            Flow::Caldav { icloud, purpose } => {
                let url = if icloud {
                    ICLOUD.to_owned()
                } else {
                    text(&input, "url")
                };
                let (user, password) = (text(&input, "user"), text(&input, "password"));
                if !(url.starts_with("https://") || url.starts_with("http://"))
                    || user.is_empty()
                    || password.is_empty()
                {
                    self.flows.insert(id.clone(), Flow::Caldav { icloud, purpose });
                    self.caldav_form(
                        icloud,
                        Some("Fill in every field; the address begins with https://.".into()),
                    )
                } else {
                    self.flows.insert(id.clone(), Flow::Busy(purpose.clone()));
                    let (http, tx, flow) = (self.http.clone(), self.done.clone(), id.clone());
                    tokio::spawn(async move {
                        let auth = caldav::Auth {
                            user: user.clone(),
                            password: Secret::new(password.clone()),
                        };
                        let result = match caldav::discover(&http, &auth, &url).await {
                            Ok(found) => {
                                let mut a = new_account(if icloud { "icloud" } else { "caldav" });
                                a.user = Some(user);
                                a.base = Some(found.home.clone());
                                a.own = found.own.clone();
                                a.write = AccountWrite::Password;
                                a.secrets.password = Some(Secret::new(password));
                                let picks = found
                                    .calendars
                                    .into_iter()
                                    .map(|c| Pick {
                                        remote: c.href,
                                        name: c.name,
                                        writable: c.writable,
                                        own: true,
                                        zone: None,
                                    })
                                    .collect();
                                Ok((a, picks))
                            }
                            Err(caldav::Fail::SignIn) => {
                                Err("The server refused that user name and password.".into())
                            }
                            Err(caldav::Fail::Throttled(_)) => {
                                Err("The server asked HomeSM to wait. Try again in a few minutes.".into())
                            }
                            Err(caldav::Fail::Gone) => Err("No calendars were found at that address.".into()),
                            Err(caldav::Fail::Unreachable(e)) => {
                                Err(format!("HomeSM could not reach a calendar server there: {e}."))
                            }
                        };
                        let _ = tx
                            .send(Done::Flow(FlowDone::Signed {
                                flow,
                                purpose,
                                result: result.map(Box::new),
                            }))
                            .await;
                    });
                    waiting("Finding your calendars", None)
                }
            }
            Flow::Google {
                started,
                client,
                app,
                purpose,
            } => match homesm_oauth::oauth::read_answer(&text(&input, "answer"), &started.state, "Google") {
                Err(e) => {
                    self.flows.insert(
                        id.clone(),
                        Flow::Google {
                            started,
                            client,
                            app,
                            purpose,
                        },
                    );
                    return self.flow_step(&id, error("Not signed in", e));
                }
                Ok(code_) => {
                    self.flows.insert(id.clone(), Flow::Busy(purpose.clone()));
                    let scopes: &[&str] = &[];
                    let oauth = google::app(&self.urls.google, &client, scopes);
                    let (http, tx, flow, urls) = (
                        self.http.clone(),
                        self.done.clone(),
                        id.clone(),
                        self.urls.google.clone(),
                    );
                    let existing = match &purpose {
                        Purpose::Write(d) | Purpose::Again(d) => self
                            .cals
                            .get(d)
                            .and_then(|l| self.accounts.get(&l.cal.account))
                            .cloned(),
                        Purpose::Link => None,
                    };
                    tokio::spawn(async move {
                        let result = google_signed(
                            &http,
                            &oauth,
                            &code_,
                            &started.verifier,
                            &urls,
                            existing,
                            app,
                            &client,
                        )
                        .await;
                        let _ = tx
                            .send(Done::Flow(FlowDone::Signed {
                                flow,
                                purpose,
                                result: result.map(Box::new),
                            }))
                            .await;
                    });
                    waiting("Signing in", None)
                }
            },
            Flow::Busy(purpose) => {
                self.flows.insert(id.clone(), Flow::Busy(purpose));
                waiting("Still at it", None)
            }
            Flow::Choose { account, picks } => {
                let choice = text(&input, "choice");
                let chosen: Vec<Pick> = if choice == "all" {
                    picks.clone()
                } else {
                    picks.iter().filter(|p| p.remote == choice).cloned().collect()
                };
                if chosen.is_empty() {
                    let step = self.choose_step(&picks);
                    self.flows.insert(id.clone(), Flow::Choose { account, picks });
                    step
                } else {
                    self.link_chosen(&id, *account, chosen)
                }
            }
            Flow::OwnAppKind => {
                let google = text(&input, "choice") == "google";
                self.flows.insert(id.clone(), Flow::OwnApp { google });
                own_app_form(google)
            }
            Flow::OwnApp { google } => {
                let cid = text(&input, "client_id");
                let secret = text(&input, "client_secret");
                if cid.len() < 8 || (google && secret.len() < 8) {
                    self.flows.insert(id.clone(), Flow::OwnApp { google });
                    own_app_form(google)
                } else {
                    let kept = if google {
                        self.store
                            .set_meta("own_google_id", &cid)
                            .and_then(|()| self.store.set_meta("own_google_secret", &secret))
                    } else {
                        self.store.set_meta("own_microsoft_id", &cid)
                    };
                    match kept {
                        Ok(()) => Step::done(
                            "Your app is kept",
                            Some("New sign-ins use it. Calendars already linked keep the app they were signed in with.".into()),
                        ),
                        Err(e) => error("Not kept", e),
                    }
                }
            }
        };
        self.flow_step(&id, step)
    }

    fn choose_step(&self, picks: &[Pick]) -> Step {
        let _ = self;
        let mut choices = vec![Choice::new("all", "All of them")];
        for p in picks {
            choices.push(
                Choice::new(p.remote.clone(), p.name.clone()).text(Some(if p.writable {
                    "Can be changed".to_owned()
                } else {
                    "Read only".to_owned()
                })),
            );
        }
        Step::choice(
            "Which calendars?",
            Some("Each calendar you link shows in the Calendar tab and in rules.".into()),
            choices,
        )
    }

    fn link_chosen(&mut self, flow: &str, account: Account, chosen: Vec<Pick>) -> Step {
        let home = self.rooms.get(flow).copied().unwrap_or(crate::HOME_CALENDARS) as usize;
        let room = crate::MAX_CALENDARS.saturating_sub(self.cals.len()).min(home);
        if room == 0 {
            return error(
                "No room",
                format!("A home links at most {} calendars.", crate::HOME_CALENDARS),
            );
        }
        if let Err(e) = self.store.put_account(&account) {
            return error("Not linked", e);
        }
        let provider = account.provider.clone();
        self.accounts.insert(account.id.clone(), account.clone());
        let mut added = 0;
        for p in chosen.into_iter().take(room) {
            let cal = Cal {
                device: self.new_device(&provider),
                account: account.id.clone(),
                remote: p.remote,
                name: p.name,
                zone: p
                    .zone
                    .filter(|z| homesm_base::tz::TimeZone::named(z).is_some())
                    .unwrap_or_else(|| self.zone.clone()),
                every: 15,
                edit: false,
                own: p.own,
                writable: p.writable,
                ..Cal::default()
            };
            if self.add_calendar(cal, false, Some(flow.to_owned())).is_ok() {
                added += 1;
            }
        }
        self.rooms.remove(flow);
        Step::done(
            "Linked",
            Some(format!(
                "{added} calendar{} linked. It is read now and every 15 minutes.",
                if added == 1 { "" } else { "s" }
            )),
        )
    }

    pub(crate) fn flow_done(&mut self, f: FlowDone) {
        match f {
            FlowDone::Code { flow, code } => {
                let step = match code {
                    Ok(c) => {
                        let url = c.verification_uri.clone();
                        Step::waiting(
                            "Enter the code at Microsoft",
                            Some(format!(
                                "Open {url} and enter the code {}. Sign in with the account whose calendars HomeSM should read. This step moves on by itself.",
                                c.user_code
                            )),
                        )
                        .with_link(url, "Open Microsoft's page")
                    }
                    Err(e) => {
                        self.flows.remove(&flow);
                        error(
                            "Microsoft gave no code",
                            graph::refusal(&e).map(str::to_owned).unwrap_or(e),
                        )
                    }
                };
                self.n.setup_updated(SetupStep::new(flow, step));
            }
            FlowDone::Signed {
                flow,
                purpose,
                result,
            } => {
                if !self.flows.contains_key(&flow) {
                    return;
                }
                self.flows.remove(&flow);
                let step = match (result.map(|b| *b), purpose) {
                    (Err(e), _) => error("Not signed in", e),
                    (Ok((account, picks)), Purpose::Link) => {
                        if picks.len() == 1 && account.provider == "link" {
                            self.link_chosen(&flow, account, picks)
                        } else if picks.is_empty() {
                            error("No calendars", "The account has no calendars HomeSM can read.")
                        } else {
                            let step = self.choose_step(&picks);
                            self.flows.insert(
                                flow.clone(),
                                Flow::Choose {
                                    account: Box::new(account),
                                    picks,
                                },
                            );
                            step
                        }
                    }
                    (Ok((account, _)), Purpose::Write(device)) => {
                        if account.write != AccountWrite::Granted {
                            error(
                                "Not allowed",
                                "The account did not give the permission to save. Nothing was saved.",
                            )
                        } else {
                            self.signed_in_again(account, &device, false);
                            Step::done(
                                "Saving is allowed",
                                Some("HomeSM now saves changes in this account.".into()),
                            )
                        }
                    }
                    (Ok((account, _)), Purpose::Again(device)) => {
                        self.signed_in_again(account, &device, true);
                        let mut s =
                            Step::done("Signed in again", Some("The calendar is read again now.".into()));
                        s.device = Some(device);
                        s
                    }
                };
                self.n.setup_updated(SetupStep::new(flow, step));
            }
        }
    }

    /// An account signed in again, or given the permission to write: its
    /// new secrets kept, its calendars read soon (with no events after a
    /// new sign-in), and their state sent.
    fn signed_in_again(&mut self, account: Account, device: &str, quiet: bool) {
        let Some(id) = self.cals.get(device).map(|l| l.cal.account.clone()) else {
            return;
        };
        let mut a = account;
        a.id = id.clone();
        a.signed_in = true;
        let _ = self.store.put_account(&a);
        self.accounts.insert(id.clone(), a);
        self.access.remove(&id);
        // The writes that waited for the sign-in go at once.
        self.fresh = true;
        let devices: Vec<String> = self
            .cals
            .values()
            .filter(|l| l.cal.account == id)
            .map(|l| l.cal.device.clone())
            .collect();
        for d in devices {
            if let Some(l) = self.cals.get_mut(&d) {
                l.next_read = now_ms();
                l.quiet = l.quiet || quiet;
            }
            self.send_state(&d);
        }
    }
}

fn own_app_form(google: bool) -> Step {
    if google {
        return Step::form(
            "Your own Google app",
            Some("In the Google Cloud console: make a project, turn on the Google Calendar API, make an OAuth client of the type Web application with the redirect address https://home-sm.com/signed-in/, and add the scopes calendar.calendarlist.readonly, calendar.events.readonly and calendar.events. Paste its client id and secret here.".into()),
            json!({"type": "object", "required": ["client_id", "client_secret"], "order": ["client_id", "client_secret"], "properties": {
                "client_id": {"type": "string", "title": "Client id", "minLength": 8, "maxLength": 200},
                "client_secret": {"type": "string", "title": "Client secret", "format": "password", "minLength": 8, "maxLength": 200}}}),
        );
    }
    Step::form(
        "Your own Microsoft app",
        Some("In Microsoft Entra: register an app for accounts in any organisation and personal Microsoft accounts, turn on Allow public client flows, and add the delegated permissions Calendars.ReadWrite, offline_access and User.Read. Paste its application (client) id here.".into()),
        json!({"type": "object", "required": ["client_id"], "order": ["client_id"], "properties": {
            "client_id": {"type": "string", "title": "Application (client) id", "minLength": 8, "maxLength": 200}}}),
    )
}

/// Trades Google's code for tokens and lists the account's calendars.
#[allow(clippy::too_many_arguments)]
async fn google_signed(
    http: &homesm_modkit::https::Client,
    app: &App,
    code_: &str,
    verifier: &Secret,
    urls: &google::Urls,
    existing: Option<Account>,
    app_kind: &'static str,
    client: &google::Client,
) -> Result<(Account, Vec<Pick>), String> {
    let tokens: Tokens = app
        .exchange(http, code_, verifier)
        .await
        .map_err(|e| e.to_string())?;
    let mut a = existing.unwrap_or_else(|| new_account("google"));
    a.app = Some(app_kind.to_owned());
    a.client_id = Some(client.id.clone());
    a.secrets.client_secret = if app_kind == "own" {
        client.secret.clone()
    } else {
        None
    };
    if tokens.refresh.is_some() {
        a.secrets.refresh = tokens.refresh.clone();
    }
    a.write = if google::may_write(tokens.scope.as_deref()) {
        AccountWrite::Granted
    } else {
        AccountWrite::NotGranted
    };
    let r = http
        .send(&google::list_request(urls, tokens.access.expose()))
        .await
        .map_err(|e| format!("Google could not be reached: {e}"))?;
    if r.status != 200 {
        return Err(format!("Google did not list the calendars ({}).", r.status));
    }
    let picks = google::read_list(&r.json().unwrap_or(Value::Null))
        .into_iter()
        .map(|c| Pick {
            remote: c.id,
            name: c.name,
            writable: c.writable,
            own: c.own,
            zone: c.zone,
        })
        .collect();
    Ok((a, picks))
}

/// Waits for the person to enter Microsoft's code, then lists the
/// account's calendars.
async fn microsoft_wait(
    http: &homesm_modkit::https::Client,
    app: &App,
    code_: &DeviceCode,
    urls: &graph::Urls,
    existing: Option<Account>,
    own_app: bool,
    client: &str,
) -> Result<(Account, Vec<Pick>), String> {
    let mut interval = code_.interval_ms.max(1_000);
    let tokens = loop {
        if now_ms() > code_.expires_at {
            return Err("The code ran out before it was entered. Start again.".into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(interval as u64)).await;
        match app.device_ask(http, code_).await {
            Ok(DeviceAnswer::Done(t)) => break t,
            Ok(DeviceAnswer::Pending) => {}
            Ok(DeviceAnswer::SlowDown) => interval += 5_000,
            Ok(DeviceAnswer::Expired) => {
                return Err("The code ran out before it was entered. Start again.".into());
            }
            Ok(DeviceAnswer::Denied) => return Err("Microsoft says access was not allowed.".into()),
            Err(TokenError::Refused(e)) | Err(TokenError::Failed(e)) => {
                return Err(graph::refusal(&e).map(str::to_owned).unwrap_or(e));
            }
        }
    };
    let mut a = existing.unwrap_or_else(|| new_account("microsoft"));
    a.app = Some(if own_app { "own" } else { "built_in" }.to_owned());
    a.client_id = Some(client.to_owned());
    if tokens.refresh.is_some() {
        a.secrets.refresh = tokens.refresh.clone();
    }
    a.write = if graph::may_write(tokens.scope.as_deref()) {
        AccountWrite::Granted
    } else {
        AccountWrite::NotGranted
    };
    let access = tokens.access.expose().to_owned();
    let me = http
        .send(&graph::me_request(urls, &access))
        .await
        .map_err(|e| format!("Microsoft could not be reached: {e}"))?;
    if me.status != 200 {
        let body = String::from_utf8_lossy(&me.body).into_owned();
        return Err(graph::refusal(&body)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Microsoft answered {}.", me.status)));
    }
    a.own = graph::own_addresses(&me.json().unwrap_or(Value::Null));
    let r = http
        .send(&graph::list_request(urls, &access))
        .await
        .map_err(|e| format!("Microsoft could not be reached: {e}"))?;
    if r.status != 200 {
        let body = String::from_utf8_lossy(&r.body).into_owned();
        return Err(graph::refusal(&body)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Microsoft did not list the calendars ({}).", r.status)));
    }
    let picks = graph::read_list(&r.json().unwrap_or(Value::Null), &a.own)
        .into_iter()
        .map(|c| Pick {
            remote: c.id,
            name: c.name,
            writable: c.writable,
            own: c.own,
            zone: None,
        })
        .collect();
    Ok((a, picks))
}
