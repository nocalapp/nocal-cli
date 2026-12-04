//! Keeps the companion always on, on Linux, as a systemd user service: it
//! starts when the user logs in (WantedBy=default.target), systemd restarts
//! it when it fails (Restart=on-failure, at most 5 times in 5 minutes), and
//! it logs to ~/.local/state/nocal/nocal-agent.log. Port of
//! `src/agent/systemd.ts`.

use crate::config::{Env, env_value};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const SYSTEMD_UNIT: &str = "nocal-agent.service";

/// `$XDG_CONFIG_HOME/systemd/user/nocal-agent.service`, else under ~/.config.
pub fn unit_path(home: &Path, env: &Env) -> PathBuf {
    env_value(env, "XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("systemd")
        .join("user")
        .join(SYSTEMD_UNIT)
}

/// `$XDG_STATE_HOME/nocal/nocal-agent.log`, else under ~/.local/state.
pub fn systemd_log_path(home: &Path, env: &Env) -> PathBuf {
    env_value(env, "XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local").join("state"))
        .join("nocal")
        .join("nocal-agent.log")
}

fn no_newline(value: &str) -> Result<&str, String> {
    if value.contains(['\r', '\n', '\0']) {
        return Err(format!(
            "A value for the systemd unit has a line break: {}",
            crate::js::stringify(&Value::String(value.to_string()))
        ));
    }
    Ok(value)
}

/// `%` starts a systemd specifier, so it is doubled everywhere.
fn specifiers(value: &str) -> Result<String, String> {
    Ok(no_newline(value)?.replace('%', "%%"))
}

/// One word for ExecStart=, in double quotes. Inside the quotes systemd reads
/// C escapes, expands `%` specifiers and `$VAR`: all are escaped.
pub fn exec_word(value: &str) -> Result<String, String> {
    let escaped = specifiers(value)?
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "$$");
    Ok(format!("\"{escaped}\""))
}

/// `^[A-Za-z_][A-Za-z0-9_]*$`.
pub fn is_env_name(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `Environment="KEY=value"`, quoted and escaped. Environment= does not expand `$`.
fn environment_line(key: &str, value: &str) -> Result<String, String> {
    if !is_env_name(key) {
        return Err(format!("Not an environment variable name: {key}"));
    }
    let escaped = specifiers(&format!("{key}={value}"))?
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    Ok(format!("Environment=\"{escaped}\""))
}

/// The systemd user unit. Every value is quoted and escaped. Errs on a line
/// break in any value or a bad variable name.
pub fn build_unit(
    program_arguments: &[String],
    log_file: &str,
    env: &[(String, String)],
) -> Result<String, String> {
    let log = specifiers(log_file)?;
    let words = program_arguments
        .iter()
        .map(|a| exec_word(a))
        .collect::<Result<Vec<_>, _>>()?;
    let mut lines: Vec<String> = [
        "# The nocal agent companion. `nocal agent install` wrote this file;",
        "# `nocal agent uninstall` removes it.",
        "[Unit]",
        "Description=nocal agent companion for the nocal web app",
        // Stop trying after 5 failed starts in 5 minutes, such as when another program holds the port.
        "StartLimitIntervalSec=300",
        "StartLimitBurst=5",
        "",
        "[Service]",
        "Type=simple",
    ]
    .map(String::from)
    .to_vec();
    lines.push(format!("ExecStart={}", words.join(" ")));
    for (k, v) in env {
        lines.push(environment_line(k, v)?);
    }
    lines.extend([
        "Restart=on-failure".to_string(),
        "RestartSec=5".to_string(),
        format!("StandardOutput=append:{log}"),
        format!("StandardError=append:{log}"),
        String::new(),
        "[Install]".to_string(),
        "WantedBy=default.target".to_string(),
        String::new(),
    ]);
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn quotes_every_word_and_escapes() {
        assert_eq!(
            exec_word(r#"/a b/%h/$X/"q"\z"#).unwrap(),
            r#""/a b/%%h/$$X/\"q\"\\z""#
        );
        let unit = build_unit(
            &strings(&["/usr/bin/node", "/x/index.js", "agent", "serve"]),
            "/home/me/.local/state/nocal/nocal-agent.log",
            &[("PATH".into(), "/usr/bin:/bin".into())],
        )
        .unwrap();
        assert!(unit.contains(r#"ExecStart="/usr/bin/node" "/x/index.js" "agent" "serve""#));
        assert!(unit.contains(r#"Environment="PATH=/usr/bin:/bin""#));
        assert!(unit.contains("Restart=on-failure"));
        assert!(unit.contains("[Unit]\nDescription=nocal agent companion for the nocal web app\nStartLimitIntervalSec=300\nStartLimitBurst=5\n"));
        assert!(unit.contains("WantedBy=default.target"));
        assert!(unit.contains("StandardOutput=append:/home/me/.local/state/nocal/nocal-agent.log"));
        assert!(unit.ends_with("WantedBy=default.target\n"));
    }

    #[test]
    fn environment_escapes_quotes_and_percent_but_not_dollar() {
        let unit = build_unit(&[], "/l%", &[("A".into(), r#"x"$y%\"#.into())]).unwrap();
        assert!(unit.contains(r#"Environment="A=x\"$y%%\\""#));
        assert!(unit.contains("StandardError=append:/l%%"));
    }

    #[test]
    fn refuses_a_line_break_and_a_bad_name() {
        let err = build_unit(&strings(&["/x\nExecStartPre=/bin/evil"]), "/l", &[]).unwrap_err();
        assert_eq!(
            err,
            r#"A value for the systemd unit has a line break: "/x\nExecStartPre=/bin/evil""#
        );
        assert!(build_unit(&[], "/l\r", &[]).is_err());
        assert!(build_unit(&[], "/l", &[("A".into(), "\0".into())]).is_err());
        assert_eq!(
            build_unit(&[], "/l", &[("1A".into(), "x".into())]).unwrap_err(),
            "Not an environment variable name: 1A"
        );
        assert!(is_env_name("_a1") && !is_env_name("") && !is_env_name("A-B"));
    }

    #[test]
    fn paths_follow_xdg() {
        let home = Path::new("/home/me");
        let mut env = Env::new();
        assert_eq!(
            unit_path(home, &env),
            Path::new("/home/me/.config/systemd/user/nocal-agent.service")
        );
        assert_eq!(
            systemd_log_path(home, &env),
            Path::new("/home/me/.local/state/nocal/nocal-agent.log")
        );
        env.insert("XDG_CONFIG_HOME".into(), "/c".into());
        env.insert("XDG_STATE_HOME".into(), "/s".into());
        assert_eq!(
            unit_path(home, &env),
            Path::new("/c/systemd/user/nocal-agent.service")
        );
        assert_eq!(
            systemd_log_path(home, &env),
            Path::new("/s/nocal/nocal-agent.log")
        );
    }
}
