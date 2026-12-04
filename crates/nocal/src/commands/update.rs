//! `nocal update` (port of `src/commands/update.ts`): replace the one-file
//! binary (checksum, then a `--version` run, then a rename), or update an
//! npm install with npm.

use crate::agent::service::Service;
use crate::args::{Action, Cmd, OptMap};
use crate::commands::agent::{agent_run, companion_service};
use crate::config::{LONG_TIMEOUT_SECONDS, env_value};
use crate::context::Ctx;
use crate::errors::Result;
use crate::http::VERSION;
use crate::output::{Mode, Output, write_stdout};
use crate::style::Pen;
use crate::update::{
    Check, Host, InstallMethod, NPM_UPDATE, NPX_LATEST, PNPM_PROJECT_UPDATE, PNPM_UPDATE,
    agent_not_allowed, build_name, check_path, fetch_newest, get_from_site, gunzip_build,
    install_method, is_link, is_program, newer, now_seconds, npm_forwarders, parse_version_output,
    ran_file, refusal, release_file_url, replace_file, run_program, save_check, sha256_hex,
    sum_for, update_failed, update_site,
};
use serde_json::json;
use std::cell::{Cell, OnceCell};
use std::io::{BufRead, IsTerminal};
use std::path::Path;
use std::time::Duration;

const AFTER_HELP: &str = "
A nocal from install.sh or install.ps1 downloads the newest build from
https://nocal.app (or NOCAL_UPDATE_SITE), gzip-compressed when the release
has it, checks it against the release's SHA256SUMS, runs it once, and only
then puts it in place of this file.
Nothing changes when a step fails.

After an update, a registered agent companion (nocal agent install) is
restarted, so it runs the new nocal.

A nocal from npm updates with npm:

  npm install -g @nocal/cli@latest

At a terminal, nocal offers to run that for you. On Windows it only
prints the command: npm can't replace a nocal.exe that is running.

An AI agent may not run this command (error code agent_not_allowed).";

pub fn command() -> Cmd {
    Cmd::new(
        "update",
        "Get the newest nocal and put it in place of this one",
    )
    .after(AFTER_HELP)
    .action(Action::Run(run))
}

/// `nocal update --json` output. Public contract: add fields only.
fn output(newest: &str, updated: bool, method: InstallMethod) -> serde_json::Value {
    json!({ "version": newest, "was": VERSION, "updated": updated, "method": method.as_str() })
}

fn run(ctx: &Ctx, _: &[Vec<String>], _: &OptMap) -> Result<()> {
    run_update(ctx, &Host::current())
}

pub fn run_update(ctx: &Ctx, host: &Host) -> Result<()> {
    if let Some(marker) = agent_run(&ctx.env) {
        return Err(agent_not_allowed("nocal update", marker));
    }
    let out = ctx.output();
    let pen = Pen::stdout(&ctx.env);
    let method = install_method(&host.exec_path);
    if method == InstallMethod::Npx {
        // npx's cache is not an install: replacing it would change nothing the person runs next.
        return Err(update_failed(format!(
            "This nocal runs from npx (or pnpm dlx, yarn dlx or bunx), so there is nothing to update. Run the newest with {NPX_LATEST}, or install it: {NPM_UPDATE}"
        )));
    }
    if method == InstallMethod::Source {
        return Err(update_failed(format!(
            "This nocal runs from a source checkout ({}). Update it with git pull, then cargo build --release.",
            host.exec_path
        )));
    }
    let site = update_site(&ctx.env)?;
    let mut build = None;
    if method == InstallMethod::Binary {
        // Check before any download: a link or a read-only file can't be replaced.
        let ran = ran_file(host, env_value(&ctx.env, "PATH"));
        for file in [ran.as_deref(), Some(host.exec_path.as_str())]
            .into_iter()
            .flatten()
        {
            if (file == host.exec_path || is_link(file))
                && let Some(why) = refusal(file)
            {
                return Err(update_failed(why));
            }
        }
        build = Some(build_name(&host.platform, &host.arch).ok_or_else(|| {
            update_failed(format!(
                "There is no nocal build for this computer ({} {}).",
                host.platform, host.arch
            ))
        })?);
    }

    let timeout = ctx.timeout_ms()?;
    let Some(newest) = fetch_newest(&site, timeout)? else {
        return Err(update_failed(format!(
            "{site} did not send a nocal version. Try again later."
        )));
    };
    save_check(
        &check_path(&ctx.env),
        &Check {
            checked: now_seconds(),
            newest: newest.clone(),
            tried: 0.0,
        },
    );

    if !newer(&newest, VERSION) {
        out.result(&output(&newest, false, method), |_| {
            pen.ok(&format!("nocal {VERSION} is the newest."))
        });
        return Ok(());
    }

    if method.pnpm() {
        // pnpm owns these files too, and nocal does not run pnpm.
        let (from, command) = if method == InstallMethod::PnpmProject {
            (
                "a pnpm project. In that project, update it with:",
                PNPM_PROJECT_UPDATE,
            )
        } else {
            ("pnpm. Update it with:", PNPM_UPDATE)
        };
        out.result(&output(&newest, false, method), |_| {
            format!(
                "{}\n{}",
                pen.caution(&format!(
                    "nocal {newest} is out (you have {VERSION}). This nocal came from {from}"
                )),
                pen.cmd(command)
            )
        });
        return Ok(());
    }

    if method == InstallMethod::Npm {
        if npm_update(ctx, host, &out, &newest, &pen)? {
            restart_companion(ctx, companion(ctx, &host.exec_path).as_ref());
        }
        return Ok(());
    }

    let name = build.unwrap_or_default();
    let long = timeout.max((LONG_TIMEOUT_SECONDS * 1000.0) as u64);
    let sums_reply = get_from_site(&release_file_url(&site, "SHA256SUMS", &newest), timeout)?;
    let sums = if sums_reply.ok() {
        sums_reply.text()
    } else {
        String::new()
    };
    let bytes = match download_gzip(&site, &name, &newest, &sums, long)? {
        Some(bytes) => bytes,
        None => download_raw(&site, &name, &newest, &sums, long)?,
    };

    let check = |file: &str| -> Result<()> {
        let (code, stdout) =
            run_program(file, &["--version"], false, Some(Duration::from_secs(30)));
        let said = crate::js::trim(&stdout);
        if code != 0 || parse_version_output(said).as_deref() != Some(newest.as_str()) {
            return Err(update_failed(if code == -1 {
                "The new nocal did not run on this computer. Nothing was changed.".to_string()
            } else {
                format!(
                    "The new nocal did not run as it should (it said {}). Nothing was changed.",
                    crate::js::stringify(&json!(crate::js::utf16_prefix(said, 80)))
                )
            }));
        }
        Ok(())
    };
    // Looked up once the new build has passed its check, so a failed
    // update never asks the service manager anything.
    let service: OnceCell<Option<Service>> = OnceCell::new();
    // Windows: the companion may still run from nocal.exe.old, which can't
    // be removed while it runs. Stop it just before the swap; it starts again below.
    let stopped = Cell::new(false);
    let stop = || {
        if let Some(service) = service.get_or_init(|| companion(ctx, &host.exec_path))
            && service.can_stop()
        {
            stopped.set(true);
            let _ = service.stop();
        }
    };
    if let Err(err) = replace_file(&host.exec_path, &bytes, &host.platform, &check, Some(&stop)) {
        // The update failed after the companion was stopped: start it again.
        if stopped.get() {
            restart_companion(ctx, service.get().and_then(Option::as_ref));
        }
        return Err(err);
    }
    let service = service.get_or_init(|| companion(ctx, &host.exec_path));
    out.result(&output(&newest, true, method), |_| {
        pen.ok(&format!("Updated nocal from {VERSION} to {newest}."))
    });
    restart_companion(ctx, service.as_ref());
    Ok(())
}

/// The build from its `.gz` file, checked against SHA256SUMS and unpacked.
/// None when the release has no `.gz` (a release before 0.2.3), the site
/// does not serve it, or it does not unpack to a program: then the caller
/// gets the raw build.
fn download_gzip(
    site: &str,
    name: &str,
    version: &str,
    sums: &str,
    long: u64,
) -> Result<Option<Vec<u8>>> {
    let gz_name = format!("{name}.gz");
    let Some(want) = sum_for(sums, &gz_name) else {
        return Ok(None);
    };
    let reply = get_from_site(&release_file_url(site, &gz_name, version), long)?;
    if reply.status == 404 {
        return Ok(None);
    }
    if !reply.ok() {
        return Err(update_failed(format!(
            "Can't get nocal from {site} (HTTP {}). Try again later.",
            reply.status
        )));
    }
    if want != sha256_hex(&reply.body) {
        return Err(update_failed(format!(
            "The nocal build from {site} does not match its SHA256SUMS. Nothing was changed. Try again later."
        )));
    }
    // The .gz matched its checksum, so a failed unpack is this program's
    // gzip code, not a bad download: get the raw build, checked on its own.
    Ok(gunzip_build(&reply.body).filter(|b| is_program(b)))
}

/// The raw (not compressed) build, checked against SHA256SUMS.
fn download_raw(site: &str, name: &str, version: &str, sums: &str, long: u64) -> Result<Vec<u8>> {
    let reply = get_from_site(&release_file_url(site, name, version), long)?;
    if reply.status == 404 {
        return Err(update_failed(format!(
            "{site} has no nocal build for this computer ({name})."
        )));
    }
    if !reply.ok() {
        return Err(update_failed(format!(
            "Can't get nocal from {site} (HTTP {}). Try again later.",
            reply.status
        )));
    }
    if !is_program(&reply.body) {
        return Err(update_failed(format!(
            "{site} did not send a nocal program. Nothing was changed."
        )));
    }
    let Some(want) = sum_for(sums, name) else {
        return Err(update_failed(format!(
            "{site} has no checksum for {name}. Nothing was changed. Try again later."
        )));
    };
    if want != sha256_hex(&reply.body) {
        return Err(update_failed(format!(
            "The nocal build from {site} does not match its SHA256SUMS. Nothing was changed. Try again later."
        )));
    }
    Ok(reply.body)
}

/// The registered agent companion service, when it runs `file` (this
/// binary), or None. Every nocal on the computer shares the service's
/// name, so a companion that runs another nocal is left alone. The service
/// file is read first, so the service manager is asked only about this
/// nocal's companion. Never fails the update.
fn companion(ctx: &Ctx, file: &str) -> Option<Service> {
    own_companion(companion_service(ctx)?, Path::new(file))
}

/// `service` when it runs `file` and is registered. For an npm install it
/// also counts a service that runs the package's `dist/index.js` (one
/// that the TypeScript build set up: `node .../dist/index.js agent serve`),
/// which now starts this program.
pub fn own_companion(service: Service, file: &Path) -> Option<Service> {
    let runs = service.runs(file) || npm_forwarders(file).iter().any(|f| service.runs(f));
    (runs && service.registered()).then_some(service)
}

/// Restarts the companion so it runs the new nocal. A failure is a note, not an error.
fn restart_companion(ctx: &Ctx, service: Option<&Service>) {
    let Some(service) = service else { return };
    let pen = Pen::stderr(&ctx.env);
    let out = ctx.output();
    match service.restart() {
        Ok(()) => out.note("Restarted the nocal agent companion, so it runs the new nocal."),
        Err(err) => out.note(&pen.caution(&format!(
            "Could not restart the nocal agent companion: {}. Run `nocal agent install` to start it again.",
            err.message()
        ))),
    }
}

/// One line from stdin, without its line break; "" at the end of input.
pub fn read_line() -> String {
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    line.trim_end_matches(['\n', '\r']).to_string()
}

/// An npm install: never replace files npm owns. Run npm after a yes at a
/// terminal, else print the command. True when npm updated it.
///
/// The program npm installed is in a per-platform package
/// (`@nocal/cli-<os>-<cpu>/bin/nocal`), and npm puts the new one at the
/// same path. So after npm, that file must say the new version: if not,
/// npm updated another install (another prefix, or a project's
/// node_modules).
///
/// Windows can't replace a program while it runs, and this nocal is that
/// program, so there nocal only prints the command.
fn npm_update(ctx: &Ctx, host: &Host, out: &Output, newest: &str, pen: &Pen) -> Result<bool> {
    let windows = host.platform == "win32";
    let can_ask = !windows
        && out.mode != Mode::Json
        && env_value(&ctx.env, "CI").is_none()
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal();
    let method = InstallMethod::Npm;
    if can_ask {
        write_stdout(
            format!(
                "{} {}\n",
                pen.bold(&format!("nocal {newest} is out")),
                pen.dim(&format!("(you have {VERSION}). This nocal came from npm."))
            )
            .as_bytes(),
        );
        write_stdout(
            format!(
                "{}\n{}\n{} ",
                pen.cmd(NPM_UPDATE),
                pen.dim("Type y to run it. Enter skips."),
                pen.prompt()
            )
            .as_bytes(),
        );
        let answer = read_line();
        let answer = crate::js::trim(&answer).to_lowercase();
        if answer == "y" || answer == "yes" {
            let (code, _) = run_program("npm", &["install", "-g", "@nocal/cli@latest"], true, None);
            if code != 0 {
                return Err(update_failed(format!(
                    "npm did not finish (exit {code}). Run it yourself: {NPM_UPDATE}"
                )));
            }
            let (code, stdout) = run_program(
                &host.exec_path,
                &["--version"],
                false,
                Some(Duration::from_secs(30)),
            );
            let now = parse_version_output(crate::js::trim(&stdout));
            if code != 0 || now.as_deref().is_none_or(|v| newer(newest, v)) {
                // The GitHub release (and so nocal.app) comes out a few
                // minutes before npm has the version: ask npm.
                let (code, stdout) = run_program(
                    "npm",
                    &["view", "@nocal/cli", "version"],
                    false,
                    Some(Duration::from_secs(15)),
                );
                let on_npm = (code == 0)
                    .then(|| parse_version_output(crate::js::trim(&stdout)))
                    .flatten();
                return Err(update_failed(npm_unchanged(
                    now.as_deref().unwrap_or(VERSION),
                    newest,
                    on_npm.as_deref(),
                    &host.exec_path,
                )));
            }
            out.result(&output(newest, true, method), |_| {
                pen.ok(&format!("Updated nocal from {VERSION} to {newest}."))
            });
            return Ok(true);
        }
    }
    let windows_note = if windows {
        windows_npm_note(companion(ctx, &host.exec_path).is_some())
    } else {
        String::new()
    };
    out.result(&output(newest, false, method), |_| {
        format!(
            "{}\n{}{}",
            pen.caution(&format!(
                "nocal {newest} is out (you have {VERSION}). This nocal came from npm. Update it with:"
            )),
            pen.cmd(NPM_UPDATE),
            windows_note
        )
    });
    Ok(false)
}

/// The error when npm finished but this nocal's file is still `now`.
/// `on_npm` is npm's latest `@nocal/cli`, when npm said it: older than
/// `newest` means npm does not have it yet (the GitHub release comes
/// first); the same means npm updated another install.
pub fn npm_unchanged(now: &str, newest: &str, on_npm: Option<&str>, file: &str) -> String {
    let elsewhere = format!(
        "npm updated another install. Check that `npm prefix -g` is the folder this nocal is in, or update the one you run with the npm that installed it: {NPM_UPDATE}"
    );
    match on_npm {
        Some(latest) if newer(newest, latest) => format!(
            "npm does not have nocal {newest} yet (it has {latest}), so this nocal is still {now}. Try again later, or install nocal without npm: {}",
            install_script()
        ),
        Some(_) => format!("npm finished, but this nocal ({file}) is still {now}, so {elsewhere}"),
        None => format!(
            "npm finished, but this nocal ({file}) is still {now}. npm may not have nocal {newest} yet: try again later. Or {elsewhere}"
        ),
    }
}

/// The install script's command for this computer.
fn install_script() -> &'static str {
    if cfg!(windows) {
        "irm https://nocal.app/install.ps1 | iex (in PowerShell)"
    } else {
        "curl -fsSL https://nocal.app/install.sh | sh"
    }
}

/// The lines after the npm command on Windows, where npm can't replace a
/// nocal.exe that runs (this one, or the agent companion).
pub fn windows_npm_note(companion: bool) -> String {
    let mut note = String::from(
        "\nRun it after this nocal ends: Windows can't replace a nocal.exe that is running.",
    );
    if companion {
        note.push_str(
            "\nThe agent companion runs this nocal too. Stop it first with `nocal agent uninstall --keep-pairing`, and start it again after npm with `nocal agent install`.",
        );
    }
    note
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_messages() {
        // npm's latest is the newest: npm updated another install.
        assert_eq!(
            npm_unchanged("0.3.0", "0.4.0", Some("0.4.0"), "/p/nocal"),
            "npm finished, but this nocal (/p/nocal) is still 0.3.0, so npm updated another install. Check that `npm prefix -g` is the folder this nocal is in, or update the one you run with the npm that installed it: npm install -g @nocal/cli@latest"
        );
        // npm's latest is older: npm does not have it yet.
        let not_yet = npm_unchanged("0.3.0", "0.4.0", Some("0.3.0"), "/p/nocal");
        assert!(
            not_yet.starts_with(
                "npm does not have nocal 0.4.0 yet (it has 0.3.0), so this nocal is still 0.3.0. Try again later, or install nocal without npm: "
            ),
            "{not_yet}"
        );
        assert!(!not_yet.contains("another install"));
        // npm did not answer: both reasons.
        let unknown = npm_unchanged("0.3.0", "0.4.0", None, "/p/nocal");
        assert!(unknown.contains("npm may not have nocal 0.4.0 yet"));
        assert!(unknown.contains("npm updated another install"));
        let note = windows_npm_note(false);
        assert!(note.starts_with("\nRun it after this nocal ends"));
        assert!(!note.contains("companion"));
        assert!(windows_npm_note(true).contains("nocal agent uninstall --keep-pairing"));
    }
}
