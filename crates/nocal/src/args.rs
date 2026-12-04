//! A small command-line parser and help formatter that behave like
//! Commander 14, as earlier releases did. Scripts and the contract tests
//! depend on its exact errors ("Unknown option '--x'", "Missing required
//! argument 'key'"), its option rules (a value may start with `-`, the first
//! unknown option passes the rest down to the subcommand, global options
//! are read anywhere before `--`) and the layout of its help. clap words
//! and parses these differently, so this module copies Commander instead.

use std::collections::HashMap;

/// A curated command's code: the context, the positional arguments (one
/// list per declared argument) and the command's own options.
pub type RunFn = fn(&crate::context::Ctx, &[Vec<String>], &OptMap) -> crate::errors::Result<()>;

/// What a leaf command runs.
#[derive(Debug, Clone, Copy)]
pub enum Action {
    /// A curated command. Each `commands/*.rs` builds its `Cmd` with this.
    Run(RunFn),
    /// A generated command: index into the spec's commands.
    Spec(usize),
    /// A reserved name: index into the spec's blocked list.
    Blocked(usize),
    /// A removed name: index into the spec's removed list.
    Removed(usize),
}

#[derive(Debug, Clone)]
pub struct Opt {
    pub flags: String,
    pub short: Option<String>,
    pub long: Option<String>,
    pub description: String,
    /// Takes a value: `--x <value>`.
    pub value: bool,
    /// `--no-x`: sets the attribute to false.
    pub negate: bool,
    /// Repeatable: each use adds its value to a list (Commander's
    /// `collect()`). Like Commander's argParser, it skips the choices check.
    pub collect: bool,
    pub choices: Option<Vec<String>>,
    /// The root's `--version`.
    pub version: bool,
    /// Left out of help (Commander's `hideHelp()`).
    pub hidden: bool,
    /// `requiredOption()`: the command fails without it.
    pub mandatory: bool,
    /// A default value Commander shows in help, as `(default: "x")`. The
    /// action still applies the default itself.
    pub default: Option<String>,
}

impl Opt {
    pub fn new(flags: &str, description: &str) -> Opt {
        let mut short = None;
        let mut long = None;
        for token in flags.split([' ', ',', '|']).filter(|t| !t.is_empty()) {
            if token.starts_with('<') || token.starts_with('[') {
                break;
            }
            if token.starts_with("--") {
                long = Some(token.to_string());
            } else if token.starts_with('-') && short.is_none() && long.is_none() {
                short = Some(token.to_string());
            }
        }
        let negate = long.as_deref().is_some_and(|l| l.starts_with("--no-"));
        Opt {
            flags: flags.to_string(),
            short,
            long,
            description: description.to_string(),
            value: flags.contains('<'),
            negate,
            collect: false,
            choices: None,
            version: false,
            hidden: false,
            default: None,
            mandatory: false,
        }
    }

    /// Commander's `.option(flags, description, default)`, for help only.
    pub fn default_shown(mut self, value: &str) -> Opt {
        self.default = Some(value.to_string());
        self
    }

    pub fn hide_help(mut self) -> Opt {
        self.hidden = true;
        self
    }

    /// Commander's `requiredOption()`.
    pub fn required(mut self) -> Opt {
        self.mandatory = true;
        self
    }

    pub fn collect(mut self) -> Opt {
        self.collect = true;
        self
    }

    pub fn choices(mut self, choices: &[String]) -> Opt {
        self.choices = Some(choices.to_vec());
        self
    }

    fn name(&self) -> String {
        match &self.long {
            Some(l) => l.trim_start_matches("--").to_string(),
            None => self
                .short
                .as_deref()
                .unwrap_or("")
                .trim_start_matches('-')
                .to_string(),
        }
    }

    /// The key the value is stored under: `--raw-field` is `rawField`,
    /// and `--no-x` shares `x` with `--x`.
    pub fn attr(&self) -> String {
        let name = self.name();
        let name = if self.negate {
            name.trim_start_matches("no-").to_string()
        } else {
            name
        };
        camelcase(&name)
    }

    fn is(&self, arg: &str) -> bool {
        self.short.as_deref() == Some(arg) || self.long.as_deref() == Some(arg)
    }
}

fn camelcase(name: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in name.chars() {
        if c == '-' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct Arg {
    pub name: String,
    pub required: bool,
    pub variadic: bool,
    pub description: String,
    pub choices: Option<Vec<String>>,
}

impl Arg {
    /// `<name>`, `[name]` or `[name...]`.
    pub fn new(spec: &str, description: &str) -> Arg {
        let required = spec.starts_with('<');
        let inner = spec.trim_matches(|c| matches!(c, '<' | '>' | '[' | ']'));
        let variadic = inner.ends_with("...");
        Arg {
            name: inner.trim_end_matches("...").to_string(),
            required,
            variadic,
            description: description.to_string(),
            choices: None,
        }
    }

    pub fn choices(mut self, choices: &[&str]) -> Arg {
        self.choices = Some(choices.iter().map(|c| c.to_string()).collect());
        self
    }

    fn human(&self) -> String {
        let name = format!("{}{}", self.name, if self.variadic { "..." } else { "" });
        if self.required {
            format!("<{name}>")
        } else {
            format!("[{name}]")
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Cmd {
    pub name: String,
    pub description: String,
    pub summary: String,
    pub hidden: bool,
    pub options: Vec<Opt>,
    pub args: Vec<Arg>,
    pub commands: Vec<Cmd>,
    pub action: Option<Action>,
    pub after_help: Vec<String>,
    pub allow_unknown: bool,
    pub allow_excess: bool,
    /// The root sets its help command explicitly.
    pub help_command: bool,
}

impl Cmd {
    pub fn new(name: &str, description: &str) -> Cmd {
        Cmd {
            name: name.to_string(),
            description: description.to_string(),
            ..Cmd::default()
        }
    }

    pub fn option(mut self, opt: Opt) -> Cmd {
        self.options.push(opt);
        self
    }

    pub fn arg(mut self, arg: Arg) -> Cmd {
        self.args.push(arg);
        self
    }

    pub fn after(mut self, text: &str) -> Cmd {
        self.after_help.push(text.to_string());
        self
    }

    pub fn action(mut self, action: Action) -> Cmd {
        self.action = Some(action);
        self
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        if name.is_empty() {
            return None;
        }
        self.commands.iter().position(|c| c.name == name)
    }

    fn has_help_command(&self) -> bool {
        self.help_command
            || (!self.commands.is_empty() && self.action.is_none() && self.find("help").is_none())
    }
}

/// A parsed option value.
#[derive(Debug, Clone, PartialEq)]
pub enum OptValue {
    Bool(bool),
    Str(String),
    List(Vec<String>),
}

pub type OptMap = HashMap<String, OptValue>;

/// Read helpers for an option map.
pub trait OptMapExt {
    fn str(&self, attr: &str) -> Option<&str>;
    fn flag(&self, attr: &str) -> bool;
    fn list(&self, attr: &str) -> Vec<String>;
}

impl OptMapExt for OptMap {
    fn str(&self, attr: &str) -> Option<&str> {
        match self.get(attr) {
            Some(OptValue::Str(s)) => Some(s),
            _ => None,
        }
    }

    fn flag(&self, attr: &str) -> bool {
        matches!(self.get(attr), Some(OptValue::Bool(true)))
    }

    fn list(&self, attr: &str) -> Vec<String> {
        match self.get(attr) {
            Some(OptValue::List(items)) => items.clone(),
            _ => Vec::new(),
        }
    }
}

/// How a parse ends.
#[derive(Debug)]
pub enum Outcome {
    /// Run a leaf command. `path` indexes into the tree from the root.
    Run {
        action: Action,
        args: Vec<Vec<String>>,
        opts: OptMap,
        globals: OptMap,
    },
    /// Print this command's help to stdout and exit 0.
    Help { path: Vec<usize> },
    /// Print the version and exit 0.
    Version,
    /// No command given for a group (`commander.help`): exit 2.
    HelpError { path: Vec<usize> },
    /// A Commander usage error, worded as Commander words it ("error: ...").
    Error(String),
}

struct Parser<'a> {
    root: &'a Cmd,
    /// Options per depth: 0 is the root.
    stores: Vec<OptMap>,
}

fn maybe_option(arg: &str) -> bool {
    arg.len() > 1 && arg.starts_with('-')
}

/// `^-(\d+|\d*\.\d+)(e[+-]?\d+)?$`
fn negative_number(arg: &str) -> bool {
    let Some(rest) = arg.strip_prefix('-') else {
        return false;
    };
    let (mantissa, exponent) = match rest.find('e') {
        Some(i) => (&rest[..i], Some(&rest[i + 1..])),
        None => (rest, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = digits(mantissa)
        || match mantissa.split_once('.') {
            Some((a, b)) => (a.is_empty() || digits(a)) && digits(b),
            None => false,
        };
    let exponent_ok = match exponent {
        None => true,
        Some(e) => digits(e.strip_prefix(['+', '-']).unwrap_or(e)),
    };
    mantissa_ok && exponent_ok
}

/// An early end of the parse (boxed to keep `Result` small).
struct Stop(Box<Outcome>);

type Step<T> = Result<T, Stop>;

fn error<T>(message: String) -> Step<T> {
    Err(Stop(Box::new(Outcome::Error(message))))
}

impl<'a> Parser<'a> {
    fn cmd(&self, path: &[usize]) -> &'a Cmd {
        let mut cmd = self.root;
        for &i in path {
            cmd = &cmd.commands[i];
        }
        cmd
    }

    fn set_option(&mut self, depth: usize, opt: &Opt, value: Option<String>) -> Step<()> {
        if opt.version {
            return Err(Stop(Box::new(Outcome::Version)));
        }
        let store = &mut self.stores[depth];
        let attr = opt.attr();
        let next = match value {
            Some(v) if opt.collect => {
                let mut items = match store.remove(&attr) {
                    Some(OptValue::List(items)) => items,
                    _ => Vec::new(),
                };
                items.push(v);
                OptValue::List(items)
            }
            Some(v) => {
                if let Some(choices) = &opt.choices
                    && !choices.contains(&v)
                {
                    return error(format!(
                        "error: option '{}' argument '{v}' is invalid. Allowed choices are {}.",
                        opt.flags,
                        choices.join(", ")
                    ));
                }
                OptValue::Str(v)
            }
            None => OptValue::Bool(!opt.negate),
        };
        store.insert(attr, next);
        Ok(())
    }

    /// Commander's `parseOptions`: returns (operands, unknown).
    fn parse_options(
        &mut self,
        path: &[usize],
        args: &[String],
    ) -> Step<(Vec<String>, Vec<String>)> {
        let cmd = self.cmd(path);
        let depth = path.len();
        let mut operands = Vec::new();
        let mut unknown: Vec<String> = Vec::new();
        let mut to_unknown = false;
        let mut i = 0;
        let mut group: Option<String> = None;
        while i < args.len() || group.is_some() {
            let arg = match group.take() {
                Some(g) => g,
                None => {
                    i += 1;
                    args[i - 1].clone()
                }
            };
            if arg == "--" {
                let dest = if to_unknown {
                    &mut unknown
                } else {
                    &mut operands
                };
                if to_unknown {
                    dest.push(arg);
                }
                dest.extend(args[i..].iter().cloned());
                break;
            }
            if maybe_option(&arg)
                && let Some(opt) = cmd.options.iter().find(|o| o.is(&arg))
            {
                if opt.value {
                    let Some(value) = args.get(i).cloned() else {
                        return error(format!("error: option '{}' argument missing", opt.flags));
                    };
                    i += 1;
                    self.set_option(depth, opt, Some(value))?;
                } else {
                    self.set_option(depth, opt, None)?;
                }
                continue;
            }
            // `-abc` or `-Fvalue`. Commander counts UTF-16 units; split by
            // chars, since a flag is ASCII and never matches half a char.
            if crate::js::utf16_len(&arg) > 2
                && arg.starts_with('-')
                && !arg.starts_with("--")
                && let Some((flag, rest)) = split_short(&arg)
                && let Some(opt) = cmd.options.iter().find(|o| o.is(flag))
            {
                if opt.value {
                    self.set_option(depth, opt, Some(rest.to_string()))?;
                } else {
                    self.set_option(depth, opt, None)?;
                    group = Some(format!("-{rest}"));
                }
                continue;
            }
            // `--name=value`.
            if arg.starts_with("--")
                && let Some(eq) = arg.find('=')
                && eq > 2
                && let Some(opt) = cmd.options.iter().find(|o| o.is(&arg[..eq]))
                && opt.value
            {
                self.set_option(depth, opt, Some(arg[eq + 1..].to_string()))?;
                continue;
            }
            if !to_unknown
                && maybe_option(&arg)
                && !(cmd.commands.is_empty() && negative_number(&arg))
            {
                to_unknown = true;
            }
            if to_unknown {
                unknown.push(arg)
            } else {
                operands.push(arg)
            }
        }
        Ok((operands, unknown))
    }

    fn parse_command(
        &mut self,
        path: Vec<usize>,
        operands: Vec<String>,
        unknown: Vec<String>,
    ) -> Step<Outcome> {
        let cmd = self.cmd(&path);
        let (more, unknown) = self.parse_options(&path, &unknown)?;
        let mut operands = operands;
        operands.extend(more);
        let all: Vec<String> = operands.iter().chain(unknown.iter()).cloned().collect();

        if let Some(first) = operands.first()
            && let Some(index) = cmd.find(first)
        {
            let mut next = path.clone();
            next.push(index);
            self.stores.push(OptMap::new());
            return self.parse_command(next, operands[1..].to_vec(), unknown);
        }
        if cmd.has_help_command() && operands.first().map(String::as_str) == Some("help") {
            return Ok(match operands.get(1) {
                None => Outcome::Help { path },
                Some(name) => match cmd.find(name) {
                    Some(index) => {
                        let mut next = path.clone();
                        next.push(index);
                        Outcome::Help { path: next }
                    }
                    None => Outcome::HelpError { path },
                },
            });
        }
        if !cmd.commands.is_empty() && all.is_empty() && cmd.action.is_none() {
            return Ok(Outcome::HelpError { path });
        }
        if unknown.iter().any(|a| a == "-h" || a == "--help") {
            return Ok(Outcome::Help { path });
        }
        let store = self.stores.last().cloned().unwrap_or_default();
        if let Some(opt) = cmd
            .options
            .iter()
            .find(|o| o.mandatory && !store.contains_key(&o.attr()))
        {
            return error(format!(
                "error: required option '{}' not specified",
                opt.flags
            ));
        }
        let check_unknown = |this: &Self| -> Step<()> {
            if let Some(flag) = unknown.first()
                && !cmd.allow_unknown
            {
                return error(this.unknown_option(&path, flag));
            }
            Ok(())
        };
        if let Some(action) = cmd.action {
            check_unknown(self)?;
            let args = self.process_arguments(&path, &all)?;
            return Ok(Outcome::Run {
                action,
                args,
                opts: self.stores.last().cloned().unwrap_or_default(),
                globals: self.stores[0].clone(),
            });
        }
        if !operands.is_empty() && !cmd.commands.is_empty() {
            return error(self.unknown_command(&path, &all[0]));
        }
        check_unknown(self)?;
        if !cmd.commands.is_empty() {
            return Ok(Outcome::HelpError { path });
        }
        self.process_arguments(&path, &all)?;
        Ok(Outcome::HelpError { path })
    }

    fn process_arguments(&self, path: &[usize], all: &[String]) -> Step<Vec<Vec<String>>> {
        let cmd = self.cmd(path);
        for (i, arg) in cmd.args.iter().enumerate() {
            if arg.required && all.get(i).is_none() {
                return error(format!("error: missing required argument '{}'", arg.name));
            }
        }
        let variadic_last = cmd.args.last().is_some_and(|a| a.variadic);
        if !variadic_last && all.len() > cmd.args.len() && !cmd.allow_excess {
            let expected = cmd.args.len();
            let for_sub = if path.is_empty() {
                String::new()
            } else {
                format!(" for '{}'", cmd.name)
            };
            return error(format!(
                "error: too many arguments{for_sub}. Expected {expected} argument{} but got {}.",
                if expected == 1 { "" } else { "s" },
                all.len()
            ));
        }
        let mut out = Vec::new();
        for (i, arg) in cmd.args.iter().enumerate() {
            let values: Vec<String> = if arg.variadic {
                all.get(i..).map(<[String]>::to_vec).unwrap_or_default()
            } else {
                all.get(i).cloned().into_iter().collect()
            };
            if let Some(choices) = &arg.choices {
                for v in &values {
                    if !choices.contains(v) {
                        return error(format!(
                            "error: command-argument value '{v}' is invalid for argument '{}'. Allowed choices are {}.",
                            arg.name,
                            choices.join(", ")
                        ));
                    }
                }
            }
            out.push(values);
        }
        Ok(out)
    }

    fn unknown_option(&self, path: &[usize], flag: &str) -> String {
        let mut suggestion = String::new();
        if flag.starts_with("--") {
            let mut candidates = Vec::new();
            for depth in (0..=path.len()).rev() {
                let cmd = self.cmd(&path[..depth]);
                for opt in visible_options(cmd) {
                    if let Some(long) = &opt.long {
                        candidates.push(long.clone());
                    }
                }
            }
            suggestion = suggest_similar(flag, &candidates);
        }
        format!("error: unknown option '{flag}'{suggestion}")
    }

    fn unknown_command(&self, path: &[usize], name: &str) -> String {
        let cmd = self.cmd(path);
        let candidates: Vec<String> = visible_commands(cmd)
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        format!(
            "error: unknown command '{name}'{}",
            suggest_similar(name, &candidates)
        )
    }
}

/// Parse `argv` (the user's arguments) against the tree.
pub fn parse(root: &Cmd, argv: &[String]) -> Outcome {
    let mut parser = Parser {
        root,
        stores: vec![OptMap::new()],
    };
    match parser.parse_command(Vec::new(), Vec::new(), argv.to_vec()) {
        Ok(outcome) => outcome,
        Err(Stop(outcome)) => *outcome,
    }
}

/// The command at `path`, and the names from the root.
pub fn walk<'a>(root: &'a Cmd, path: &[usize]) -> (&'a Cmd, Vec<&'a Cmd>) {
    let mut chain = vec![root];
    let mut cmd = root;
    for &i in path {
        cmd = &cmd.commands[i];
        chain.push(cmd);
    }
    (cmd, chain)
}

/// `-xrest` as (`-x`, `rest`), split after the second char.
fn split_short(arg: &str) -> Option<(&str, &str)> {
    let (at, c) = arg.char_indices().nth(1)?;
    Some(arg.split_at(at + c.len_utf8()))
}

/// Commander's edit distance (optimal string alignment), capped at 3.
fn edit_distance(a: &[u16], b: &[u16]) -> usize {
    const MAX: usize = 3;
    if a.len().abs_diff(b.len()) > MAX {
        return a.len().max(b.len());
    }
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for j in 1..=b.len() {
        for i in 1..=a.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// "\n(Did you mean X?)", "\n(Did you mean one of X, Y?)" or "".
pub fn suggest_similar(word: &str, candidates: &[String]) -> String {
    let mut unique: Vec<String> = Vec::new();
    for c in candidates {
        if !unique.contains(c) {
            unique.push(c.clone());
        }
    }
    let options = word.starts_with("--");
    let strip = |s: &str| {
        if options {
            s.chars().skip(2).collect::<String>()
        } else {
            s.to_string()
        }
    };
    let word: Vec<u16> = strip(word).encode_utf16().collect();
    let mut similar: Vec<String> = Vec::new();
    let mut best = 3;
    for candidate in unique.iter().map(|c| strip(c)) {
        let units: Vec<u16> = candidate.encode_utf16().collect();
        if units.len() <= 1 {
            continue;
        }
        let distance = edit_distance(&word, &units);
        let length = word.len().max(units.len());
        if (length as f64 - distance as f64) / length as f64 > 0.4 {
            if distance < best {
                best = distance;
                similar = vec![candidate];
            } else if distance == best {
                similar.push(candidate);
            }
        }
    }
    similar.sort_by_key(|s| s.to_lowercase());
    if options {
        similar = similar.into_iter().map(|s| format!("--{s}")).collect();
    }
    match similar.len() {
        0 => String::new(),
        1 => format!("\n(Did you mean {}?)", similar[0]),
        _ => format!("\n(Did you mean one of {}?)", similar.join(", ")),
    }
}

// ---- Help ---------------------------------------------------------------

fn help_option() -> Opt {
    Opt::new("-h, --help", "Show help")
}

fn visible_options(cmd: &Cmd) -> Vec<Opt> {
    let mut list: Vec<Opt> = cmd.options.iter().filter(|o| !o.hidden).cloned().collect();
    list.push(help_option());
    list
}

/// (name, term, description) of each visible subcommand, then `help`.
fn visible_commands(cmd: &Cmd) -> Vec<(String, (String, String))> {
    let mut list: Vec<(String, (String, String))> = cmd
        .commands
        .iter()
        .filter(|c| !c.hidden)
        .map(|c| {
            let args: Vec<String> = c.args.iter().map(Arg::human).collect();
            let mut term = c.name.clone();
            if !c.options.is_empty() {
                term.push_str(" [options]");
            }
            if !args.is_empty() {
                term.push(' ');
                term.push_str(&args.join(" "));
            }
            let description = if c.summary.is_empty() {
                c.description.clone()
            } else {
                c.summary.clone()
            };
            (c.name.clone(), (term, description))
        })
        .collect();
    if cmd.has_help_command() {
        list.push((
            "help".into(),
            ("help [command]".into(), "Show help for a command".into()),
        ));
    }
    list
}

fn option_description(opt: &Opt) -> String {
    let quote = |v: &String| crate::js::stringify(&serde_json::Value::String(v.clone()));
    let mut extra = Vec::new();
    if let Some(choices) = &opt.choices {
        let listed: Vec<String> = choices.iter().map(quote).collect();
        extra.push(format!("choices: {}", listed.join(", ")));
    }
    if let Some(value) = &opt.default {
        extra.push(format!("default: {}", quote(value)));
    }
    if extra.is_empty() {
        return opt.description.clone();
    }
    let extra = format!("({})", extra.join(", "));
    if opt.description.is_empty() {
        extra
    } else {
        format!("{} {extra}", opt.description)
    }
}

fn argument_description(arg: &Arg) -> String {
    match &arg.choices {
        Some(choices) => {
            let listed: Vec<String> = choices
                .iter()
                .map(|c| crate::js::stringify(&serde_json::Value::String(c.clone())))
                .collect();
            let extra = format!("(choices: {})", listed.join(", "));
            if arg.description.is_empty() {
                extra
            } else {
                format!("{} {extra}", arg.description)
            }
        }
        None => arg.description.clone(),
    }
}

fn width(text: &str) -> usize {
    crate::js::utf16_len(text)
}

const MIN_WIDTH_TO_WRAP: usize = 40;

fn box_wrap(text: &str, width_limit: usize) -> String {
    if width_limit < MIN_WIDTH_TO_WRAP {
        return text.to_string();
    }
    let mut wrapped: Vec<String> = Vec::new();
    for line in text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) {
        // Chunks: leading whitespace plus a word.
        let mut chunks: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut in_word = false;
        for c in line.chars() {
            if c.is_whitespace() {
                if in_word {
                    chunks.push(std::mem::take(&mut current));
                    in_word = false;
                }
                current.push(c);
            } else {
                in_word = true;
                current.push(c);
            }
        }
        if in_word {
            chunks.push(current);
        }
        if chunks.is_empty() {
            wrapped.push(String::new());
            continue;
        }
        let mut iter = chunks.into_iter();
        let first = iter.next().unwrap_or_default();
        let mut sum_width = width(&first);
        let mut sum = vec![first];
        for chunk in iter {
            let w = width(&chunk);
            if sum_width + w <= width_limit {
                sum.push(chunk);
                sum_width += w;
                continue;
            }
            wrapped.push(sum.concat());
            let next = chunk.trim_start().to_string();
            sum_width = width(&next);
            sum = vec![next];
        }
        wrapped.push(sum.concat());
    }
    wrapped.join("\n")
}

fn format_item(term: &str, term_width: usize, description: &str, help_width: usize) -> String {
    if description.is_empty() {
        return format!("  {term}");
    }
    let padded = format!(
        "{term}{}",
        " ".repeat(term_width.saturating_sub(width(term)))
    );
    let remaining = help_width.saturating_sub(term_width + 4);
    let preformatted = description
        .split('\n')
        .skip(1)
        .any(|l| l.starts_with([' ', '\t']));
    let formatted = if remaining < MIN_WIDTH_TO_WRAP || preformatted {
        description.to_string()
    } else {
        box_wrap(description, remaining).replace('\n', &format!("\n{}", " ".repeat(term_width + 2)))
    };
    format!("  {padded}  {}", formatted.replace('\n', "\n  "))
}

/// The help text for the command at `path`, as Commander prints it.
pub fn format_help(root: &Cmd, path: &[usize], help_width: usize) -> String {
    let (cmd, chain) = walk(root, path);
    let names: Vec<&str> = chain.iter().map(|c| c.name.as_str()).collect();
    let mut usage_parts = vec!["[options]".to_string()];
    if !cmd.commands.is_empty() {
        usage_parts.push("[command]".into());
    }
    usage_parts.extend(cmd.args.iter().map(Arg::human));
    let mut output = vec![
        format!("Usage: {} {}", names.join(" "), usage_parts.join(" ")),
        String::new(),
    ];

    let args: Vec<&Arg> = if cmd.args.iter().any(|a| !a.description.is_empty()) {
        cmd.args.iter().collect()
    } else {
        Vec::new()
    };
    let options = visible_options(cmd);
    let globals: Vec<Opt> = chain[..chain.len() - 1]
        .iter()
        .rev()
        .flat_map(|c| c.options.clone())
        .collect();
    let commands = visible_commands(cmd);
    let term_width = options
        .iter()
        .chain(globals.iter())
        .map(|o| width(&o.flags))
        .chain(commands.iter().map(|(_, (t, _))| width(t)))
        .chain(args.iter().map(|a| width(&a.name)))
        .max()
        .unwrap_or(0);
    let item =
        |term: &str, description: &str| format_item(term, term_width, description, help_width);

    if !cmd.description.is_empty() {
        output.push(box_wrap(&cmd.description, help_width));
        output.push(String::new());
    }
    let mut section = |title: &str, items: Vec<String>| {
        if !items.is_empty() {
            output.push(title.to_string());
            output.extend(items);
            output.push(String::new());
        }
    };
    section(
        "Arguments:",
        args.iter()
            .map(|a| item(&a.name, &argument_description(a)))
            .collect(),
    );
    section(
        "Options:",
        options
            .iter()
            .map(|o| item(&o.flags, &option_description(o)))
            .collect(),
    );
    section(
        "Global Options:",
        globals
            .iter()
            .map(|o| item(&o.flags, &option_description(o)))
            .collect(),
    );
    section(
        "Commands:",
        commands.iter().map(|(_, (t, d))| item(t, d)).collect(),
    );
    let mut text = output.join("\n");
    for after in &cmd.after_help {
        if !after.is_empty() {
            text.push_str(after);
            text.push('\n');
        }
    }
    text
}

/// The terminal's width for help, or 80.
pub fn terminal_width(fd: i32) -> usize {
    #[cfg(unix)]
    {
        // SAFETY: TIOCGWINSZ fills a winsize struct we own; on failure we
        // fall back to 80.
        let mut size: libc::winsize = unsafe { std::mem::zeroed() };
        if unsafe { libc::isatty(fd) } == 1
            && unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut size) } == 0
            && size.ws_col > 0
        {
            return usize::from(size.ws_col);
        }
    }
    let _ = fd;
    80
}

/// The first value of positional argument `i`, or "".
pub fn arg(args: &[Vec<String>], i: usize) -> &str {
    args.get(i)
        .and_then(|v| v.first())
        .map(String::as_str)
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noop(_: &crate::context::Ctx, _: &[Vec<String>], _: &OptMap) -> crate::errors::Result<()> {
        Ok(())
    }

    fn tree() -> Cmd {
        let mut root = Cmd::new("nocal", "Root.");
        root.help_command = true;
        let mut version = Opt::new("--version", "Print the CLI version");
        version.version = true;
        root.options = vec![
            version,
            Opt::new("--json", "Print JSON"),
            Opt::new("--profile <name>", "Profile"),
        ];
        let whoami = Cmd::new("whoami", "Who.").action(Action::Run(noop));
        let api = Cmd::new("api", "Raw.")
            .arg(Arg::new("<method>", "Method"))
            .arg(Arg::new("<path>", "Path"))
            .option(Opt::new("-F, --field <key=value>", "Field").collect())
            .option(Opt::new("-i, --include", "Head"))
            .option(Opt::new("--view <name>", "View").choices(&["a".into(), "b".into()]))
            .option(Opt::new("--limit <n>", "Limit"))
            .action(Action::Run(noop));
        let get = Cmd::new("get", "Get.")
            .arg(Arg::new("<key>", "The setting").choices(&["api_url", "org"]))
            .action(Action::Run(noop));
        let mut config = Cmd::new("config", "Config.");
        config.commands.push(get);
        config.commands.push(
            Cmd::new("make", "Make.")
                .option(Opt::new("--title <title>", "Title").required())
                .action(Action::Run(noop)),
        );
        let mut trash = Cmd::new("trash", "Trash.");
        trash
            .commands
            .push(Cmd::new("list", "List.").action(Action::Spec(0)));
        let mut notes = Cmd::new("notes", "Notes.");
        notes.commands.push(trash);
        let mut stub = Cmd::new("blocked", "Not available yet")
            .arg(Arg::new("[args...]", ""))
            .action(Action::Blocked(0));
        stub.hidden = true;
        stub.allow_unknown = true;
        stub.allow_excess = true;
        root.commands = vec![whoami, api, config, notes, stub];
        root
    }

    fn run(argv: &[&str]) -> Outcome {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        parse(&tree(), &argv)
    }

    fn err(argv: &[&str]) -> String {
        match run(argv) {
            Outcome::Error(m) => m,
            other => panic!("{argv:?}: {other:?}"),
        }
    }

    #[test]
    fn errors_match_commander() {
        assert_eq!(err(&["frobnicate"]), "error: unknown command 'frobnicate'");
        assert_eq!(
            err(&["whoam"]),
            "error: unknown command 'whoam'\n(Did you mean whoami?)"
        );
        assert_eq!(
            err(&["whoami", "--bogus"]),
            "error: unknown option '--bogus'"
        );
        assert_eq!(
            err(&["whoami", "--jsno"]),
            "error: unknown option '--jsno'\n(Did you mean --json?)"
        );
        assert_eq!(
            err(&["whoami", "extra"]),
            "error: too many arguments for 'whoami'. Expected 0 arguments but got 1."
        );
        assert_eq!(
            err(&["api", "GET"]),
            "error: missing required argument 'path'"
        );
        assert_eq!(
            err(&["api", "GET", "/x", "--limit"]),
            "error: option '--limit <n>' argument missing"
        );
        assert_eq!(
            err(&["api", "GET", "/x", "--view", "c"]),
            "error: option '--view <name>' argument 'c' is invalid. Allowed choices are a, b."
        );
        assert_eq!(
            err(&["config", "get", "foo"]),
            "error: command-argument value 'foo' is invalid for argument 'key'. Allowed choices are api_url, org."
        );
        assert_eq!(err(&["config", "nope"]), "error: unknown command 'nope'");
        // A required option is checked before unknown options and arguments.
        assert_eq!(
            err(&["config", "make", "--bad", "x"]),
            "error: required option '--title <title>' not specified"
        );
        assert!(matches!(
            parse(
                &tree(),
                &["config".into(), "make".into(), "--title".into(), "".into()]
            ),
            Outcome::Run { .. }
        ));
    }

    #[test]
    fn non_ascii_short_options_do_not_panic() {
        assert_eq!(err(&["-é"]), "error: unknown option '-é'");
        assert_eq!(err(&["-😀"]), "error: unknown option '-😀'");
        assert_eq!(
            err(&["api", "GET", "/x", "-iä"]),
            "error: unknown option '-ä'"
        );
        let Outcome::Run { opts, .. } = run(&["api", "GET", "/x", "-Fé=1", "-F😀=2"]) else {
            panic!()
        };
        assert_eq!(opts.list("field"), vec!["é=1", "😀=2"]);
    }

    #[test]
    fn options_and_values() {
        let Outcome::Run {
            args,
            opts,
            globals,
            ..
        } = run(&[
            "--json",
            "api",
            "-iF",
            "a=1",
            "GET",
            "/x",
            "--field=b=2",
            "--limit",
            "-5",
            "-Fc=3",
            "--profile",
            "w",
        ])
        else {
            panic!()
        };
        assert_eq!(args, vec![vec!["GET".to_string()], vec!["/x".to_string()]]);
        assert_eq!(opts.list("field"), vec!["a=1", "b=2", "c=3"]);
        assert!(opts.flag("include"));
        assert_eq!(opts.str("limit"), Some("-5"));
        assert!(globals.flag("json"));
        assert_eq!(globals.str("profile"), Some("w"));
    }

    #[test]
    fn help_and_version() {
        assert!(matches!(run(&["whoami", "--version"]), Outcome::Version));
        assert!(matches!(
            run(&["frobnicate", "--version"]),
            Outcome::Version
        ));
        assert!(matches!(run(&["whoami", "-h"]), Outcome::Help { path } if path == vec![0]));
        assert!(matches!(run(&["help", "api"]), Outcome::Help { path } if path == vec![1]));
        assert!(
            matches!(run(&["notes", "help", "trash"]), Outcome::Help { path } if path == vec![3, 0])
        );
        assert!(matches!(run(&["help", "nope"]), Outcome::HelpError { path } if path.is_empty()));
        assert!(matches!(run(&["notes"]), Outcome::HelpError { path } if path == vec![3]));
        assert!(
            matches!(run(&["notes", "trash", "--json"]), Outcome::HelpError { path } if path == vec![3, 0])
        );
        assert_eq!(
            err(&["notes", "--bogus"]),
            "error: unknown option '--bogus'"
        );
        // A value that looks like --help is a value.
        assert!(matches!(
            run(&["api", "GET", "/x", "-F", "--help"]),
            Outcome::Run { .. }
        ));
    }

    #[test]
    fn stubs_take_anything() {
        assert!(matches!(
            run(&["blocked", "a", "--x", "-y"]),
            Outcome::Run {
                action: Action::Blocked(0),
                ..
            }
        ));
    }

    #[test]
    fn double_dash() {
        let Outcome::Run { args, .. } = run(&["api", "GET", "--", "-x"]) else {
            panic!()
        };
        assert_eq!(args[1], vec!["-x".to_string()]);
    }

    #[test]
    fn help_layout() {
        let text = format_help(&tree(), &[1], 80);
        assert!(text.starts_with(
            "Usage: nocal api [options] <method> <path>\n\nRaw.\n\nArguments:\n  method"
        ));
        assert!(text.contains("\nOptions:\n  -F, --field <key=value>  Field\n"));
        assert!(text.contains("  --view <name>            View (choices: \"a\", \"b\")\n"));
        assert!(text.contains("  -h, --help               Show help\n"));
        assert!(text.contains("\nGlobal Options:\n  --version"));
        let root = format_help(&tree(), &[], 80);
        assert!(root.contains("\nCommands:\n  whoami"));
        assert!(root.contains("  api [options] <method> <path>"));
        assert!(root.contains("  help [command]"));
        assert!(!root.contains("blocked"));
        assert!(!root.contains("Global Options"));
    }

    #[test]
    fn wraps_like_commander() {
        assert_eq!(box_wrap("aaa bbb ccc", 40), "aaa bbb ccc");
        let long = "word ".repeat(20);
        let wrapped = box_wrap(long.trim_end(), 40);
        assert!(wrapped.lines().all(|l| l.len() <= 40));
        assert!(negative_number("-5"));
        assert!(negative_number("-.5e+3"));
        assert!(!negative_number("-x"));
    }
}
