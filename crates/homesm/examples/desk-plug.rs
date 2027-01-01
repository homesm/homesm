//! Desk plug: the app of the marketplace's tests (docs/contracts/apps.md), a
//! small module as an author writes one with the module kit. The tests of
//! `tests/apps.rs` and `tools/marketplace-run` put it into an app's file,
//! list it, install it and use it.
//!
//! Its plug is a server on the home network: `GET /state` answers
//! `{ "id", "name", "on", "power" }`, and `POST /state` takes `{ "on" }`. A
//! person adds it by its address. The addresses are kept in `state.json`.

#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use homesm_base::{Cause, Data};
use homesm_modkit::{Args, Notifier, Request};
use homesm_protocol::{
    Availability, CommandParams, Device, Health, Identifier, ModuleInfo, OpState, Operation, Part,
    PartCapability, Reading, RpcError, SetupFlow, SetupStep, SetupStepParams, Step, code, connects, offer,
    purpose,
};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PLUGS: usize = 32;
const ANSWER: Duration = Duration::from_secs(5);

/// What a plug says of itself.
#[derive(Deserialize)]
struct State {
    id: String,
    on: bool,
    power: f64,
}

/// Asks the plug at `address` for its state, or sets it first.
async fn ask(address: &str, on: Option<bool>) -> Result<State, String> {
    let body = on.map(|on| json!({ "on": on }).to_string()).unwrap_or_default();
    let method = if on.is_some() { "POST" } else { "GET" };
    let request = format!(
        "{method} /state HTTP/1.0\r\nHost: {address}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let talk = async {
        let mut plug = tokio::net::TcpStream::connect(address).await?;
        plug.write_all(request.as_bytes()).await?;
        let mut answer = Vec::new();
        plug.take(16 * 1024).read_to_end(&mut answer).await?;
        std::io::Result::Ok(answer)
    };
    let answer = tokio::time::timeout(ANSWER, talk)
        .await
        .map_err(|_| format!("the plug at {address} does not answer"))?
        .map_err(|e| format!("the plug at {address} cannot be reached: {e}"))?;
    let text = String::from_utf8_lossy(&answer);
    let body = text.split_once("\r\n\r\n").map_or("", |(_, body)| body);
    serde_json::from_str(body).map_err(|_| format!("there is no Desk plug at {address}"))
}

struct Module {
    dir: PathBuf,
    notifier: Notifier,
    /// The addresses of the plugs, by their id.
    plugs: BTreeMap<String, String>,
}

impl Module {
    /// Reports what a plug says, and why it changed.
    fn report(&self, state: &State, cause: Option<Cause>) {
        let on = Reading::new(&state.id, "main", "onoff", "on", Data::Bool(state.on));
        self.notifier.reading(on.cause(cause));
        self.notifier.value(
            &state.id,
            "main",
            "power_measurement",
            "power",
            Data::Number(state.power),
        );
    }

    fn device(&self, id: &str, there: Availability) {
        let capabilities = vec![
            PartCapability::new("onoff"),
            PartCapability::new("power_measurement"),
        ];
        self.notifier.device(
            Device::new(
                id,
                vec![Identifier::new("vendor", format!("desk_plug:{id}"))],
                there,
                vec![Part::new("main", capabilities)],
            )
            .maker("Desk")
            .model("Desk plug")
            .kind("plug"),
        );
    }

    /// The plugs of the last run, as they are now.
    async fn start(&self) {
        for (id, address) in &self.plugs {
            match ask(address, None).await {
                Ok(state) => {
                    self.device(id, Availability::Online);
                    self.report(&state, None);
                }
                Err(e) => {
                    tracing::warn!("{e}");
                    self.device(id, Availability::Offline);
                }
            }
        }
        self.notifier.health(Health::ok());
    }

    fn save(&self) -> Result<(), RpcError> {
        std::fs::write(self.dir.join("state.json"), json!(self.plugs).to_string())
            .map_err(|e| RpcError::new(code::INTERNAL, format!("state.json: {e}")))
    }

    async fn command(&self, p: CommandParams) -> Result<(), RpcError> {
        let on = match (p.capability.as_str(), p.command.as_str()) {
            ("onoff", "turn_on") => true,
            ("onoff", "turn_off") => false,
            _ => {
                return Err(RpcError::new(
                    code::UNSUPPORTED_COMMAND,
                    "a plug is turned on or off",
                ));
            }
        };
        let Some(address) = self.plugs.get(&p.device) else {
            return Err(RpcError::new(
                code::UNKNOWN_DEVICE,
                format!("no plug {}", p.device),
            ));
        };
        let done = match ask(address, Some(on)).await {
            Ok(state) => {
                self.report(&state, Some(p.cause));
                Operation::new(&p.op, OpState::Confirmed).evidence("The plug answered with its new state.")
            }
            Err(e) => Operation::new(&p.op, OpState::Failed).error(e),
        };
        self.notifier.operation(done);
        Ok(())
    }

    async fn setup(&mut self, p: SetupStepParams) -> SetupStep {
        let address = p
            .input
            .get("address")
            .and_then(|a| a.as_str())
            .unwrap_or_default()
            .trim();
        let step = match ask(address, None).await {
            Err(e) => form(Some(e)),
            Ok(_) if self.plugs.len() >= PLUGS => Step::error("There are too many plugs", None),
            Ok(state) => {
                self.plugs.insert(state.id.clone(), address.to_owned());
                self.device(&state.id, Availability::Online);
                self.report(&state, None);
                match self.save() {
                    Ok(()) => Step::done("The plug is added", None),
                    Err(e) => Step::error(e.message, None),
                }
            }
        };
        SetupStep::new(p.flow_id, step)
    }

    async fn handle(&mut self, request: Request) {
        match request {
            Request::Command { params, reply } => {
                let _ = reply.send(self.command(params).await);
            }
            Request::SetupStart { reply, .. } => {
                let id = format!("f_{}", homesm_base::ids::random(10));
                let _ = reply.send(Ok(SetupStep::new(id, form(None))));
            }
            Request::SetupStep { params, reply } => {
                let _ = reply.send(Ok(self.setup(params).await));
            }
            Request::RemoveDevice { device, reply } => {
                self.plugs.remove(&device);
                self.notifier.removed(&device);
                let _ = reply.send(self.save());
            }
            Request::Backup { folder, reply } => {
                let copied = homesm_modkit::copy_for_backup(&self.dir, &folder)
                    .map_err(|e| RpcError::new(code::INTERNAL, e.to_string()));
                let _ = reply.send(copied);
            }
            other => other.refuse(),
        }
    }
}

fn form(error: Option<String>) -> Step {
    let address =
        json!({ "type": "string", "title": "Address", "description": "The plug's address, with its port." });
    Step::form(
        "Add a Desk plug",
        error,
        json!({ "type": "object", "properties": { "address": address }, "required": ["address"] }),
    )
}

async fn run(args: Args) -> std::io::Result<()> {
    std::fs::create_dir_all(&args.data_dir)?;
    // The version is the manifest's: the home shows that one.
    let info = ModuleInfo::new("desk_plug", "Desk plug", "1")
        .offers(&[offer::SETUP, offer::REMOVE])
        .setup(vec![
            SetupFlow::new("add", "Add a Desk plug").purpose(purpose::ADD),
        ])
        .connects(&[connects::HOME]);
    let (notifier, mut requests, runner) = homesm_modkit::start(info);
    let kept = std::fs::read(args.data_dir.join("state.json")).unwrap_or_default();
    let mut module = Module {
        dir: args.data_dir.clone(),
        notifier,
        plugs: serde_json::from_slice(&kept).unwrap_or_default(),
    };
    let work = tokio::spawn(async move {
        module.start().await;
        while let Some(request) = requests.recv().await {
            if matches!(request, Request::Shutdown { .. }) {
                break;
            }
            module.handle(request).await;
        }
    });
    let ran = runner.run(&args).await;
    work.abort();
    ran
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = Args::parse(&args).expect("the arguments HomeSM starts a module with");
    homesm_modkit::init_logging("desk_plug");
    if let Some(mib) = args.memory_mib {
        homesm_modkit::limit_memory(mib);
    }
    // HomeSM holds a pipe to the standard input for as long as it runs.
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        std::process::exit(0);
    });
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(run(args))
        .expect("the module runs");
}
