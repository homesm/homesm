//! HomeSM: one executable, started in several roles (architecture.md, A17).
//!
//! - `homesm core [options]` runs the core: the home model, rules, storage,
//!   the API and web UI, and the module host, which starts the modules.
//! - `homesm module <id> --endpoint <socket> --data <folder>` runs one of
//!   the modules built into this program; the core starts these itself.
//! - `homesm version` prints the version.
//!
//! The program the machine starts as the core looks into the data folder and starts the newer
//! version an update installed there, if there is one (architecture.md, A78): on Unix it
//! becomes that version, on Windows it starts it and waits.
//!
//! Started with no arguments on the computer a person sits at, as by a
//! double-click, it runs the core and opens the browser at its address
//! (desktop.rs); on Windows with no window, and an icon next to the clock
//! (tray/mod.rs).

mod desktop;
#[cfg(any(windows, test))]
mod tray;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use homesm_core::update::state::{Release, newer, not_started, program};
use homesm_core::update::{ENTRY_ENV, INSTALLED_AS_ENV, InstalledAs, LAUNCHED_ENV, me};

// The musl builds (an SMHUB's, and the release programs for PCs) allocate with mimalloc, which
// keeps freed memory for reuse, in place of musl's own allocator; its settings for a small
// machine are compiled in (.cargo/config.toml). Every role of the program, the modules too.
// Not on 32-bit ARM: there mimalloc asks the linker for libatomic, which zig's toolchain does
// not have, so that build keeps musl's allocator.
// The bench's probe drops these three lines for its counting allocator (tools/chat-bench/probe).
#[cfg(all(target_env = "musl", not(target_arch = "arm")))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

// text-spaces: meant
const USAGE: &str = "usage: homesm <role> [options]

With no role, on the computer you sit at (a double-click, or a terminal of its desktop), HomeSM
runs as 'core --browser' does, on Windows as 'core --tray --browser'. Over ssh and without a
desktop this help is printed.

roles:
  core              the core: home model, rules, storage, API and web UI, modules (also
                    when only its options are given)
      --data <dir>      data folder (HOMESM_DATA; default: a 'data' folder next to the program)
      --listen <addr>   address and port to answer on (HOMESM_LISTEN; default 0.0.0.0:8080,
                        on Windows 127.0.0.1:8080)
      --link-listen <addr>
                        where paired phones reach the app's link at home (HOMESM_LINK_LISTEN;
                        default 0.0.0.0:8443, on Windows 127.0.0.1:8443; open only once a
                        phone was paired)
      --ui <dir>        the web UI's files (HOMESM_UI; default: a 'ui' folder next to the program)
      --zeesm <file>    the Zigbee module's program (HOMESM_ZEESM; default: zeesm next to the program)
      --zwsm <file>     the Z-Wave module's program (HOMESM_ZWSM; default: zwsm next to the program)
      --mtsm <file>     the Matter module's program (HOMESM_MTSM; default: mtsm next to the program)
      --thsm <file>     the Thread module's program (HOMESM_THSM; default: thsm next to the program)
      --tssm <file>     the Tailscale and WireGuard modules' program (HOMESM_TSSM; default: tssm next
                        to the program)
      --catalogue <url> the marketplace catalogue's address, https (HOMESM_CATALOGUE; default
                        https://raw.githubusercontent.com/homesm/homesm-marketplace/published/catalogue.json)
      --behind-web-server
                        a web server on this machine passes visitors on to HomeSM: who comes
                        through it counts as coming from the last address in its X-Forwarded-For
                        header (HOMESM_BEHIND_WEB_SERVER=1; else as Settings > Connection says)
      --own-page <name=where>
                        this machine's own page, a button in the menu for administrators: a port
                        or an address, as in \"My NAS=5000\" (HOMESM_OWN_PAGE; else as Settings >
                        Connection says)
      --safe-mode       start with every module and rule off
      --browser         open the browser at HomeSM's address once it answers; when HomeSM already
                        runs on this computer, only open the browser there
      --tray            on Windows: run with no window, and an icon next to the clock that opens
                        HomeSM, has it start with Windows, and closes it
      --remote-link <url>  the account service of Remote Link (HOMESM_REMOTE_LINK; default
                        https://api.home-sm.com/v1)
      --gateway <url>   the connector gateway for AI assistants, https and a host
                        (HOMESM_GATEWAY; default https://mcp.home-sm.com)
      --demo            a public demo: a simulated home that anyone looks at without signing in
                        and no one changes; only on an empty data folder or one a demo made,
                        and not with --safe-mode
      --demo-story <dir>  with --demo: the folder of the story its home is made from
                        (story.json; default: demo next to the program, else a small home
                        built in)
      --demo-password <file>  with --demo: its door also asks for a password, another every
                        week, worked out from the random key in the file (one line, at least 32
                        bytes in hexadecimal or base64)
      --demo-site <origin>  with --demo: a website that shows this password to its visitors, as
                        in https://example.com; may be given up to four times, and the door's
                        page leads to the first
      --demo-newest <file>  with --demo: a file whose one line says which release is the newest
                        (version, commit, when it was made in seconds since 1970), written anew
                        every hour or so by whatever looks for updates; the door's page then says
                        whether this one is
      --demo-map <url>  with --demo: where its map comes from, https://tiles.openfreemap.org
                        or what hands that on from this machine (http://127.0.0.1:<port>);
                        default: none, a drawn ground without streets
      --demo-open       with --demo: no door, which otherwise keeps robots out; for a machine of
                        your own
      --updates <url>   where the channel files of HomeSM's own updates are read from, https
                        (HOMESM_UPDATES; default
                        https://raw.githubusercontent.com/homesm/homesm/updates); an empty one,
                        --updates \"\", never looks for updates
      --extra-roots <file> further root certificates (PEM), trusted beside the machine's own, for
                        the connections to the hosts of updates, of the marketplace catalogue
                        and its items, to the account service and to the certificate authority
                        it names: for services of one's own (HOMESM_EXTRA_ROOTS)
      --service-module <id>  a module the service manager runs with rights of its own (phones,
                        thread, tailscale); the core connects to it and never starts it
                        (HOMESM_SERVICE_MODULES, comma-separated; repeatable)
      --developer-module <id>  a module program of your own, which you start yourself: the core
                        connects to it and never starts it, and every page says that one is
                        attached; not in safe mode, not with --demo (HOMESM_DEVELOPER_MODULES,
                        comma-separated; repeatable; also a line each in the file
                        developer-modules in the data folder; four at most)
      --developer-user <user>  the user your programs run as, by name or number, when it is not
                        the user HomeSM runs as (HOMESM_DEVELOPER_USER)
  module <id> ...   a module built into this program: sim, wled, shelly, esphome, described, hub, hue,
                    upnp, online, cast, bluetooth, tv, messages, tuya, camera, tasmota, mqtt, printer, homes,
                    phones, smlight, commands, influxdb, unifi, fritz, servers, nettools, charging, mqttsm,
                    smartthings, homeconnect, thinq, ring, roborock, alexa, spotify, tplink, broadlink, cars,
                    ddns, p1, solar, calsync
  mqttsm ...        the MQTT broker on its own: --config <file> runs it, hash prints a
                    password's hash for the file (docs/modules/mqttsm.md)
  demo-password <file>  print this week's password of the demo whose key is in the file
  version           print the version
";

#[derive(Debug, PartialEq, Eq)]
enum Role {
    Core(Vec<String>),
    /// The core in a terminal window of its own.
    #[cfg(unix)]
    Window,
    Module(String, Vec<String>),
    Mqttsm(Vec<String>),
    DemoPassword(PathBuf),
    Version,
    Help,
}

fn parse(args: &[String]) -> Result<Role, String> {
    match args.first().map(String::as_str) {
        None => Ok(match desktop::no_arguments() {
            #[cfg(windows)]
            desktop::NoArguments::Run => Role::Core(vec![tray::TRAY.to_owned(), desktop::BROWSER.to_owned()]),
            #[cfg(not(windows))]
            desktop::NoArguments::Run => Role::Core(vec![desktop::BROWSER.to_owned()]),
            #[cfg(unix)]
            desktop::NoArguments::Window => Role::Window,
            _ => Role::Help,
        }),
        Some("help" | "--help" | "-h") => Ok(Role::Help),
        Some("version" | "--version" | "-V") => Ok(Role::Version),
        Some("core") => Ok(Role::Core(args[1..].to_vec())),
        Some("mqttsm") => Ok(Role::Mqttsm(args[1..].to_vec())),
        Some("demo-password") => match args {
            [_, file] => Ok(Role::DemoPassword(file.into())),
            _ => Err("'demo-password' needs the key's file, and nothing else".into()),
        },
        Some("module") => match args.get(1) {
            Some(name) => Ok(Role::Module(name.clone(), args[2..].to_vec())),
            None => Err("'module' needs a name".into()),
        },
        // The core's options alone are the core: `homesm --listen 127.0.0.1:8085`.
        Some(option) if option.starts_with("--") => Ok(Role::Core(args.to_vec())),
        Some(other) => Err(format!("unknown role '{other}'")),
    }
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// What the program the machine started reads of its command line before it gives way to a
/// version an update installed: where the data folder is, and whether this is a demo. Nothing
/// else is looked at there. The program that will run checks the options, and it may know some
/// that this one does not: an update never replaces this one, so what it refused here no later
/// version could be given (architecture.md, A78).
fn entry_options(args: &[String]) -> (PathBuf, bool) {
    let mut data = std::env::var_os(DATA_ENV).map(PathBuf::from);
    let mut demo = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--data" {
            if let Some(dir) = it.next() {
                data = Some(PathBuf::from(dir));
            }
        } else if let Some(dir) = a.strip_prefix("--data=") {
            data = Some(PathBuf::from(dir));
        } else if a == "--demo" {
            demo = true;
        }
    }
    let data = data.unwrap_or_else(|| exe_dir().join("data"));
    (std::path::absolute(&data).unwrap_or(data), demo)
}

/// The data folder, when no `--data` names it.
const DATA_ENV: &str = "HOMESM_DATA";

fn core_config(args: &[String]) -> Result<homesm_core::Config, String> {
    let mut data = std::env::var_os(DATA_ENV).map(PathBuf::from);
    let mut listen = std::env::var("HOMESM_LISTEN").ok();
    let mut link_listen = std::env::var("HOMESM_LINK_LISTEN").ok().filter(|v| !v.is_empty());
    let mut ui = std::env::var_os("HOMESM_UI").map(PathBuf::from);
    let mut zeesm = std::env::var_os("HOMESM_ZEESM").map(PathBuf::from);
    let mut zwsm = std::env::var_os("HOMESM_ZWSM").map(PathBuf::from);
    let mut mtsm = std::env::var_os("HOMESM_MTSM").map(PathBuf::from);
    let mut thsm = std::env::var_os("HOMESM_THSM").map(PathBuf::from);
    let mut tssm = std::env::var_os("HOMESM_TSSM").map(PathBuf::from);
    let mut updates = std::env::var("HOMESM_UPDATES").ok();
    let mut catalogue = std::env::var("HOMESM_CATALOGUE").ok().filter(|v| !v.is_empty());
    let mut extra_roots = std::env::var_os("HOMESM_EXTRA_ROOTS")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let mut behind_web_server = match std::env::var("HOMESM_BEHIND_WEB_SERVER").as_deref() {
        Ok("1") => true,
        Ok("" | "0") | Err(_) => false,
        Ok(other) => return Err(format!("HOMESM_BEHIND_WEB_SERVER is 1 or 0, not '{other}'")),
    };
    let mut own_page = std::env::var("HOMESM_OWN_PAGE").ok().filter(|v| !v.is_empty());
    let mut safe_mode = false;
    let mut remote_link = std::env::var("HOMESM_REMOTE_LINK").ok().filter(|v| !v.is_empty());
    let mut gateway = std::env::var("HOMESM_GATEWAY").ok().filter(|v| !v.is_empty());
    let mut service_modules: Vec<String> = std::env::var("HOMESM_SERVICE_MODULES")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_owned)
        .collect();
    // Module programs of the administrator's own. What is named here and in the data
    // folder's file is checked by the core, which refuses what it cannot attach and
    // starts all the same (homesm_core::developer).
    let mut developer = homesm_core::developer::Options {
        modules: std::env::var("HOMESM_DEVELOPER_MODULES")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned)
            .collect(),
        user: std::env::var("HOMESM_DEVELOPER_USER")
            .ok()
            .filter(|u| !u.trim().is_empty()),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().cloned().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--data" => data = Some(PathBuf::from(val()?)),
            "--listen" => listen = Some(val()?),
            "--link-listen" => link_listen = Some(val()?),
            "--ui" => ui = Some(PathBuf::from(val()?)),
            "--zeesm" => zeesm = Some(PathBuf::from(val()?)),
            "--zwsm" => zwsm = Some(PathBuf::from(val()?)),
            "--mtsm" => mtsm = Some(PathBuf::from(val()?)),
            "--thsm" => thsm = Some(PathBuf::from(val()?)),
            "--tssm" => tssm = Some(PathBuf::from(val()?)),
            "--updates" => updates = Some(val()?),
            "--catalogue" => catalogue = Some(val()?),
            "--extra-roots" => extra_roots = Some(PathBuf::from(val()?)),
            "--behind-web-server" => behind_web_server = true,
            "--own-page" => own_page = Some(val()?),
            "--safe-mode" => safe_mode = true,
            "--remote-link" => remote_link = Some(val()?),
            "--gateway" => gateway = Some(val()?),
            "--service-module" => service_modules.push(val()?),
            "--developer-module" => developer.modules.push(val()?),
            "--developer-user" => developer.user = Some(val()?),
            // Read where the core is started (`run_core`).
            "--demo" | "--demo-open" => {}
            "--demo-story" | "--demo-password" | "--demo-site" | "--demo-newest" | "--demo-map" => {
                val()?;
            }
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    // The further root certificates, read once and given to everything that calls the
    // online services: HomeSM's own update, the marketplace and Remote Link. The program does
    // not start with a file it cannot use.
    let extra_roots = match extra_roots.filter(|f| !f.as_os_str().is_empty()) {
        Some(file) => homesm_core::roots::read(&file).map_err(|e| format!("--extra-roots: {e}"))?,
        None => Vec::new(),
    };
    // Where the channel files of HomeSM's updates and the marketplace catalogue are read from:
    // the program does not start with an address it cannot use.
    let updates = homesm_core::update::address(updates)?;
    homesm_core::marketplace::configure(catalogue, extra_roots.clone())?;
    // Remote Link's account service, and the connector gateway whose address a home
    // takes as the resource of a connection made through it.
    let remote_link = homesm_core::remote_link::Options::new(remote_link.as_deref(), extra_roots.clone())
        .with_gateway(gateway.as_deref())?;
    let here = exe_dir();
    let data = data.unwrap_or_else(|| here.join("data"));
    std::fs::create_dir_all(&data)
        .map_err(|e| format!("cannot create the data folder {}: {e}", data.display()))?;
    // An absolute path, without the verbatim prefix Windows adds, which other programs
    // do not read.
    let data = if data.is_absolute() {
        data
    } else {
        std::env::current_dir().map(|d| d.join(&data)).unwrap_or(data)
    };
    let runtime = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(r) if cfg!(unix) => PathBuf::from(r).join("homesm"),
        _ => data.join("run"),
    };
    std::fs::create_dir_all(&runtime).map_err(|e| format!("cannot create {}: {e}", runtime.display()))?;
    // A version an update installed serves the web UI it came with, whatever `--ui` names:
    // the option was written for the program a person installed.
    let launched = std::env::var(LAUNCHED_ENV).ok().filter(|l| !l.is_empty());
    let own_ui = Some(here.join("ui")).filter(|p| launched.is_some() && p.join("index.html").is_file());
    let ui = own_ui.or(ui).or_else(|| {
        [here.join("ui"), PathBuf::from("/usr/share/homesm/ui")]
            .into_iter()
            .find(|p| p.join("index.html").is_file())
    });
    // HomeSM's own update: where its channel files are, which roots are trusted beside the
    // machine's, and how this HomeSM was installed.
    homesm_core::update::set_options(homesm_core::update::Options {
        updates,
        extra_roots,
        installed_as: installed_as(),
        launched,
    });
    let zeesm = zeesm.or_else(|| {
        let name = if cfg!(windows) { "zeesm.exe" } else { "zeesm" };
        Some(here.join(name)).filter(|p| p.is_file())
    });
    let zwsm = zwsm.or_else(|| {
        let name = if cfg!(windows) { "zwsm.exe" } else { "zwsm" };
        Some(here.join(name)).filter(|p| p.is_file())
    });
    let mtsm = mtsm.or_else(|| {
        let name = if cfg!(windows) { "mtsm.exe" } else { "mtsm" };
        Some(here.join(name)).filter(|p| p.is_file())
    });
    let thsm = thsm.or_else(|| {
        let name = if cfg!(windows) { "thsm.exe" } else { "thsm" };
        Some(here.join(name)).filter(|p| p.is_file())
    });
    let tssm = tssm.or_else(|| {
        let name = if cfg!(windows) { "tssm.exe" } else { "tssm" };
        Some(here.join(name)).filter(|p| p.is_file())
    });
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this program's file: {e}"))?;
    let listen = listen.unwrap_or_else(|| {
        if cfg!(windows) {
            "127.0.0.1:8080".into()
        } else {
            "0.0.0.0:8080".into()
        }
    });
    // The app's link at home (homesm_core::app_link): beside the home's own port.
    let link_listen = link_listen.unwrap_or_else(|| {
        if cfg!(windows) {
            "127.0.0.1:8443".into()
        } else {
            "0.0.0.0:8443".into()
        }
    });
    Ok(homesm_core::Config {
        data_dir: data,
        runtime_dir: runtime,
        listen,
        link_listen: Some(link_listen),
        ui_dir: ui,
        exe,
        safe_mode,
        remote_link,
        zeesm,
        zwsm,
        mtsm,
        thsm,
        tssm,
        service_modules,
        developer,
        beside: homesm_core::beside::Options {
            behind_web_server,
            own_page: own_page
                .map(|p| homesm_core::beside::OwnPage::given(&p).map_err(|e| format!("--own-page: {e}")))
                .transpose()?,
        },
    })
}

/// How this HomeSM was installed: what the program that started this one says, else the file
/// `installed-as` beside it.
fn installed_as() -> InstalledAs {
    let told = std::env::var(INSTALLED_AS_ENV).ok();
    InstalledAs::of_program(&exe_dir(), told.as_deref())
}

fn init_logging() {
    let level = match std::env::var("HOMESM_LOG").unwrap_or_default().as_str() {
        "debug" => tracing::Level::DEBUG,
        "trace" => tracing::Level::TRACE,
        "warn" => tracing::Level::WARN,
        _ => tracing::Level::INFO,
    };
    let ansi = std::io::IsTerminal::is_terminal(&std::io::stderr());
    let _ = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_target(false)
        .with_ansi(ansi)
        .with_writer(std::io::stderr)
        // The window the log goes to can be closed while HomeSM still stops: a line that no
        // one can read any more is dropped, and does not end the program.
        .log_internal_errors(false)
        .try_init();
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        // Threads for blocking work, made when needed and ended when idle:
        // password hashing, files, and on Windows each module's output pipe.
        .max_blocking_threads(32)
        .build()
        .map_err(|e| format!("cannot start the runtime: {e}"))
}

/// What the command line says of a demo. An option that weakens or needs
/// another is refused rather than guessed: a preview is never open by a slip.
fn demo_options(args: &[String]) -> Result<homesm_core::DemoOptions, String> {
    use homesm_core::demo::door::Opens;
    let demo = args.iter().any(|a| a == "--demo");
    let all = |name: &str| -> Vec<String> {
        let at = args.iter().enumerate().filter(|(_, a)| *a == name);
        at.filter_map(|(i, _)| args.get(i + 1).cloned()).collect()
    };
    let file = |name: &str| match &all(name)[..] {
        [] => Ok(None),
        [one] => Ok(Some(PathBuf::from(one))),
        _ => Err(format!("{name} is given twice")),
    };
    let (story, password) = (file("--demo-story")?, file("--demo-password")?);
    let newest = file("--demo-newest")?;
    let sites = all("--demo-site");
    let map = match &all("--demo-map")[..] {
        [] => None,
        [one] => Some(homesm_core::maps::demo_map(one)?),
        _ => return Err("--demo-map is given twice".into()),
    };
    let open = args.iter().any(|a| a == "--demo-open");
    for (name, given) in [
        ("--demo-story", story.is_some()),
        ("--demo-password", password.is_some()),
        ("--demo-site", !sites.is_empty()),
        ("--demo-newest", newest.is_some()),
        ("--demo-map", map.is_some()),
        ("--demo-open", open),
    ] {
        if given && !demo {
            return Err(format!("{name} goes with --demo"));
        }
    }
    let door = match (password, open) {
        (Some(_), true) => return Err("--demo-open does not go with --demo-password".into()),
        (None, true) if !sites.is_empty() => {
            return Err("--demo-open does not go with --demo-site".into());
        }
        (Some(file), false) => Opens::WithPassword(file),
        (None, true) => Opens::Always,
        (None, false) => Opens::WithWork,
    };
    Ok(homesm_core::DemoOptions {
        story,
        door,
        sites,
        newest,
        map,
    })
}

/// `homesm demo-password <file>`: this week's password, for whoever runs the
/// demo's server.
fn demo_password(file: &std::path::Path) -> ExitCode {
    match homesm_core::demo::door::password_of(file) {
        Ok(p) => {
            println!("{p}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("homesm: {e}");
            ExitCode::from(1)
        }
    }
}

/// The core, and with `--browser` the browser at its address. That option is this program's
/// own: the version an update installed is told of it beside the command line, and a start
/// again, which HomeSM makes itself, opens no browser.
fn run_core(args: Vec<String>) -> ExitCode {
    init_logging();
    let (args, browser) = desktop::without(args, desktop::BROWSER);
    #[cfg(unix)]
    {
        let browser = browser || std::env::var_os(desktop::BROWSER_ENV).is_some();
        let ended = core(args, browser);
        if browser && ended != ExitCode::SUCCESS {
            desktop::hold_window();
        }
        ended
    }
    #[cfg(not(unix))]
    core(args, browser)
}

/// Where a HomeSM with this command line already runs on this computer, that is all this start
/// does: with `browser`, the browser opens at its page.
fn show_the_one_that_runs(args: &[String], browser: bool) -> Option<ExitCode> {
    let page = desktop::page(args).filter(desktop::runs_already)?;
    if browser {
        return Some(show_the_page(&page));
    }
    eprintln!("HomeSM already runs on this computer: {}", page.url);
    Some(ExitCode::SUCCESS)
}

fn show_the_page(page: &desktop::Page) -> ExitCode {
    eprintln!("HomeSM already runs on this computer: {}", page.url);
    match desktop::show(page) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("homesm: cannot open the browser: {e}");
            ExitCode::from(1)
        }
    }
}

fn core(args: Vec<String>, browser: bool) -> ExitCode {
    // (with no window, the program that started this one has looked for a HomeSM that runs)
    #[cfg(windows)]
    let ((args, tray), looked) = (
        desktop::without(args, tray::TRAY),
        std::env::var_os(tray::STAYS_ENV).is_some(),
    );
    #[cfg(not(windows))]
    let (tray, looked) = (false, false);
    // The program the machine starts, and starts again: this one, or the one that started it.
    // Asked now, before an archive that is unpacked over it can take its file away.
    let started = std::env::var_os(ENTRY_ENV).map(PathBuf::from);
    #[cfg(windows)]
    if started.is_some() {
        listen_to_the_starter();
    }
    let entry = match started.clone().map_or_else(std::env::current_exe, Ok) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("homesm: cannot find this program's file: {e}");
            return ExitCode::from(1);
        }
    };
    // A version an update installed runs in this program's place, with the command line as
    // it came: it is read here only when this program is the one that runs.
    if started.is_none() {
        if (browser || tray)
            && !looked
            && let Some(ended) = show_the_one_that_runs(&args, browser)
        {
            return ended;
        }
        #[cfg(windows)]
        return if tray {
            tray::start(&args, &entry, browser)
        } else {
            start_and_wait(&args, &entry, browser)
        };
        #[cfg(not(windows))]
        give_way(&args, &entry, browser);
    }
    // Before any folder or file is made: what HomeSM and its modules create is its own
    // user's alone (homesm_core::private).
    homesm_core::private::close_mask();
    let cfg = match core_config(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("homesm: {e}");
            return ExitCode::from(2);
        }
    };
    // Held until this function ends, or the process becomes another program.
    #[cfg(unix)]
    let _turn = match desktop::page(&args).filter(|_| browser) {
        Some(page) => match desktop::take_turn(&cfg.runtime_dir, &page) {
            desktop::Turn::Mine(held) => held,
            desktop::Turn::Theirs => return show_the_page(&page),
        },
        None => None,
    };
    tracing::info!("data folder {}", cfg.data_dir.display());
    match &cfg.ui_dir {
        Some(u) => tracing::info!("web UI from {}", u.display()),
        None => tracing::warn!("no web UI found next to the program; only the API answers"),
    }
    let rt = match runtime() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("homesm: {e}");
            return ExitCode::from(1);
        }
    };
    let demo = args.iter().any(|a| a == "--demo");
    let options = match demo_options(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("homesm: {e}");
            return ExitCode::from(2);
        }
    };
    if demo {
        use homesm_core::demo::door::Opens;
        let to_whom = match options.door {
            Opens::WithWork => "open to every browser",
            Opens::WithPassword(_) => "open to whoever has this week's password",
            Opens::Always => "open to everyone, with no door",
        };
        tracing::info!("demo mode: a simulated home, {to_whom} and changed by no one");
    }
    #[cfg(unix)]
    let _waiting = desktop::page(&args)
        .filter(|_| browser)
        .map(desktop::browse_when_it_answers);
    let run = async {
        if demo {
            homesm_core::run_demo(cfg, options).await
        } else {
            homesm_core::run(cfg).await
        }
    };
    match rt.block_on(run) {
        Ok(false) => ExitCode::SUCCESS,
        Ok(true) => {
            // What still writes a file ends first.
            rt.shutdown_timeout(std::time::Duration::from_secs(30));
            restart(&args, &entry)
        }
        Err(e) => {
            let taken = e.starts_with("cannot listen on");
            tracing::error!("{e}");
            eprintln!("homesm: {e}");
            if cfg!(windows) && args.is_empty() && taken {
                eprintln!(
                    "\nAnother program uses this port. Close it, or start HomeSM on another port, from a command prompt in its folder:\n  .\\homesm.exe --tray --browser --listen 127.0.0.1:8085"
                );
            } else if browser && taken {
                eprintln!(
                    "\nAnother program uses this port. Start HomeSM on another one, from a terminal in its folder:\n  ./homesm --browser --listen 0.0.0.0:8085"
                );
            }
            ExitCode::from(1)
        }
    }
}

/// The version an update installed that runs in the place of the program the machine started,
/// and how it is started.
struct Installed {
    data: PathBuf,
    release: Release,
    command: Command,
}

/// The version to give way to, if there is one: never in a demo, and only where HomeSM
/// installs its own updates. It is given the command line as it came and the data folder it
/// was found in, and told which program started it and how HomeSM was installed.
fn installed_version(args: &[String], entry: &Path, installed_as: InstalledAs) -> Option<Installed> {
    let (data, demo) = entry_options(args);
    if demo {
        return None;
    }
    let release = newer(&data, installed_as, &me())?;
    let mut command = Command::new(program(&data, &release.dir));
    command
        .arg("core")
        .args(args)
        .env(LAUNCHED_ENV, &release.dir)
        .env(ENTRY_ENV, entry)
        .env(INSTALLED_AS_ENV, installed_as.as_str())
        .env(DATA_ENV, &data);
    Some(Installed {
        data,
        release,
        command,
    })
}

/// Becomes the version an update installed: the same process goes on as that program. It comes
/// back when there is none, or the machine cannot start it: then this program runs.
#[cfg(not(windows))]
fn give_way(args: &[String], entry: &Path, browser: bool) {
    use std::os::unix::process::CommandExt;
    if let Some(mut to) = installed_version(args, entry, installed_as()) {
        if browser {
            to.command.env(desktop::BROWSER_ENV, "1");
        }
        tracing::info!("the installed version {} runs", to.release.version);
        let error = to.command.exec();
        not_started(&to.data, &to.release, &error.to_string());
    }
}

/// The core asked to be started again (a restore was staged, an update installed): the same
/// process goes on as the program the machine starts, which chooses the version again. So a
/// service manager or a container sees no end.
#[cfg(not(windows))]
fn restart(args: &[String], entry: &Path) -> ExitCode {
    use std::os::unix::process::CommandExt;
    homesm_core::private::open_mask();
    let error = Command::new(entry)
        .arg("core")
        .args(args)
        .env_remove(LAUNCHED_ENV)
        .env_remove(ENTRY_ENV)
        .env_remove(desktop::BROWSER_ENV)
        .exec();
    eprintln!("homesm: cannot start again: {error}; start it by hand");
    ExitCode::from(1)
}

/// The exit code with which the core asks the program that started it to start it again.
#[cfg(windows)]
const AGAIN: u8 = 75;

/// What the program that started the core says to it, over its standard input, to have it stop
/// in order: a program with no window hears no Ctrl+C.
#[cfg(windows)]
const STOP: &[u8] = b"stop\n";

/// The core asked to be started again: the program that started it does it.
#[cfg(windows)]
fn restart(_args: &[String], _entry: &Path) -> ExitCode {
    ExitCode::from(AGAIN)
}

/// Starts the core as a program of its own: the version an update installed, or this program.
/// Its standard input is held open for as long as it is to run ([`listen_to_the_starter`]).
#[cfg(windows)]
fn start_core(
    args: &[String],
    entry: &Path,
    errors: std::process::Stdio,
) -> Result<tokio::process::Child, String> {
    let mut errors = Some(errors);
    loop {
        let (command, version) = match installed_version(args, entry, installed_as()) {
            Some(v) => {
                tracing::info!("the installed version {} runs", v.release.version);
                (v.command, Some((v.data, v.release)))
            }
            None => {
                let mut own = Command::new(entry);
                own.arg("core").args(args).env(ENTRY_ENV, entry);
                (own, None)
            }
        };
        let mut command = tokio::process::Command::from(command);
        command
            .env_remove(tray::STAYS_ENV)
            .stdin(std::process::Stdio::piped());
        if let Some(errors) = errors.take() {
            command.stderr(errors);
        }
        match (command.spawn(), version) {
            (Ok(child), _) => return Ok(child),
            (Err(e), Some((data, release))) => not_started(&data, &release, &e.to_string()),
            (Err(e), None) => return Err(e.to_string()),
        }
    }
}

/// Windows gives a process no other program: the one the machine started stays, starts the
/// version an update installed, or itself, waits for it and ends as it ended. While it waits
/// it holds no file of the data folder.
#[cfg(windows)]
fn start_and_wait(args: &[String], entry: &Path, browser: bool) -> ExitCode {
    let rt = match runtime() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("homesm: {e}");
            return ExitCode::from(1);
        }
    };
    let code = rt.block_on(async {
        // Ctrl+C and the end of the window reach every program in it: the core stops as it
        // should, and this one, which hears them too, waits for that.
        let _heard = (
            tokio::signal::windows::ctrl_c(),
            tokio::signal::windows::ctrl_close(),
        );
        let mut browser = browser;
        loop {
            let mut child = match start_core(args, entry, std::process::Stdio::inherit()) {
                Ok(child) => child,
                Err(e) => {
                    eprintln!("homesm: cannot start: {e}");
                    return 1;
                }
            };
            // Held open while this program runs (`listen_to_the_starter`).
            let _held = child.stdin.take();
            let ended = if std::mem::take(&mut browser) {
                let soon = std::time::Duration::from_millis(800);
                match tokio::time::timeout(soon, child.wait()).await {
                    // A core that could not start opens nothing: the page there is another
                    // program's.
                    Ok(ended) => ended,
                    Err(_) => {
                        if let Some(page) = desktop::page(args) {
                            let _ = desktop::show(&page);
                        }
                        child.wait().await
                    }
                }
            } else {
                child.wait().await
            };
            match ended.map(|status| status.code().unwrap_or(1)) {
                Ok(code) if code == i32::from(AGAIN) => {}
                Ok(code) => return code,
                Err(e) => {
                    eprintln!("homesm: {e}");
                    return 1;
                }
            }
        }
    });
    std::process::exit(code)
}

/// The program that started the core holds its standard input open; when that closes, somebody
/// ended that program alone (the Task Manager, a service program), and the core ends with it.
/// A word there ([`STOP`]) has the core stop in order.
#[cfg(windows)]
fn listen_to_the_starter() {
    std::thread::spawn(|| {
        let mut word = [0u8; 64];
        let mut stdin = std::io::stdin();
        while matches!(std::io::Read::read(&mut stdin, &mut word), Ok(n) if n > 0) {
            homesm_core::stop_now();
        }
        std::process::exit(1)
    });
}

fn run_module(id: &str, args: Vec<String>) -> ExitCode {
    let args = match homesm_modkit::Args::parse(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("homesm module {id}: {e}");
            return ExitCode::from(2);
        }
    };
    homesm_modkit::init_logging(id);
    if id == "commands" {
        // The programs an administrator defines keep the file mask HomeSM was started
        // with, not the closed one the core gives itself and its modules.
        homesm_core::private::restore_mask();
    }
    if let Some(mib) = args.memory_mib
        && !homesm_modkit::limit_memory(mib)
    {
        tracing::debug!("this host gives no memory limit; the module runs without one");
    }
    let service = args.service();
    if service {
        // A service manager started it (the phones module, for its
        // CAP_NET_RAW): its standard input is /dev/null, at its end at once,
        // so it is not watched. The module lives until it is stopped and
        // keeps its socket for the core, which connects and connects again.
        eprintln!(
            "homesm module {id}: started as a service; it runs until it is stopped and the core connects to {}",
            args.endpoint
        );
    } else {
        // The core holds this pipe open; when it closes, the core has gone.
        let who = id.to_owned();
        std::thread::spawn(move || {
            let mut sink = [0u8; 64];
            let mut stdin = std::io::stdin();
            loop {
                match std::io::Read::read(&mut stdin, &mut sink) {
                    Ok(0) | Err(_) => {
                        eprintln!(
                            "homesm module {who}: the core's pipe on standard input closed; stopping \
                             (a module a service manager starts takes --service)"
                        );
                        std::process::exit(0)
                    }
                    Ok(_) => {}
                }
            }
        });
    }
    let rt = match runtime() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("homesm module {id}: {e}");
            return ExitCode::from(1);
        }
    };
    // What the module's start ran once is let go of once it settles (homesm_modkit::pages).
    homesm_modkit::pages::let_go_after_start();
    let result = rt.block_on(async move {
        #[cfg(unix)]
        if service {
            stop_on_sigterm(id);
        }
        match id {
            "sim" => homesm_sim::run(args).await,
            "wled" => homesm_wled::run(args).await,
            "described" => homesm_described::run(args).await,
            "shelly" => homesm_shelly::run(args).await,
            "esphome" => homesm_esphome::run(args).await,
            "hub" => homesm_hub::run(args).await,
            "hue" => homesm_hue::run(args).await,
            "upnp" => homesm_upnp::run(args).await,
            "online" => homesm_online::run(args).await,
            "calsync" => homesm_calsync::run(args).await,
            "cast" => homesm_cast::run(args).await,
            "bluetooth" => homesm_bluetooth::run(args).await,
            "tv" => homesm_tv::run(args).await,
            "messages" => homesm_messages::run(args).await,
            "tuya" => homesm_tuya::run(args).await,
            "camera" => homesm_camera::run(args).await,
            "tasmota" => homesm_tasmota::run(args).await,
            "mqtt" => homesm_mqttdev::run(args).await,
            "printer" => homesm_printer::run(args).await,
            "commands" => homesm_commands::run(args).await,
            "influxdb" => homesm_influx::run(args).await,
            "homes" => homesm_homes::run(args).await,
            "phones" => homesm_phones::run(args).await,
            "smlight" => homesm_smlight::run(args).await,
            "unifi" => homesm_unifi::run(args).await,
            "fritz" => homesm_fritz::run(args).await,
            "servers" => homesm_servers::run(args).await,
            "nettools" => homesm_nettools::run(args).await,
            "charging" => homesm_charging::run(args).await,
            "mqttsm" => homesm_mqttsm::module::run(args).await,
            "smartthings" => homesm_smartthings::run(args).await,
            "homeconnect" => homesm_homeconnect::run(args).await,
            "thinq" => homesm_thinq::run(args).await,
            "ring" => homesm_ring::run(args).await,
            "roborock" => homesm_roborock::run(args).await,
            "alexa" => homesm_alexa::run(args).await,
            "spotify" => homesm_spotify::run(args).await,
            "tplink" => homesm_tplink::run(args).await,
            "broadlink" => homesm_broadlink::run(args).await,
            "p1" => homesm_p1::run(args).await,
            "solar" => homesm_solar::run(args).await,
            "cars" => homesm_cars::run(args).await,
            "ddns" => homesm_ddns::run(args).await,
            other => Err(std::io::Error::other(format!(
                "no module '{other}' in this program"
            ))),
        }
    });
    match result {
        Ok(()) => {
            eprintln!("homesm module {id}: stopped");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("homesm module {id}: {e}");
            ExitCode::from(1)
        }
    }
}

/// A module run as a service stops on SIGTERM, the way a service manager
/// stops it, and says so; its file is written at every change, so nothing
/// is lost.
#[cfg(unix)]
fn stop_on_sigterm(id: &str) {
    use tokio::signal::unix::{SignalKind, signal};
    let id = id.to_owned();
    match signal(SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::spawn(async move {
                term.recv().await;
                eprintln!("homesm module {id}: stopped by SIGTERM");
                std::process::exit(0);
            });
        }
        Err(e) => eprintln!("homesm module {id}: cannot watch for SIGTERM: {e}"),
    }
}

fn main() -> ExitCode {
    // Which build this is (build.rs), before anything reads it: the core reads no commit itself,
    // so that a new commit recompiles this crate alone.
    homesm_core::this_build::set(homesm_core::this_build::Build {
        version: env!("HOMESM_BUILD_VERSION").to_owned(),
        commit: env!("HOMESM_BUILD_COMMIT").to_owned(),
        modified: !env!("HOMESM_BUILD_MODIFIED").is_empty(),
        built: env!("HOMESM_BUILD_TIME").parse().unwrap_or(0),
    });
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse(&args) {
        Ok(Role::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Role::Version) => {
            println!("homesm {}", homesm_core::this_build::version());
            ExitCode::SUCCESS
        }
        Ok(Role::Core(rest)) => run_core(rest),
        #[cfg(unix)]
        Ok(Role::Window) => {
            // Without a window where HomeSM already runs: the browser is all that opens.
            let runs = desktop::page(&[]).is_some_and(|page| desktop::runs_already(&page));
            if !runs && std::env::current_exe().is_ok_and(|program| desktop::open_window(&program)) {
                return ExitCode::SUCCESS;
            }
            run_core(vec![desktop::BROWSER.to_owned()])
        }
        Ok(Role::Module(name, rest)) => run_module(&name, rest),
        Ok(Role::Mqttsm(rest)) => {
            homesm_modkit::pages::let_go_after_start();
            homesm_mqttsm::main(&rest)
        }
        Ok(Role::DemoPassword(file)) => demo_password(&file),
        Err(e) => {
            eprint!("homesm: {e}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn roles() {
        assert_eq!(parse(&args(&["version"])), Ok(Role::Version));
        assert_eq!(
            parse(&args(&["core", "--data", "x"])),
            Ok(Role::Core(args(&["--data", "x"])))
        );
        assert_eq!(
            parse(&args(&["module", "wled", "--endpoint", "e"])),
            Ok(Role::Module("wled".into(), args(&["--endpoint", "e"])))
        );
        assert!(parse(&args(&["module"])).is_err());
        assert!(parse(&args(&["nonsense"])).is_err());
        // The core's options without the word `core` are the core.
        assert_eq!(
            parse(&args(&["--listen", "127.0.0.1:8085"])),
            Ok(Role::Core(args(&["--listen", "127.0.0.1:8085"])))
        );
        assert_eq!(parse(&args(&["--help"])), Ok(Role::Help));
        assert_eq!(parse(&args(&["--version"])), Ok(Role::Version));
    }

    /// An absolute path on this machine, whatever its system.
    fn folder(path: &str) -> PathBuf {
        std::path::absolute(path).unwrap()
    }

    /// Before it gives way to a version an update installed, the program reads where the data
    /// folder is and whether it is a demo, and nothing else: an option only a later version
    /// knows passes through to that version.
    #[test]
    fn the_entry_reads_only_the_data_folder_and_the_demo() {
        let later = args(&[
            "--safe-mode",
            "--data",
            "/srv/home",
            "--an-option-of-a-later-version",
            "x",
        ]);
        assert_eq!(entry_options(&later), (folder("/srv/home"), false));
        // This program, were it the one to run, refuses what it does not know.
        assert_eq!(
            core_config(&later).err().as_deref(),
            Some("unknown option '--an-option-of-a-later-version'")
        );
        assert_eq!(
            entry_options(&args(&["--data=/srv/a", "--demo", "--data", "/srv/b"])),
            (folder("/srv/b"), true)
        );
        // A `--data` with nothing after it names no folder here; the program that runs says so.
        assert_eq!(
            entry_options(&args(&["--data=/srv/a", "--data"])).0,
            folder("/srv/a")
        );
        // A folder named from where the program was started is the same one for the version.
        assert_eq!(
            entry_options(&args(&["--data", "home"])).0,
            std::env::current_dir().unwrap().join("home")
        );
    }

    /// Where HomeSM's own updates come from is an https address, or an empty one for none; the
    /// program does not start with another.
    #[test]
    fn the_address_of_the_updates_is_checked_at_the_start() {
        let dir = std::env::temp_dir().join(format!("homesm-updates-{}", std::process::id()));
        let with = |address: &str| {
            core_config(&args(&["--data", dir.to_str().unwrap(), "--updates", address]))
                .err()
                .unwrap_or_default()
        };
        for wrong in ["http://updates.example.org", "updates.example.org", "off"] {
            assert!(
                with(wrong).starts_with("--updates takes an https address"),
                "{wrong}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(USAGE.contains("--updates \"\", never looks for updates"));
    }

    /// Developer modules are named on the command line, each with its own option, and the
    /// user their programs run as beside them; the core checks what was named.
    #[test]
    fn developer_modules_are_named_at_the_start() {
        let dir = std::env::temp_dir().join(format!("homesm-options-{}", std::process::id()));
        let cfg = core_config(&args(&[
            "--data",
            dir.to_str().unwrap(),
            "--developer-module",
            "nimbus",
            "--developer-user",
            "jars",
            "--developer-module",
            "second",
        ]))
        .unwrap();
        assert!(
            cfg.developer
                .modules
                .ends_with(&["nimbus".to_owned(), "second".to_owned()])
        );
        assert_eq!(cfg.developer.user.as_deref(), Some("jars"));
        assert_eq!(
            core_config(&args(&["--data", dir.to_str().unwrap(), "--developer-module"]))
                .err()
                .as_deref(),
            Some("--developer-module needs a value")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With a version installed, the program the machine starts gives way to it whatever else
    /// the command line holds, and gives it all of that; a developer's build and a demo run
    /// themselves.
    #[test]
    fn a_command_line_this_program_does_not_know_reaches_the_installed_version() {
        use homesm_core::update::LAUNCH_ENV;
        use homesm_core::update::state::{Stored, write};
        let dir = std::env::temp_dir().join(format!("homesm entry {}", std::process::id()));
        let release = Release {
            version: "99.0.0".into(),
            build: "abcdef0".into(),
            made: 1,
            dir: "99.0.0-abcdef0".into(),
        };
        let version = program(&dir, &release.dir);
        std::fs::create_dir_all(version.parent().unwrap()).unwrap();
        std::fs::write(&version, b"program").unwrap();
        let stored = Stored {
            installed: Some(release),
            last: None,
        };
        write(&dir, &stored).unwrap();
        let mut later = args(&[
            "--data",
            dir.to_str().unwrap(),
            "--an-option-of-a-later-version",
            "x",
        ]);
        assert!(core_config(&later).is_err());
        let entry = folder("/opt/homesm/homesm");
        for kind in [InstalledAs::Archive, InstalledAs::Image, InstalledAs::Windows] {
            let to = installed_version(&later, &entry, kind).unwrap();
            assert_eq!(to.command.get_program(), version.as_os_str());
            let given: Vec<_> = to.command.get_args().filter_map(|a| a.to_str()).collect();
            assert_eq!(given[0], "core");
            assert_eq!(&given[1..], &later[..]);
            let told: Vec<_> = to
                .command
                .get_envs()
                .map(|(name, value)| (name.to_str().unwrap(), value.unwrap().to_owned()))
                .collect();
            for (name, value) in [
                (LAUNCHED_ENV, "99.0.0-abcdef0".into()),
                (ENTRY_ENV, entry.clone().into_os_string()),
                (INSTALLED_AS_ENV, kind.as_str().into()),
                (DATA_ENV, dir.clone().into_os_string()),
            ] {
                assert!(told.contains(&(name, value)), "{name}: {told:?}");
                // All but the data folder is kept from the modules.
                assert_eq!(LAUNCH_ENV.contains(&name), name != DATA_ENV, "{name}");
            }
        }
        assert!(installed_version(&later, &entry, InstalledAs::Unknown).is_none());
        later.push("--demo".into());
        assert!(installed_version(&later, &entry, InstalledAs::Image).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every module built into this program says in `hello` how its devices
    /// are connected and which names people look for, as the core knows it
    /// before the module runs; the simulated module is turned on by no card.
    #[test]
    fn modules_say_what_the_core_knows() {
        let infos = [
            homesm_sim::info(),
            homesm_wled::info(),
            homesm_described::info(),
            homesm_shelly::info(),
            homesm_esphome::info(),
            homesm_hub::info(),
            homesm_hue::info(),
            homesm_upnp::info(),
            homesm_online::info(),
            homesm_calsync::info(),
            homesm_cast::info(),
            homesm_bluetooth::info(),
            homesm_tv::info(),
            homesm_messages::info(),
            homesm_tuya::info(),
            homesm_camera::info(),
            homesm_tasmota::info(),
            homesm_mqttdev::info(),
            homesm_printer::info(),
            homesm_commands::info(),
            homesm_influx::info(),
            homesm_homes::info(),
            homesm_phones::info(),
            homesm_smlight::info(),
            homesm_unifi::info(),
            homesm_fritz::info(),
            homesm_servers::info(),
            homesm_nettools::info(),
            homesm_charging::info(),
            homesm_smartthings::info(),
            homesm_homeconnect::info(),
            homesm_thinq::info(),
            homesm_ring::info(),
            homesm_roborock::info(),
            homesm_alexa::info(),
            homesm_spotify::info(),
            homesm_tplink::info(),
            homesm_broadlink::info(),
            homesm_p1::info(),
            homesm_solar::info(),
            homesm_cars::info(),
            homesm_ddns::info(),
        ];
        for info in infos {
            let (connects, brands) =
                homesm_core::host::known(&info.id).unwrap_or_else(|| panic!("{}", info.id));
            if info.id == "sim" {
                assert!(connects.is_empty());
            } else {
                assert_eq!(info.connects, connects, "{}", info.id);
            }
            assert_eq!(info.brands, brands, "{}", info.id);
            // Dynamic DNS keeps a name, and connects no devices.
            if info.id != "ddns" {
                assert!(!info.connects.is_empty(), "{}", info.id);
            }
            for f in &info.setup {
                if let Some(c) = &f.connects {
                    assert!(info.connects.contains(c), "{}: {}", info.id, f.id);
                }
            }
        }
    }
}
