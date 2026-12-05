//! `nocal app install`: install the nocal desktop app on macOS and Windows,
//! from the same feeds its own updater reads (`crate::desktop_app`).

use crate::args::{Action, Cmd, Opt, OptMap, OptMapExt};
use crate::config::Env;
use crate::confirm::confirm_action;
use crate::context::Ctx;
use crate::desktop_app::{AppResult, Steps, Verify, install_app, open_app, verify_mac_app};
use crate::errors::{Result, strip_control};
use crate::style::Pen;
use crate::update::this_platform;
use serde_json::{Value, json};

const INSTALL_HELP: &str = "
Gets the newest nocal desktop app from the feed its own updater reads, and
installs it. After that the app updates itself.

macOS: downloads the zip for this Mac (Apple Silicon or Intel), checks its
size and SHA-512, checks that it is signed by nocal (team 2XLLK57AFU,
bundle id app.nocal), then moves it to /Applications/nocal.app, or
~/Applications/nocal.app when /Applications can't be written. An older
copy is replaced only once the new one is ready.

Windows: downloads the installer, checks its SHA-512 and its signature,
and runs it silently.

When the same or a newer version is installed, it does nothing.
It asks first at a terminal. Without one, pass --yes.
There is no desktop app for Linux yet (error code no_desktop_app).";

pub fn command() -> Cmd {
    let install = Cmd::new(
        "install",
        "Install the nocal desktop app (macOS and Windows)",
    )
    .option(Opt::new("--yes", "Install without asking"))
    .option(Opt::new("--open", "Open the app after installing it"))
    .after(INSTALL_HELP)
    .action(Action::Run(run_install));
    let mut app = Cmd::new("app", "Install the nocal desktop app");
    app.commands = vec![install];
    app
}

/// `nocal app install --json` output. Public contract: add fields only.
pub fn to_app_install_output(r: &AppResult) -> Value {
    json!({
        "version": r.version,
        "was": r.was,
        "installed": r.installed,
        "path": r.path.as_ref().map(|p| p.display().to_string()),
        "method": r.os.method(),
        "signer": r.signer,
    })
}

/// The text output.
pub fn app_install_text(r: &AppResult, pen: &Pen) -> String {
    let path = r
        .path
        .as_ref()
        .map(|p| format!(" ({})", strip_control(&p.display().to_string())))
        .unwrap_or_default();
    if !r.installed {
        let have = r.was.as_deref().unwrap_or(&r.version);
        return pen.ok(&format!(
            "nocal {} is installed{path}. It updates itself.",
            strip_control(have)
        ));
    }
    let version = strip_control(&r.version);
    match &r.was {
        Some(was) => pen.ok(&format!(
            "Updated the nocal app from {} to {version}{path}.",
            strip_control(was)
        )),
        None => pen.ok(&format!("Installed the nocal app {version}{path}.")),
    }
}

/// The signature check. Only a debug build (cargo test) can skip it, for
/// the tests' unsigned app, with NOCAL_TEST_SKIP_APP_SIGNATURE=1: then only
/// the bundle id is checked. A release build always checks.
pub fn mac_verifier(env: &Env) -> Verify<'static> {
    #[cfg(debug_assertions)]
    if crate::config::env_value(env, "NOCAL_TEST_SKIP_APP_SIGNATURE") == Some("1") {
        return &|app: &std::path::Path| {
            crate::desktop_app::check_bundle_id(app)?;
            Ok("test build, signature not checked".to_string())
        };
    }
    let _ = env;
    &verify_mac_app
}

fn run_install(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let out = ctx.output();
    let yes = opts.flag("yes");
    let mut confirm = |version: &str, target: &str| {
        confirm_action(
            yes,
            &format!(
                "Install nocal {} in {}?",
                strip_control(version),
                strip_control(target)
            ),
            "nocal app install",
        )
    };
    let mut say = |text: &str| out.note(text);
    let result = install_app(
        &ctx.env,
        this_platform(),
        ctx.timeout_ms()?,
        &mut Steps {
            confirm: &mut confirm,
            say: &mut say,
            verify_mac: mac_verifier(&ctx.env),
        },
    )?;
    let pen = Pen::stdout(&ctx.env);
    out.result(&to_app_install_output(&result), |_| {
        app_install_text(&result, &pen)
    });
    if opts.flag("open") {
        open_app(&result)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_app::AppOs;
    use std::path::PathBuf;

    fn result(installed: bool, was: Option<&str>) -> AppResult {
        AppResult {
            version: "4.6.1".into(),
            was: was.map(str::to_string),
            installed,
            path: Some(PathBuf::from("/Applications/nocal.app")),
            os: AppOs::Mac,
            signer: installed.then(|| "Developer ID Application: X (2XLLK57AFU)".to_string()),
        }
    }

    #[test]
    fn output_shape() {
        assert_eq!(
            to_app_install_output(&result(true, None)),
            json!({
                "version": "4.6.1",
                "was": null,
                "installed": true,
                "path": "/Applications/nocal.app",
                "method": "zip",
                "signer": "Developer ID Application: X (2XLLK57AFU)",
            })
        );
        let same = to_app_install_output(&result(false, Some("4.6.1")));
        assert_eq!(same["installed"], false);
        assert_eq!(same["was"], "4.6.1");
        assert_eq!(same["signer"], Value::Null);
    }

    #[test]
    fn text() {
        let pen = Pen::new(false, &Env::new());
        assert_eq!(
            app_install_text(&result(true, None), &pen),
            "Installed the nocal app 4.6.1 (/Applications/nocal.app)."
        );
        assert_eq!(
            app_install_text(&result(true, Some("4.5.0")), &pen),
            "Updated the nocal app from 4.5.0 to 4.6.1 (/Applications/nocal.app)."
        );
        assert_eq!(
            app_install_text(&result(false, Some("5.0.0")), &pen),
            "nocal 5.0.0 is installed (/Applications/nocal.app). It updates itself."
        );
    }
}
