//! `nocal agent`: the local agent companion for the nocal web app, its
//! always-on service, pairing, and the engines.

use crate::agent::ask::{
    HARNESS_IDS, engine_flag, harness_error, harness_id, harness_models, is_ready, launch_of,
    parse_engine, parse_model, pick_harness, test_harness, with_interrupt,
};
use crate::agent::origins::{
    DEFAULT_ALLOWED_ORIGINS, DEFAULT_COMPANION_PORT, PRODUCTION_APP_ORIGIN, parse_origin,
};
use crate::agent::pairing::{
    PAIR_CODE_TTL_MS, expected_pair_proof, iso_string, new_pair_code, pair_url, read_state,
    revoke_all,
};
use crate::agent::server::{CompanionOptions, start_companion};
use crate::agent::service::{
    SERVICE_FLAG, Service, ServiceDeps, ServiceError, ServiceSpec, installed_port,
    node_version_manager, platform, real_exec, service_for,
};
use crate::args::{Action, Cmd, Opt, OptMap, OptMapExt, OptValue};
use crate::auth::session::now_ms;
use crate::config::{Env, config_dir, env_value, home_dir};
use crate::context::Ctx;
use crate::errors::{
    CliError, EXIT_ERROR, EXIT_USAGE, Result, plain_error, strip_control, usage_error,
};
use crate::http::send_raw;
use crate::output::Mode;
use crate::update::{InstallMethod, install_method};
use serde_json::{Value, json};
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DESCRIPTION: &str = "Run nocal's agent through Claude Code, Codex or Gemini CLI on this computer: the companion for the nocal web app, and the engines `nocal ask` uses";

/// How long `nocal agent install` waits for the companion to answer.
const ANSWER_WAIT: Duration = Duration::from_secs(10);

// --------------------------------------------------------------- markers

/// Env vars that mark a run by an AI agent.
const AGENT_MARKERS: [&str; 6] = [
    "NOCAL_AGENT",
    "CLAUDECODE",
    "NOCAL_RUN_TOKEN",
    "NOCAL_AGENT_RUN",
    "GEMINI_CLI",
    "CODEX_SANDBOX",
];

/// The marker that says an AI agent runs this command, if any.
/// `NOCAL_AGENT=0` says a person does.
pub fn agent_run(env: &Env) -> Option<&'static str> {
    if env.get("NOCAL_AGENT").map(String::as_str) == Some("0") {
        return None;
    }
    AGENT_MARKERS
        .into_iter()
        .find(|name| env_value(env, name).is_some())
}

pub fn agent_not_allowed(command: &str, marker: &str) -> CliError {
    CliError::new(
        format!(
            "An AI agent may not run `{command}` ({marker} is set). The user runs it in a terminal."
        ),
        "agent_not_allowed",
        EXIT_USAGE,
    )
}

/// Why `nocal ask` may not run here: it would start a run inside a run.
pub fn ask_blocked_by(env: &Env) -> Option<&'static str> {
    if env_value(env, "NOCAL_AGENT_RUN").is_some() {
        return Some("NOCAL_AGENT_RUN");
    }
    if env_value(env, "NOCAL_RUN_TOKEN").is_some() {
        return Some("NOCAL_RUN_TOKEN");
    }
    None
}

pub fn refuse_in_run(env: &Env, command: &str) -> Result<()> {
    match ask_blocked_by(env) {
        None => Ok(()),
        Some(marker) => Err(CliError::new(
            format!(
                "`{command}` can't run inside a nocal agent run ({marker} is set): it would start a run inside a run."
            ),
            "agent_not_allowed",
            EXIT_USAGE,
        )),
    }
}

/// `Pen.caution`: `! text` in yellow at a terminal, plain otherwise.
pub fn caution(env: &Env, text: &str) -> String {
    if !std::io::stderr().is_terminal() {
        return text.to_string();
    }
    let color =
        env_value(env, "NO_COLOR").is_none() && env.get("TERM").map(String::as_str) != Some("dumb");
    if color {
        format!("\x1b[33m!\x1b[0m {text}")
    } else {
        format!("! {text}")
    }
}

// --------------------------------------------------------------- flags

fn parse_port(value: Option<&str>) -> Result<u16> {
    let Some(value) = value else {
        return Ok(DEFAULT_COMPANION_PORT);
    };
    let digits = !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    // "0001024" is 1024, as JavaScript's Number() reads it.
    let n = digits.then(|| value.trim_start_matches('0').parse::<u64>().unwrap_or(0));
    match n {
        Some(n) if (1024..=65535).contains(&n) => Ok(n as u16),
        _ => Err(usage_error(format!(
            "--port must be a number from 1024 to 65535: {value}"
        ))),
    }
}

/// The web app to pair with: `--app-url`, else the production web app.
fn app_origin(opts: &OptMap) -> Result<String> {
    match opts.str("appUrl") {
        Some(url) => parse_origin(url, "--app-url"),
        None => Ok(PRODUCTION_APP_ORIGIN.to_string()),
    }
}

fn allowed_origins(opts: &OptMap) -> Result<Vec<String>> {
    let mut extra = Vec::new();
    for origin in opts.list("allowOrigin") {
        extra.push(parse_origin(&origin, "--allow-origin")?);
    }
    let mut all: Vec<String> = DEFAULT_ALLOWED_ORIGINS
        .iter()
        .map(|s| s.to_string())
        .collect();
    all.push(app_origin(opts)?);
    all.extend(extra);
    let mut seen = std::collections::HashSet::new();
    all.retain(|o| seen.insert(o.clone()));
    Ok(all)
}

fn open_flag(opts: &OptMap) -> bool {
    !matches!(opts.get("open"), Some(OptValue::Bool(false)))
}

fn serve_options(cmd: Cmd) -> Cmd {
    cmd.option(Opt::new(
        "--port <port>",
        &format!("Port on 127.0.0.1 (default {DEFAULT_COMPANION_PORT})"),
    ))
    .option(Opt::new(
        "--app-url <url>",
        &format!("The nocal web app to pair with (default {PRODUCTION_APP_ORIGIN})"),
    ))
    .option(
        Opt::new(
            "--allow-origin <origin>",
            "Another web origin that may use the companion (repeatable)",
        )
        .collect(),
    )
    .option(Opt::new(
        "--no-open",
        "Print the pair link instead of opening the browser",
    ))
}

fn port_in_use(message: String) -> CliError {
    CliError::new(message, "port_in_use", EXIT_ERROR)
}

fn someone_else(port: u16) -> CliError {
    port_in_use(format!(
        "Another program is using port {port}, and it is not this nocal's agent companion. Close that program, or pick a free port with --port."
    ))
}

// --------------------------------------------------------------- pairing

struct Pair {
    code: String,
    url: String,
    expires_at: f64,
}

fn new_pair(ctx: &Ctx, opts: &OptMap, port: u16) -> Result<Pair> {
    let now = now_ms();
    let code = new_pair_code(&config_dir(&ctx.env), now)?;
    Ok(Pair {
        url: pair_url(&app_origin(opts)?, port, &code),
        code,
        expires_at: now + PAIR_CODE_TTL_MS,
    })
}

fn open_pair(ctx: &Ctx, url: &str, open: bool) {
    if open && crate::browser::open_browser(url) {
        ctx.output()
            .note("Opened nocal in your browser to pair it.");
        return;
    }
    ctx.output().note(&format!(
        "Open this link in your browser to pair nocal (it works once, for 10 minutes):\n  {url}"
    ));
}

// --------------------------------------------------------------- probing

enum Probe {
    /// Nothing listens.
    None,
    /// Something took the connection but did not answer in time.
    Hung,
    Answered {
        ok: bool,
        body: Value,
    },
}

/// GET /v1/status on `port`, as the web app, with a 2 s limit.
fn get_status(port: u16, query: &str) -> Probe {
    let url = format!("http://127.0.0.1:{port}/v1/status{query}");
    let headers = vec![("Origin".to_string(), PRODUCTION_APP_ORIGIN.to_string())];
    match send_raw("GET", &url, &headers, None, 2_000) {
        Err(crate::http::SendError::Timeout) => Probe::Hung,
        Err(_) => Probe::None,
        Ok(mut raw) => {
            let mut bytes = Vec::new();
            if let Err(e) = raw.body.read_to_end(&mut bytes)
                && e.kind() == std::io::ErrorKind::TimedOut
            {
                return Probe::Hung;
            }
            let body = crate::js::parse(&String::from_utf8_lossy(&bytes))
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            Probe::Answered {
                ok: (200..300).contains(&raw.status),
                body,
            }
        }
    }
}

/// The version of the nocal companion on `port`, or None when none answers.
fn probe_companion(port: u16) -> Option<String> {
    match get_status(port, "") {
        Probe::Answered { ok: true, body } if body["companion"] == "nocal" => Some(
            body["version"]
                .as_str()
                .map(strip_control)
                .unwrap_or_default(),
        ),
        _ => None,
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Listener {
    Ours,
    Other,
    Nothing,
}

/// Who listens on `port`: ours only when it proves it holds pair code `code`.
fn check_listener(port: u16, code: &str) -> Listener {
    let nonce = crate::js::base64url_encode(&crate::auth::pkce::random_bytes(16));
    let (ok, body) = match get_status(port, &format!("?pairNonce={nonce}")) {
        Probe::None => return Listener::Nothing,
        Probe::Hung => return Listener::Other,
        Probe::Answered { ok, body } => (ok, body),
    };
    let want = expected_pair_proof(code, &nonce);
    let holds = match (&want, body["pairProofs"].as_array()) {
        (Some(want), Some(proofs)) => proofs.iter().any(|p| p.as_str() == Some(want)),
        _ => false,
    };
    if ok && body["companion"] == "nocal" && holds {
        Listener::Ours
    } else {
        Listener::Other
    }
}

fn wait_for_listener(port: u16, code: &str, limit: Duration) -> Listener {
    let deadline = Instant::now() + limit;
    loop {
        let who = check_listener(port, code);
        if who != Listener::Nothing || Instant::now() >= deadline {
            return who;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

// --------------------------------------------------------------- serve

fn serve(ctx: &Ctx, opts: &OptMap) -> Result<()> {
    let port = parse_port(opts.str("port"))?;
    let origins = allowed_origins(opts)?;
    let dir = config_dir(&ctx.env);
    // In the user's own config folder (0700), never the shared /tmp.
    let runs_dir = dir.join("agent-runs");
    crate::private_file::ensure_private_dir(&runs_dir)?;
    let out = ctx.output();
    let log = move |line: &str| {
        crate::output::write_stderr(&format!("[{}] {line}\n", iso_string(now_ms())));
    };
    let service = opts.flag("service");
    let (env, globals) = (ctx.env.clone(), ctx.globals.clone());

    let companion = match start_companion(CompanionOptions {
        port,
        config_dir: dir.clone(),
        allowed_origins: origins.clone(),
        api_urls: vec![ctx.endpoints()?.api_url],
        runs_dir: runs_dir.clone(),
        work_dir: None,
        work_dirs: Arc::new(nocal_harness::recent_work_dirs),
        version: crate::http::VERSION.to_string(),
        detect: Arc::new(nocal_harness::detect),
        locate: Arc::new(|h: nocal_harness::Harness| nocal_harness::which(h.program())),
        default_model: Arc::new(nocal_harness::default_model),
        now: now_ms,
        max_runs: 1,
        log: Arc::new(log),
        // A fresh client per request, with this profile's saved login and
        // API URL, so a login or refresh after start is picked up.
        api: Arc::new(move || Ctx::new(env.clone(), globals.clone()).api()),
        prompter: Arc::new(crate::agent::prompt::NativePrompter),
        prompt_timeout: crate::agent::prompt::PROMPT_TIMEOUT,
        redeem_timeout: crate::agent::account::REDEEM_BUDGET,
    }) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            // Under a service, a nocal companion on the port is not a
            // failure: exit 0, so the service manager does not start this
            // one again and again.
            if service && probe_companion(port).is_some() {
                log(&format!(
                    "another nocal agent companion already listens on port {port}; this one exits"
                ));
                return Ok(());
            }
            return Err(port_in_use(format!(
                "Port {port} is in use. If the companion already runs in the background, see `nocal agent status`. Otherwise pick a free port with --port."
            )));
        }
        Err(e) => return Err(plain_error(e.to_string())),
    };
    // Only after the port is ours: a second companion that lost the port
    // must not stop the first one's runs.
    let stopped = nocal_harness::stop_leftover_runs(&runs_dir);
    if stopped > 0 {
        log(&format!("stopped {stopped} leftover run(s)"));
    }

    // Pair on the first start, so `nocal agent serve` alone is enough.
    let paired = !read_state(&dir)?.tokens.is_empty();
    let pair = if !paired && open_flag(opts) && !service {
        Some(new_pair(ctx, opts, companion.port)?.url)
    } else {
        None
    };
    let url = format!("http://127.0.0.1:{}", companion.port);
    let result = json!({
        "url": url,
        "port": companion.port,
        "allowed_origins": origins,
        "pair_url": pair,
    });
    out.result(&result, |r| {
        let list: Vec<String> = r["allowed_origins"]
            .as_array()
            .into_iter()
            .flatten()
            .map(crate::js::to_js_string)
            .collect();
        format!(
            "nocal agent companion listening on {url}\nAllowed pages: {}\nPress Ctrl-C to stop.",
            list.join(", ")
        )
    });
    if let Some(pair) = &pair {
        open_pair(ctx, pair, true);
    }

    crate::signals::wait_for_stop();
    log("stopping");
    companion.close();
    Ok(())
}

// --------------------------------------------------------------- service

#[cfg(unix)]
fn uid() -> u32 {
    // SAFETY: getuid has no preconditions.
    unsafe { libc::getuid() }
}

#[cfg(not(unix))]
fn uid() -> u32 {
    0
}

/// The always-on service for this OS, or None.
pub fn companion_service(ctx: &Ctx) -> Option<Service> {
    service_for(
        platform(),
        ServiceDeps {
            home: home_dir(&ctx.env),
            env: ctx.env.clone(),
            uid: uid(),
            exec: Box::new(real_exec),
            is_companion: Box::new(|port| probe_companion(port).is_some()),
            sleep: std::thread::sleep,
        },
    )
}

fn binary_install() -> &'static str {
    if platform() == "win32" {
        "In PowerShell: irm https://nocal.app/install.ps1 | iex"
    } else {
        "curl -fsSL https://nocal.app/install.sh | sh"
    }
}

/// Why `nocal agent install` refuses to run from npx's cache.
pub const NPX_SERVICE: &str = "This nocal runs from the npx cache. Install it first (`npm install -g @nocal/cli`), then run `nocal agent install`.";

/// Why `nocal agent install` refuses to run from a pnpm install.
pub fn pnpm_service() -> String {
    format!(
        "This nocal comes from pnpm, which keeps it at a path that changes with each update, so the companion would stop starting. Install nocal with npm (`npm install -g @nocal/cli`) or without npm ({}), then run `nocal agent install`.",
        binary_install()
    )
}

fn install_failed(message: String) -> CliError {
    CliError::new(message, "install_failed", EXIT_ERROR)
}

/// What `install_companion` did.
pub struct CompanionInstalled {
    pub output: Value,
    /// A warning for the person, or None.
    pub warning: Option<String>,
}

/// Registers and starts the always-on service, then checks that this
/// nocal's companion answers. It makes a new pair code
/// (`output.pair_url`) and prints nothing. With `reuse`, a registered
/// companion that answers is kept as it is.
pub fn install_companion(
    ctx: &Ctx,
    opts: &OptMap,
    service: &Service,
    reuse: bool,
) -> Result<CompanionInstalled> {
    let port = parse_port(opts.str("port"))?;
    let origins = allowed_origins(opts)?;
    let exe = std::env::current_exe()
        .map_err(|e| install_failed(format!("Could not find the nocal program: {e}")))?;
    let exe = exe.display().to_string();
    // The service runs this file. From npm it is the program in the
    // per-platform package (`@nocal/cli-<os>-<cpu>/bin/nocal`), not the
    // Node.js launcher: that path stays the same when npm updates nocal, and
    // the service does not need Node.js. npx's cache can be deleted, and
    // pnpm's path changes with each version, so no service runs from either.
    match install_method(&exe) {
        InstallMethod::Npx => return Err(install_failed(NPX_SERVICE.into())),
        InstallMethod::Pnpm | InstallMethod::PnpmProject => {
            return Err(install_failed(pnpm_service()));
        }
        _ => {}
    }
    let mut args = vec![exe.clone()];
    let manager = node_version_manager(&exe);

    if ctx.globals.str("apiUrl").is_some() {
        args.push("--api-url".into());
        args.push(ctx.endpoints()?.api_url);
    }
    // The companion uses this profile's settings (its api_url), like this command.
    let profile = ctx.profile()?;
    if ctx.globals.contains_key("profile") || env_value(&ctx.env, "NOCAL_PROFILE").is_some() {
        args.push("--profile".into());
        args.push(profile);
    }
    let app = app_origin(opts)?;
    args.extend(["agent", "serve", SERVICE_FLAG, "--no-open", "--port"].map(String::from));
    args.push(port.to_string());
    if opts.str("appUrl").is_some() {
        args.push("--app-url".into());
        args.push(app.clone());
    }
    for origin in &origins {
        if !DEFAULT_ALLOWED_ORIGINS.contains(&origin.as_str()) && *origin != app {
            args.push("--allow-origin".into());
            args.push(origin.clone());
        }
    }

    let mut env: Vec<(String, String)> = Vec::new();
    // On macOS and Linux the service starts with a short PATH, so it gets
    // the PATH of the shell that ran install. Windows tasks get the user's
    // own PATH at logon.
    if platform() != "win32" {
        let path = env_value(&ctx.env, "PATH").unwrap_or("/usr/bin:/bin:/usr/sbin:/sbin");
        env.push(("PATH".into(), path.into()));
    }
    for key in ["NOCAL_CONFIG_DIR", "NOCAL_API_URL", "XDG_CONFIG_HOME"] {
        if let Some(value) = env_value(&ctx.env, key) {
            env.push((key.into(), value.into()));
        }
    }

    // Who has the port now? Our service's companion is fine (it is
    // replaced); anything else is not.
    let pair = new_pair(ctx, opts, port)?;
    let before = check_listener(port, &pair.code);
    let own_service = before == Listener::Ours
        && service.registered()
        && installed_port(&service.file) == Some(u32::from(port));
    if before == Listener::Other {
        return Err(someone_else(port));
    }
    if before == Listener::Ours && !own_service {
        return Err(port_in_use(format!(
            "A nocal agent companion already runs on port {port}, outside the {} (`nocal agent serve` in a terminal). Stop it with Ctrl-C, then run this again.",
            service.kind.display_name()
        )));
    }

    let running = if reuse && own_service {
        true
    } else {
        let spec = ServiceSpec {
            program_arguments: args,
            env,
        };
        if let Err(error) = service.install(&spec) {
            if let ServiceError::NoSystemd(message) = &error {
                return Err(install_failed(message.clone()));
            }
            let _ = service.uninstall();
            let why = error.message().trim_end_matches('.').to_string();
            return Err(install_failed(format!(
                "Could not set up the {}: {why}. Fix that, then run `nocal agent install` again.",
                service.kind.display_name()
            )));
        }
        match wait_for_listener(port, &pair.code, ANSWER_WAIT) {
            Listener::Other => {
                // Something took the port while the service started.
                let _ = service.uninstall();
                return Err(someone_else(port));
            }
            who => who == Listener::Ours,
        }
    };

    let output = json!({
        "registered": true,
        "service": service.kind.as_str(),
        "service_name": service.name,
        "service_file": service.file.display().to_string(),
        "log_file": service.log.display().to_string(),
        "port": port,
        "running": running,
        "pair_url": pair.url,
        "node_version_manager": manager,
    });
    let warning = manager.map(|m| {
        format!(
            "nocal is installed here in the folder of a Node.js that {m} manages ({exe}). The background service keeps that path, so removing that Node version, or installing nocal again under another one, can stop it from starting. The nocal binary avoids this. {}",
            binary_install()
        )
    });
    Ok(CompanionInstalled { output, warning })
}

/// The caution when the companion did not answer after install.
pub fn not_answering(output: &Value) -> String {
    format!(
        "The companion did not answer on port {} yet. Check its log: {}. If another program uses that port, run `nocal agent status`.",
        output["port"],
        crate::js::to_js_string(&output["log_file"])
    )
}

fn install(ctx: &Ctx, opts: &OptMap) -> Result<()> {
    // It changes what starts at login, so only the person runs it.
    if let Some(marker) = agent_run(&ctx.env) {
        return Err(agent_not_allowed("nocal agent install", marker));
    }
    let Some(service) = companion_service(ctx) else {
        return Err(install_failed(
            "`nocal agent install` works on macOS, Linux and Windows only. Run `nocal agent serve` instead.".into(),
        ));
    };
    let done = install_companion(ctx, opts, &service, false)?;
    let out = ctx.output();
    if let Some(warning) = &done.warning {
        out.note(&caution(&ctx.env, warning));
    }
    out.result(&done.output, |r| {
        let running = r["running"] == true;
        let mut lines = vec![
            if running {
                "Installed the nocal agent companion. It starts at login and stays on."
            } else {
                "Registered the nocal agent companion to start at login."
            }
            .to_string(),
            format!(
                "  {}: {}",
                service.kind.display_name(),
                crate::js::to_js_string(&r["service_file"])
            ),
            format!("  Log: {}", crate::js::to_js_string(&r["log_file"])),
        ];
        if running {
            lines.push(format!("  Listening on http://127.0.0.1:{}", r["port"]));
        }
        lines.join("\n")
    });
    if done.output["running"] != true {
        out.note(&caution(&ctx.env, &not_answering(&done.output)));
    }
    open_pair(
        ctx,
        done.output["pair_url"].as_str().unwrap_or_default(),
        open_flag(opts),
    );
    Ok(())
}

fn uninstall(ctx: &Ctx, opts: &OptMap) -> Result<()> {
    if let Some(marker) = agent_run(&ctx.env) {
        return Err(agent_not_allowed("nocal agent uninstall", marker));
    }
    let Some(service) = companion_service(ctx) else {
        return Err(usage_error(
            "`nocal agent uninstall` works on macOS, Linux and Windows. Stop `nocal agent serve` with Ctrl-C.",
        ));
    };
    let was = service
        .uninstall()
        .map_err(|e| plain_error(e.message().to_string()))?;
    let keep = opts.flag("keepPairing");
    let removed = if keep {
        0
    } else {
        revoke_all(&config_dir(&ctx.env))?
    };
    let result = json!({
        "was_registered": was,
        "service": service.kind.as_str(),
        "service_name": service.name,
        "service_file": service.file.display().to_string(),
        "pairings_removed": removed,
    });
    ctx.output().result(&result, |r| {
        [
            if r["was_registered"] == true {
                "Removed the nocal agent companion. It no longer starts at login.".to_string()
            } else {
                "The nocal agent companion was not registered.".to_string()
            },
            if keep {
                "Kept the paired browsers.".to_string()
            } else {
                format!("Removed {} paired browser(s).", r["pairings_removed"])
            },
        ]
        .join("\n")
    });
    Ok(())
}

fn status(ctx: &Ctx, opts: &OptMap) -> Result<()> {
    let service = companion_service(ctx);
    let registered = service.as_ref().is_some_and(Service::registered);
    // The port the service runs on, unless --port names another.
    let port: u32 = match opts.str("port") {
        Some(p) => u32::from(parse_port(Some(p))?),
        None => service
            .as_ref()
            .and_then(|s| installed_port(&s.file))
            .unwrap_or(u32::from(DEFAULT_COMPANION_PORT)),
    };
    let version = u16::try_from(port).ok().and_then(probe_companion);
    let tokens = read_state(&config_dir(&ctx.env))?.tokens.len();
    let path = |p: &Path| p.display().to_string();
    let url = format!("http://127.0.0.1:{port}");
    let result = json!({
        "registered": registered,
        "service": service.as_ref().map(|s| s.kind.as_str()),
        "service_name": service.as_ref().map(|s| s.name),
        "service_file": service.as_ref().map(|s| path(&s.file)),
        "log_file": service.as_ref().map(|s| path(&s.log)),
        "running": version.is_some(),
        "url": url,
        "port": port,
        "version": version.clone().filter(|v| !v.is_empty()),
        "paired": tokens > 0,
        "pairings": tokens,
    });
    ctx.output().result(&result, |r| {
        let s = |k: &str| crate::js::to_js_string(&r[k]);
        let always = match &service {
            Some(svc) if registered => format!(
                "Always on: yes ({}: {})",
                svc.kind.display_name(),
                s("service_file")
            ),
            _ => "Always on: no. Run `nocal agent install` to start it at login.".to_string(),
        };
        let running = if r["running"] == true {
            let v = r["version"]
                .as_str()
                .map(|v| format!(" (nocal {v})"))
                .unwrap_or_default();
            format!("Running: yes, on {url}{v}")
        } else if registered {
            format!(
                "Running: no, nothing answers on {url}. Check the log: {}",
                s("log_file")
            )
        } else {
            format!("Running: no, nothing answers on {url}.")
        };
        let paired = if tokens > 0 {
            format!("Paired: {tokens} browser(s). To connect another browser: nocal agent pair")
        } else {
            "Paired: no. To connect a browser: nocal agent pair".to_string()
        };
        [always, running, paired].join("\n")
    });
    Ok(())
}

fn unpair(ctx: &Ctx) -> Result<()> {
    let removed = revoke_all(&config_dir(&ctx.env))?;
    ctx.output()
        .result(&json!({ "pairings_removed": removed }), |r| {
            format!(
                "Removed {} paired browser(s). Run `nocal agent pair` to pair again.",
                r["pairings_removed"]
            )
        });
    Ok(())
}

fn pair(ctx: &Ctx, opts: &OptMap) -> Result<()> {
    let port = parse_port(opts.str("port"))?;
    let made = new_pair(ctx, opts, port)?;
    // The check the web app makes before it sends the code.
    let who = check_listener(port, &made.code);
    if who == Listener::Other {
        return Err(someone_else(port));
    }
    let result = json!({ "pair_url": made.url, "expires_at": iso_string(made.expires_at) });
    ctx.output().result(&result, |_| {
        "Made a new pair code. It works once, for 10 minutes.".into()
    });
    if who == Listener::Nothing {
        ctx.output().note(&caution(
            &ctx.env,
            &format!(
                "Nothing answers on port {port}. Start the companion (`nocal agent install`), then open this link to pair:\n  {}",
                made.url
            ),
        ));
        return Ok(());
    }
    open_pair(ctx, &made.url, open_flag(opts));
    Ok(())
}

// --------------------------------------------------------------- engines

/// The folder for ask and test runs. Not the companion's folder: its sweep
/// stops every leftover run there. This sweep removes only runs whose
/// nocal process is gone, since other terminals may be running asks.
pub fn ask_runs_dir(ctx: &Ctx) -> Result<PathBuf> {
    let dir = config_dir(&ctx.env).join("ask-runs");
    crate::private_file::ensure_private_dir(&dir)?;
    nocal_harness::stop_dead_owner_runs(&dir);
    Ok(dir)
}

fn engines(ctx: &Ctx, opts: &OptMap) -> Result<()> {
    let ids = match opts.str("engine") {
        Some(e) => vec![parse_engine(e)?],
        None => HARNESS_IDS.to_vec(),
    };
    // Checked in parallel: each check may take a few seconds.
    let checks: Vec<_> = ids
        .iter()
        .map(|h| {
            let h = *h;
            std::thread::spawn(move || nocal_harness::check_harness(h))
        })
        .collect();
    let found: Vec<nocal_harness::LocalHarness> = checks
        .into_iter()
        .zip(&ids)
        .map(|(c, h)| {
            c.join().unwrap_or_else(|_| nocal_harness::LocalHarness {
                id: *h,
                name: h.name(),
                path: None,
                version: None,
                logged_in: None,
                default_model: None,
                problems: vec![],
            })
        })
        .collect();
    let items: Vec<Value> = found
        .iter()
        .map(|h| {
            json!({
                "executor": harness_id(h.id),
                "flag": engine_flag(h.id),
                "name": h.name,
                "installed": h.path.is_some(),
                "logged_in": h.logged_in,
                "ready": is_ready(h),
                "path": h.path,
                "version": h.version,
                "models": harness_models(h.id),
                "problems": h.problems.iter().map(|p| json!({"text": p.text, "fix": p.fix})).collect::<Vec<_>>(),
            })
        })
        .collect();
    ctx.output()
        .result(&json!({ "items": items, "next": null }), |out| {
            out["items"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|a| {
                    let flag = a["flag"].as_str().unwrap_or_default();
                    let name = a["name"].as_str().unwrap_or_default();
                    let state = if a["installed"] != true {
                        "not installed".to_string()
                    } else if a["ready"] == true {
                        match a["version"].as_str().filter(|v| !v.is_empty()) {
                            Some(v) => format!("ready, v{}", strip_control(v)),
                            None => "ready".into(),
                        }
                    } else {
                        "not ready".into()
                    };
                    let models: Vec<&str> = a["models"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    let models = if models.is_empty() {
                        "any model id".to_string()
                    } else {
                        models.join(", ")
                    };
                    let mut lines = vec![
                        format!("{flag:<7} {name:<12} {state}"),
                        format!("        models: {models}"),
                    ];
                    for p in a["problems"].as_array().into_iter().flatten() {
                        lines.push(format!(
                            "        {} {}",
                            strip_control(p["text"].as_str().unwrap_or_default()),
                            strip_control(p["fix"].as_str().unwrap_or_default())
                        ));
                    }
                    lines.join("\n")
                })
                .collect::<Vec<_>>()
                .join("\n")
        });
    Ok(())
}

/// `nocal agent test`. A failed run prints `{ok:false,...}` with --json and
/// exits 1; at a terminal it prints the error.
fn test(ctx: &Ctx, opts: &OptMap) -> Result<()> {
    refuse_in_run(&ctx.env, "nocal agent test")?;
    let model = parse_model(opts.str("model"))?;
    let wanted = opts.str("engine").map(parse_engine).transpose()?;
    let h = pick_harness(wanted, &nocal_harness::check_harness)?;
    let launch = launch_of(h.id, nocal_harness::which(h.id.program()))?;
    let out = ctx.output();
    if out.mode == Mode::Human && std::io::stderr().is_terminal() {
        out.note(&format!("Testing {} with one tiny prompt...", h.name));
    }
    let runs = ask_runs_dir(ctx)?;
    let control = nocal_harness::RunControl::new();
    let result = with_interrupt(&control, || {
        test_harness(
            h.id,
            model,
            h.default_model.clone(),
            launch,
            &runs,
            &control,
        )
    });
    let ok = result["ok"] == true;
    if !ok && out.mode != Mode::Human {
        out.json(&result);
        return Err(CliError::silent_exit(EXIT_ERROR));
    }
    if !ok {
        let code = result["error_code"].as_str().unwrap_or("harness_failed");
        let fix = if code == "harness_not_logged_in" {
            format!(" {}", h.id.login_fix())
        } else {
            String::new()
        };
        let error = result["error"].as_str().unwrap_or("no answer");
        let mut fields = serde_json::Map::new();
        fields.insert("executor".into(), json!(harness_id(h.id)));
        fields.insert("seconds".into(), result["seconds"].clone());
        return Err(harness_error(
            code,
            format!("{} could not run headless: {error}{fix}", h.name),
            Some(fields),
        ));
    }
    out.result(&result, |r| {
        format!(
            "{} runs headless ({} s). It answered: {}",
            crate::js::to_js_string(&r["name"]),
            crate::js::to_js_string(&r["seconds"]),
            strip_control(r["answer"].as_str().unwrap_or_default())
        )
    });
    Ok(())
}

// --------------------------------------------------------------- command

pub fn command() -> Cmd {
    let mut group = Cmd::new("agent", DESCRIPTION);
    group.commands = vec![
        serve_options(Cmd::new(
            "serve",
            "Run the local agent companion in this terminal (127.0.0.1 only)",
        ))
        .option(Opt::new(SERVICE_FLAG, "Started by the login service").hide_help())
        .action(Action::Run(|ctx, _, opts| serve(ctx, opts))),
        serve_options(Cmd::new(
            "install",
            "Keep the companion always on (starts at login on macOS, Linux and Windows), then pair the web app",
        ))
        .action(Action::Run(|ctx, _, opts| install(ctx, opts))),
        Cmd::new(
            "uninstall",
            "Stop the always-on companion, remove its login service and its pairings",
        )
        .option(Opt::new("--keep-pairing", "Keep the paired browsers"))
        .action(Action::Run(|ctx, _, opts| uninstall(ctx, opts))),
        Cmd::new(
            "status",
            "Show whether the companion starts at login, is running and is paired",
        )
        .option(Opt::new(
            "--port <port>",
            &format!(
                "The companion's port (default: the installed one, else {DEFAULT_COMPANION_PORT})"
            ),
        ))
        .action(Action::Run(|ctx, _, opts| status(ctx, opts))),
        Cmd::new("unpair", "Remove every paired browser and any open pair code")
            .action(Action::Run(|ctx, _, _| unpair(ctx))),
        Cmd::new(
            "pair",
            "Pair the web app with the running companion (opens a one-time link)",
        )
        .option(Opt::new(
            "--port <port>",
            &format!("The companion's port (default {DEFAULT_COMPANION_PORT})"),
        ))
        .option(Opt::new(
            "--app-url <url>",
            &format!("The nocal web app to pair (default {PRODUCTION_APP_ORIGIN})"),
        ))
        .option(Opt::new(
            "--no-open",
            "Print the pair link instead of opening the browser",
        ))
        .action(Action::Run(|ctx, _, opts| pair(ctx, opts))),
        Cmd::new(
            "engines",
            "List the engines `nocal ask` can use (Claude Code, Codex, Gemini CLI): installed, logged in, ready, and their models",
        )
        .option(Opt::new(
            "--engine <name>",
            "Only this engine: claude, codex or gemini",
        ))
        .action(Action::Run(|ctx, _, opts| engines(ctx, opts))),
        Cmd::new(
            "test",
            "Check that an engine runs headless: one tiny prompt, one small model call; never calls nocal",
        )
        .option(Opt::new(
            "--engine <name>",
            "The engine: claude, codex or gemini (default: the first ready one)",
        ))
        .option(Opt::new(
            "--model <name>",
            "The model the engine uses (default: its own)",
        ))
        .action(Action::Run(|ctx, _, opts| test(ctx, opts))),
    ];
    group
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Env {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn markers() {
        assert_eq!(agent_run(&env(&[("CLAUDECODE", "1")])), Some("CLAUDECODE"));
        assert_eq!(
            agent_run(&env(&[("CLAUDECODE", "1"), ("NOCAL_AGENT", "0")])),
            None
        );
        assert_eq!(agent_run(&env(&[("CLAUDECODE", "")])), None);
        assert_eq!(ask_blocked_by(&env(&[("NOCAL_AGENT", "1")])), None);
        assert_eq!(
            ask_blocked_by(&env(&[("NOCAL_RUN_TOKEN", "x"), ("NOCAL_AGENT_RUN", "1")])),
            Some("NOCAL_AGENT_RUN")
        );
    }

    #[test]
    fn ports() {
        assert_eq!(parse_port(None).unwrap(), 47821);
        assert_eq!(parse_port(Some("1024")).unwrap(), 1024);
        assert_eq!(parse_port(Some("065535")).unwrap(), 65535);
        for bad in ["80", "65536", "", "12a4", "-1", "99999999999999999999999"] {
            assert_eq!(
                parse_port(Some(bad)).unwrap_err().message,
                format!("--port must be a number from 1024 to 65535: {bad}")
            );
        }
    }
}
