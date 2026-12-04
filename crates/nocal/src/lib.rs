//! The `nocal` CLI: the Rust port of the TypeScript CLI in `src/`.
//!
//! This milestone ports the core: global flags, profiles and config.json,
//! the token store and refresh, the HTTP client and its guards, `nocal api`,
//! `whoami`, `config` and the generated commands. Output, errors and exit
//! codes match the TS CLI; `crates/nocal-contract` checks that.

pub mod agent;
pub mod args;
pub mod auth;
pub mod body;
pub mod browser;
pub mod commands;
pub mod config;
pub mod config_file;
pub mod confirm;
pub mod context;
pub mod dates;
pub mod download;
pub mod errors;
pub mod guard;
pub mod http;
pub mod input;
pub mod js;
pub mod output;
pub mod paging;
pub mod private_file;
pub mod request;
pub mod signals;
pub mod spec;
pub mod style;
pub mod update;

use args::{Action, Cmd, Opt, Outcome};
use config::Env;
use errors::{CliError, EXIT_OK, EXIT_USAGE, usage_error};
use output::{Mode, Output, resolve_mode, stdout_is_tty, write_stderr, write_stdout};

const ROOT_DESCRIPTION: &str = "Use nocal from the command line: for scripts and coding agents.";

const ROOT_AFTER_HELP: &str = "
Environment:
  NOCAL_TOKEN      Use this OAuth access token instead of a saved login (CI, SSH).
                   It applies to the default API or NOCAL_API_URL, not --api-url.
  NOCAL_API_URL    API base URL (default https://api.nocal.app)
  NOCAL_AUTH_URL   OAuth server base URL for new logins (default https://auth.nocal.app,
                   or the API URL when NOCAL_API_URL is set)
  NOCAL_PROFILE    Profile to use when --profile is not given (default: default)
  NOCAL_CONFIG_DIR Where config.json and the saved logins live (default
                   $XDG_CONFIG_HOME/nocal, else ~/.config/nocal)
  NOCAL_TIMEOUT    Seconds to wait for each HTTP request (default 30; file
                   uploads and downloads wait at least 10 minutes)
  NOCAL_NO_UPDATE_CHECK  Set to 1 to turn off the update notice
  NOCAL_UPDATE_SITE      Where nocal update gets builds (default https://nocal.app)
  NOCAL_AGENT      Set when an AI agent runs nocal: no update notice, and
                   no nocal update or setup --yes. NOCAL_AGENT=0 says a
                   person runs it, and wins over other agent variables

Settings come from a flag, then its environment variable, then the
profile's config.json (see `nocal config --help`), then the default.

Exit codes:
  0 ok, 1 error, 2 usage, 3 auth, 4 API error, 5 network, 6 conflict

Start with `nocal setup`. At a terminal, every 4 hours, nocal asks
https://nocal.app whether a newer nocal is out, and says so after a command.
It sends only the nocal version. Turn it off with NOCAL_NO_UPDATE_CHECK=1.
Update with `nocal update`.";

/// The command tree, in the TS CLI's help order (curated, then generated).
pub fn program() -> Cmd {
    let mut root = Cmd::new("nocal", ROOT_DESCRIPTION);
    root.help_command = true;
    let mut version = Opt::new("--version", "Print the CLI version");
    version.version = true;
    root.options = vec![
        version,
        Opt::new(
            "--json",
            "Print JSON (the default when stdout is not a terminal)",
        ),
        Opt::new("--api-url <url>", "API base URL (or set NOCAL_API_URL)"),
        Opt::new(
            "--profile <name>",
            "Use this profile's login and settings (or set NOCAL_PROFILE; default: default)",
        ),
    ];
    root.after_help.push(ROOT_AFTER_HELP.into());

    root.commands.extend(commands::all());
    spec::register(&mut root);
    root
}

/// "error: unknown option '--x'\n(Did you mean --y?)" -> "Unknown option '--x' (Did you mean --y?)"
fn commander_message(message: &str) -> String {
    let text = message.strip_prefix("error: ").unwrap_or(message);
    // A run of whitespace with a line break in it becomes one space.
    let mut out = String::new();
    let mut run = String::new();
    let flush = |out: &mut String, run: &mut String| {
        if run.contains('\n') {
            out.push(' ');
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in text.chars() {
        if c.is_whitespace() {
            run.push(c);
        } else {
            flush(&mut out, &mut run);
            out.push(c);
        }
    }
    flush(&mut out, &mut run);
    let text = out.trim();
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// No command given for a group, or `nocal help <unknown>`.
fn missing_command_error(root: &Cmd, argv: &[String]) -> CliError {
    let words: Vec<&String> = argv.iter().filter(|a| !a.starts_with('-')).collect();
    if words.first().map(|w| w.as_str()) == Some("help") && words.len() > 1 {
        let rest: Vec<&str> = words[1..].iter().map(|w| w.as_str()).collect();
        return usage_error(format!(
            "Unknown command \"{}\". Run `nocal --help` to see the commands.",
            rest.join(" ")
        ));
    }
    let mut path = vec!["nocal".to_string()];
    let mut current = root;
    for word in words {
        let Some(i) = current.find(word) else { break };
        current = &current.commands[i];
        path.push(current.name.clone());
    }
    path.push("--help".into());
    usage_error(format!(
        "Pass a command. Run `{}` to see them.",
        path.join(" ")
    ))
}

/// The profile's `output` setting for printing an error, if it can be read.
fn saved_output(argv: &[String], env: &Env) -> Option<String> {
    let profile =
        config_file::resolve_profile_name(config_file::profile_from_argv(argv).as_deref(), env)
            .ok()?;
    let file = config_file::ConfigFile::new(config_file::config_path(&config::config_dir(env)));
    file.profile(&profile).ok()?.output
}

fn run_action(
    ctx: &context::Ctx,
    action: Action,
    args: &[Vec<String>],
    opts: &args::OptMap,
) -> errors::Result<()> {
    match action {
        Action::Run(run) => run(ctx, args, opts),
        Action::Spec(i) => spec::run(ctx, i, args, opts),
        Action::Blocked(i) => Err(spec::not_available_yet(i)),
        Action::Removed(i) => Err(spec::command_removed(i)),
    }
}

/// Run the CLI with user arguments. Returns the exit code. The update
/// notice checks in the background and prints after the command.
pub fn run(argv: &[String], env: Env) -> i32 {
    let notice = update::start_notice(argv, &env);
    let code = run_command(argv, env);
    if let Some(notice) = notice {
        notice.finish();
    }
    code
}

fn run_command(argv: &[String], env: Env) -> i32 {
    let root = program();
    let error_output = || {
        let json = argv.iter().any(|a| a == "--json");
        Output::new(resolve_mode(
            json,
            stdout_is_tty(),
            saved_output(argv, &env).as_deref(),
        ))
    };
    // `nocal help help`: show the help, as the TS CLI does.
    if argv.is_empty() || (argv[0] == "help" && argv[1..].iter().all(|a| a == "help")) {
        write_stdout(args::format_help(&root, &[], args::terminal_width(1)).as_bytes());
        return EXIT_OK;
    }
    match args::parse(&root, argv) {
        Outcome::Version => {
            write_stdout(format!("{}\n", http::VERSION).as_bytes());
            EXIT_OK
        }
        Outcome::Help { path } => {
            write_stdout(args::format_help(&root, &path, args::terminal_width(1)).as_bytes());
            EXIT_OK
        }
        Outcome::HelpError { path } => {
            let out = error_output();
            if out.mode == Mode::Human {
                write_stderr(&args::format_help(&root, &path, args::terminal_width(2)));
            }
            out.error(&missing_command_error(&root, argv));
            EXIT_USAGE
        }
        Outcome::Error(message) => {
            error_output().error(&usage_error(commander_message(&message)));
            EXIT_USAGE
        }
        Outcome::Run {
            action,
            args,
            opts,
            globals,
            ..
        } => {
            let ctx = context::Ctx::new(env.clone(), globals);
            match run_action(&ctx, action, &args, &opts) {
                Ok(()) => EXIT_OK,
                Err(err) if err.silent => err.exit_code,
                Err(err) => {
                    error_output().error(&err);
                    err.exit_code
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_package_json() {
        let package = include_str!("../../../package.json");
        let value: serde_json::Value = serde_json::from_str(package).unwrap();
        assert_eq!(value["version"], http::VERSION);
    }

    /// The npm package (npm/cli) is this version, and so is each
    /// per-platform package it depends on.
    #[test]
    fn version_matches_npm_package() {
        let package = include_str!("../../../npm/cli/package.json");
        let value: serde_json::Value = serde_json::from_str(package).unwrap();
        assert_eq!(value["version"], http::VERSION);
        let deps = value["optionalDependencies"].as_object().unwrap();
        assert_eq!(deps.len(), 5);
        for (name, version) in deps {
            assert!(name.starts_with("@nocal/cli-"), "{name}");
            assert_eq!(version, http::VERSION, "{name}");
        }
    }

    #[test]
    fn commander_messages() {
        assert_eq!(
            commander_message("error: unknown option '--x'\n(Did you mean --y?)"),
            "Unknown option '--x' (Did you mean --y?)"
        );
        assert_eq!(
            commander_message("error: too  many \n  args"),
            "Too  many args"
        );
    }

    #[test]
    fn missing_command() {
        let root = program();
        let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            missing_command_error(&root, &argv(&["notes", "trash", "--json"])).message,
            "Pass a command. Run `nocal notes trash --help` to see them."
        );
        assert_eq!(
            missing_command_error(&root, &argv(&["help", "a", "b"])).message,
            "Unknown command \"a b\". Run `nocal --help` to see the commands."
        );
    }

    #[test]
    fn root_help_lists_commands() {
        let text = args::format_help(&program(), &[], 80);
        assert!(
            text.starts_with("Usage: nocal [options] [command]\n\nUse nocal from the command line")
        );
        assert!(text.contains("\n  whoami "));
        assert!(text.contains("\n  help [command]"));
        assert!(text.ends_with("Update with `nocal update`.\n"));
    }
}
