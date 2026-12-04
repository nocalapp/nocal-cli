//! Generated commands (port of `src/spec/run.ts`).
//!
//! `spec/commands.json` is written by `scripts/generate-commands.mjs` from
//! the schema and the manifest, and its `--check` is the drift check. Each spec becomes a command: path parameters
//! are arguments, query parameters and top-level body fields are flags, and
//! the response is printed by the generated-command JSON rules.

use crate::args::{Action, Arg, Cmd, Opt, OptMap, OptMapExt, OptValue};
use crate::body::{build_body, parse_field};
use crate::config::LONG_TIMEOUT_SECONDS;
use crate::context::Ctx;
use crate::errors::{
    CliError, EXIT_USAGE, Result, api_error, sanitize_body, strip_control, usage_error,
};
use crate::http::{ApiRequest, RequestBody};
use crate::paging::{
    BeforeQuery, MAX_LIMIT, PageQuery, before_query, list_text, page_query, to_before_list_output,
    to_page_list_output,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::OnceLock;

const SPEC_JSON: &str = include_str!("../../../spec/commands.json");

// Every struct denies unknown fields and every closed set of values is an
// enum, so a new value in the spec fails `cargo test` (the spec loads in a
// test) instead of falling through a default case.

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpecFile {
    #[serde(rename = "$about")]
    pub about: String,
    #[serde(rename = "schemaVersion")]
    pub schema_version: String,
    pub nouns: Map<String, Value>,
    pub commands: Vec<CommandSpec>,
    pub blocked: Vec<BlockedSpec>,
    pub removed: Vec<RemovedSpec>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommandSpec {
    pub operation_id: String,
    pub command: Vec<String>,
    pub method: String,
    pub path: String,
    pub summary: String,
    #[serde(default)]
    pub description: String,
    pub scopes: Vec<String>,
    pub path_params: Vec<PathParam>,
    pub query: Vec<FieldSpec>,
    pub body: Option<BodySpec>,
    pub response: ResponseSpec,
    pub destructive: bool,
    pub max_limit: Option<u64>,
    pub columns: Option<Vec<String>>,
    pub fixed_query: Option<Map<String, Value>>,
    pub confirm: Option<String>,
    pub preview_flag: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathParam {
    pub name: String,
    pub description: Option<String>,
}

/// The value type of a flag. `File` is a multipart upload (a local path).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueType {
    String,
    Integer,
    Number,
    Boolean,
    Array,
    Object,
    File,
}

impl ValueType {
    pub fn as_str(self) -> &'static str {
        match self {
            ValueType::String => "string",
            ValueType::Integer => "integer",
            ValueType::Number => "number",
            ValueType::Boolean => "boolean",
            ValueType::Array => "array",
            ValueType::Object => "object",
            ValueType::File => "file",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldSpec {
    pub name: String,
    pub flag: String,
    #[serde(rename = "type")]
    pub kind: ValueType,
    pub item_type: Option<ValueType>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub nullable: bool,
    pub description: Option<String>,
    #[serde(rename = "enum")]
    pub choices: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContentType {
    Json,
    Multipart,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BodySpec {
    pub content_type: ContentType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub input_only: bool,
    pub fields: Vec<FieldSpec>,
}

/// How the response is read and printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResponseKind {
    Json,
    Page,
    Before,
    Array,
    Empty,
    Binary,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResponseSpec {
    pub kind: ResponseKind,
    pub items_key: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BlockedSpec {
    pub command: Vec<String>,
    pub operation_id: String,
    pub reason: String,
    pub method: String,
    pub path: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemovedSpec {
    pub command: Vec<String>,
    pub message: String,
}

/// The embedded spec, parsed once.
pub fn specs() -> &'static SpecFile {
    static SPECS: OnceLock<SpecFile> = OnceLock::new();
    SPECS.get_or_init(|| serde_json::from_str(SPEC_JSON).expect("spec/commands.json is valid"))
}

// ---- The command tree ---------------------------------------------------

/// Add every generated command, then the hidden stubs for reserved and
/// removed names. Register after the curated commands.
pub fn register(root: &mut Cmd) {
    register_from(root, specs());
}

fn register_from(root: &mut Cmd, file: &SpecFile) {
    for (i, spec) in file.commands.iter().enumerate() {
        let (words, name) = spec.command.split_at(spec.command.len() - 1);
        let parent = group_for(root, words, &file.nouns, false);
        assert!(
            parent.find(&name[0]).is_none(),
            "Generated command \"{}\" clashes with an existing command.",
            spec.command.join(" ")
        );
        parent.commands.push(spec_command(spec, i));
    }
    let stub = |name: &str, description: String, action: Action| {
        let mut cmd = Cmd::new(name, &description)
            .arg(Arg::new("[args...]", ""))
            .action(action);
        cmd.hidden = true;
        cmd.allow_unknown = true;
        cmd.allow_excess = true;
        cmd
    };
    for (i, s) in file.blocked.iter().enumerate() {
        let (words, name) = s.command.split_at(s.command.len() - 1);
        let parent = group_for(root, words, &file.nouns, true);
        if parent.find(&name[0]).is_none() {
            parent.commands.push(stub(
                &name[0],
                format!("Not available yet ({})", s.reason),
                Action::Blocked(i),
            ));
        }
    }
    for (i, s) in file.removed.iter().enumerate() {
        let (words, name) = s.command.split_at(s.command.len() - 1);
        let parent = group_for(root, words, &file.nouns, true);
        if parent.find(&name[0]).is_none() {
            parent
                .commands
                .push(stub(&name[0], "Removed".into(), Action::Removed(i)));
        }
    }
}

/// Find or make the group for `words`. A group made only for hidden stubs
/// is hidden; a real command that joins it shows it again.
fn group_for<'a>(
    root: &'a mut Cmd,
    words: &[String],
    nouns: &Map<String, Value>,
    hidden: bool,
) -> &'a mut Cmd {
    let mut current = root;
    for i in 0..words.len() {
        let key = words[..=i].join(" ");
        let index = match current.find(&words[i]) {
            Some(index) => {
                // A command is a leaf: nothing may hang under a command
                // that runs, or its own arguments would read as commands.
                assert!(
                    current.commands[index].action.is_none(),
                    "Generated command \"{} ...\" goes under the command \"{key}\".",
                    key
                );
                if !hidden {
                    current.commands[index].hidden = false;
                }
                index
            }
            None => {
                let description = nouns
                    .get(&key)
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or(format!("{key} commands"));
                let mut group = Cmd::new(&words[i], &description);
                group.hidden = hidden;
                current.commands.push(group);
                current.commands.len() - 1
            }
        };
        current = &mut current.commands[index];
    }
    current
}

/// Flags that take scalar values.
fn is_flag_field(field: &FieldSpec) -> bool {
    match field.kind {
        ValueType::Object => false,
        ValueType::Array => field
            .item_type
            .is_some_and(|t| !matches!(t, ValueType::Object | ValueType::Array | ValueType::File)),
        ValueType::String
        | ValueType::Integer
        | ValueType::Number
        | ValueType::Boolean
        | ValueType::File => true,
    }
}

/// An optional boolean: `--x` sends true, `--no-x` false, neither nothing.
fn is_switch(field: &FieldSpec) -> bool {
    field.kind == ValueType::Boolean && !field.required
}

fn options_for(field: &FieldSpec, from_body: bool) -> Vec<Opt> {
    let is_array = field.kind == ValueType::Array;
    let scalar = if is_array {
        field.item_type.unwrap_or(ValueType::String)
    } else {
        field.kind
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(d) = field.description.as_deref().filter(|d| !d.is_empty()) {
        parts.push(d.to_string());
    }
    if field.required {
        parts.push("Required.".into());
    }
    if is_array {
        parts.push("Repeat for more than one.".into());
    }
    if from_body && field.nullable && field.kind != ValueType::Boolean {
        parts.push("Pass null to send JSON null.".into());
    }
    if !from_body && field.description.as_deref().is_none_or(str::is_empty) {
        parts.push(format!("Query parameter {}.", field.name));
    }
    let help = if parts.is_empty() {
        format!("The {} field.", field.name)
    } else {
        parts.join(" ")
    };
    if is_switch(field) {
        let no = if field.nullable && from_body {
            format!(
                "Send {}=false. (Leave both out to keep it as it is.)",
                field.name
            )
        } else {
            format!("Send {}=false.", field.name)
        };
        return vec![
            Opt::new(&format!("--{}", field.flag), &format!("{help} Sends true.")),
            Opt::new(&format!("--no-{}", field.flag), &no),
        ];
    }
    let placeholder = if scalar == ValueType::Boolean {
        "true|false"
    } else if field.kind == ValueType::File {
        "path"
    } else {
        "value"
    };
    let mut option = Opt::new(&format!("--{} <{placeholder}>", field.flag), &help);
    let values = field
        .choices
        .clone()
        .or_else(|| (scalar == ValueType::Boolean).then(|| vec!["true".into(), "false".into()]));
    if let Some(mut values) = values {
        if field.nullable && from_body && !is_array {
            values.push("null".into());
        }
        option = option.choices(&values);
    }
    if is_array {
        option = option.collect();
    }
    vec![option]
}

/// The option fields of a spec, in order: (attribute, field, from body).
fn option_fields(spec: &CommandSpec) -> Vec<(Vec<Opt>, FieldSpec, bool)> {
    let mut list = Vec::new();
    for field in &spec.query {
        let mut f = field.clone();
        if f.kind == ValueType::Object {
            f.kind = ValueType::String;
        }
        list.push((options_for(&f, false), field.clone(), false));
    }
    if let Some(body) = &spec.body
        && !body.input_only
    {
        for field in body.fields.iter().filter(|f| is_flag_field(f)) {
            list.push((options_for(field, true), field.clone(), true));
        }
    }
    list
}

fn page_options(max: u64) -> [Opt; 2] {
    let fallback = if max == MAX_LIMIT {
        format!("the API's page size, {MAX_LIMIT}")
    } else {
        "the API's page size".into()
    };
    [
        Opt::new(
            "--limit <n>",
            &format!("Items per page, 1 to {max} (default: {fallback})"),
        ),
        Opt::new(
            "--cursor <cursor>",
            "Get the page after this one: the `next` value from the last page",
        ),
    ]
}

fn spec_command(spec: &CommandSpec, index: usize) -> Cmd {
    let name = spec.command.last().cloned().unwrap_or_default();
    let description = if spec.description.is_empty() {
        &spec.summary
    } else {
        &spec.description
    };
    let mut cmd = Cmd::new(&name, description);
    cmd.summary = spec.summary.clone();
    for p in &spec.path_params {
        let d = p.description.clone().unwrap_or(format!("The {}", p.name));
        cmd.args.push(Arg::new(&format!("<{}>", p.name), &d));
    }
    let fields = option_fields(spec);
    let query_count = spec.query.len();
    for (opts, _, _) in &fields[..query_count] {
        cmd.options.extend(opts.iter().cloned());
    }
    if matches!(
        spec.response.kind,
        ResponseKind::Page | ResponseKind::Before
    ) {
        cmd.options
            .extend(page_options(spec.max_limit.unwrap_or(MAX_LIMIT)));
    }
    for (opts, _, _) in &fields[query_count..] {
        cmd.options.extend(opts.iter().cloned());
    }
    if spec
        .body
        .as_ref()
        .is_some_and(|b| b.content_type == ContentType::Json)
    {
        cmd.options.push(
            Opt::new(
                "-F, --field <key=value>",
                "Add a typed body field (true, false, null and integers become JSON). key[]=value builds a list",
            )
            .collect(),
        );
        cmd.options
            .push(Opt::new("-f, --raw-field <key=value>", "Add a string body field").collect());
        cmd.options.push(Opt::new(
            "--input <file>",
            "Read the JSON body from a file, or \"-\" for stdin. Flags and fields are added on top",
        ));
    }
    if spec.response.kind == ResponseKind::Binary {
        cmd.options.push(Opt::new(
            "--output <file>",
            "Write the file here, or \"-\" for stdout. Required",
        ));
    }
    if spec.destructive {
        cmd.options.push(Opt::new(
            "--yes",
            "Do it without asking. Scripts must pass it",
        ));
    }
    let input_only: Vec<&FieldSpec> = match &spec.body {
        Some(b) if !b.input_only => b.fields.iter().filter(|f| !is_flag_field(f)).collect(),
        _ => Vec::new(),
    };
    cmd.after_help.push(help_footer(spec, &input_only));
    cmd.action(Action::Spec(index))
}

fn all_fields(spec: &CommandSpec) -> impl Iterator<Item = &FieldSpec> {
    spec.query
        .iter()
        .chain(spec.body.iter().flat_map(|b| b.fields.iter()))
}

fn preview_flag_name(spec: &CommandSpec) -> Option<&str> {
    let preview = spec.preview_flag.as_deref()?;
    all_fields(spec)
        .find(|f| f.name == preview)
        .map(|f| f.flag.as_str())
}

fn usage_line(spec: &CommandSpec) -> String {
    let mut words = vec!["nocal".to_string()];
    words.extend(spec.command.iter().cloned());
    words.extend(spec.path_params.iter().map(|p| format!("<{}>", p.name)));
    words.join(" ")
}

fn help_footer(spec: &CommandSpec, input_only: &[&FieldSpec]) -> String {
    let mut lines = vec![
        String::new(),
        format!("API: {} {} ({})", spec.method, spec.path, spec.operation_id),
        format!("Needs scope: {}", spec.scopes.join(" ")),
    ];
    if spec.destructive {
        let preview = preview_flag_name(spec)
            .map(|p| format!(" With --{p} it only previews, so it does not ask."))
            .unwrap_or_default();
        lines.push(format!(
            "Asks before it runs. In a script, pass --yes, or it exits 2 (confirmation_required).{preview}"
        ));
    }
    if let Some(fixed) = &spec.fixed_query {
        let pairs: Vec<String> = fixed
            .iter()
            .map(|(k, v)| format!("{k}={}", crate::js::to_js_string(v)))
            .collect();
        lines.push(format!("Always sends {}.", pairs.join(", ")));
    }
    let multipart = spec
        .body
        .as_ref()
        .is_some_and(|b| b.content_type == ContentType::Multipart);
    if spec.response.kind == ResponseKind::Binary || multipart {
        lines.push(format!(
            "Waits up to {} minutes for the file, or NOCAL_TIMEOUT seconds when that is longer.",
            crate::js::to_js_string(&crate::js::json_number(LONG_TIMEOUT_SECONDS / 60.0))
        ));
    }
    if !input_only.is_empty() {
        let list: Vec<String> = input_only
            .iter()
            .map(|f| {
                format!(
                    "{} ({}{})",
                    f.name,
                    f.kind.as_str(),
                    if f.required { ", required" } else { "" }
                )
            })
            .collect();
        lines.push(format!("Send with -F or --input: {}", list.join(", ")));
    }
    let body_input_only = spec.body.as_ref().is_some_and(|b| b.input_only);
    if body_input_only {
        lines.push("The body is too nested for flags. Send it with --input <file>.".into());
    }
    lines.push(
        match spec.response.kind {
            ResponseKind::Json => "Output: the API's JSON object.",
            ResponseKind::Page => "Output: {\"items\":[...],\"next\":<cursor or null>,\"count\":<total>}. Pass next back with --cursor.",
            ResponseKind::Before => "Output: {\"items\":[...],\"next\":<cursor or null>}. Pass next back with --cursor.",
            ResponseKind::Array => "Output: {\"items\":[...],\"next\":null}.",
            ResponseKind::Empty => "Output: {\"ok\":true} plus the ids from the path.",
            ResponseKind::Binary => "Output: the file goes to --output; prints {\"path\",\"bytes\"}.",
        }
        .to_string(),
    );
    let required: String = all_fields(spec)
        .filter(|f| f.required && is_flag_field(f) && !body_input_only)
        .map(|f| {
            format!(
                " --{} <{}>",
                f.flag,
                if f.kind == ValueType::Boolean {
                    "true|false"
                } else {
                    &f.flag
                }
            )
        })
        .collect();
    let extra = format!(
        "{}{}",
        if spec.destructive { " --yes" } else { "" },
        if spec.response.kind == ResponseKind::Binary {
            " --output <file>"
        } else {
            ""
        }
    );
    lines.push(String::new());
    lines.push("Example:".into());
    lines.push(format!("  {}{required}{extra}", usage_line(spec)));
    lines.join("\n")
}

// ---- Stubs --------------------------------------------------------------

fn blocked_reason(reason: &str) -> &'static str {
    match reason {
        "no_oauth_scope" => "the nocal API does not open it to apps such as the CLI yet",
        "not_in_cli_cap" => "the CLI's login cannot ask for the permission it needs yet",
        "knox_only" => "only nocal's own apps can call it",
        _ => "undefined",
    }
}

/// Replace each `{name}` in a path template.
fn replace_params(template: &str, mut f: impl FnMut(&str) -> Result<String>) -> Result<String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let Some(len) = rest[start + 1..].find('}').filter(|l| *l > 0) else {
            out.push_str(&rest[..=start]);
            rest = &rest[start + 1..];
            continue;
        };
        out.push_str(&rest[..start]);
        out.push_str(&f(&rest[start + 1..start + 1 + len])?);
        rest = &rest[start + len + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

pub fn not_available_yet(index: usize) -> CliError {
    let stub = &specs().blocked[index];
    let path = replace_params(&stub.path, |name| Ok(format!("<{name}>"))).unwrap_or_default();
    let route = format!("nocal api {} {path}", stub.method);
    CliError::new(
        format!(
            "nocal {} is not available yet: {}. For now, use the nocal app, or `{route}` with a first-party token (see `nocal login --help`).",
            stub.command.join(" "),
            blocked_reason(&stub.reason)
        ),
        "not_available_yet",
        EXIT_USAGE,
    )
    .with_field("reason", Value::String(stub.reason.clone()))
}

pub fn command_removed(index: usize) -> CliError {
    let stub = &specs().removed[index];
    CliError::new(
        format!(
            "nocal {} was removed. {}",
            stub.command.join(" "),
            stub.message
        ),
        "command_removed",
        EXIT_USAGE,
    )
}

// ---- Running ------------------------------------------------------------

/// Fill a path template. Each value is URL-encoded; "." and ".." are refused.
pub fn fill_path(template: &str, values: &[(String, String)]) -> Result<String> {
    replace_params(template, |name| {
        let text = values
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .unwrap_or("");
        if text == "." || text == ".." {
            return Err(usage_error(format!(
                "{} is not a valid {name}.",
                crate::js::stringify(&Value::String(text.into()))
            )));
        }
        Ok(crate::js::encode_uri_component(text))
    })
}

fn convert(value: &str, kind: ValueType, flag: &str) -> Result<Value> {
    match kind {
        ValueType::Integer => {
            let digits = value.strip_prefix('-').unwrap_or(value);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err(usage_error(format!("--{flag} must be a whole number.")));
            }
            Ok(crate::js::json_number(
                crate::js::number(value).unwrap_or(0.0),
            ))
        }
        ValueType::Number => match crate::js::number(value) {
            Some(n) if !crate::js::trim(value).is_empty() && n.is_finite() => {
                Ok(crate::js::json_number(n))
            }
            _ => Err(usage_error(format!("--{flag} must be a number."))),
        },
        ValueType::Boolean => Ok(Value::Bool(value == "true")),
        ValueType::String | ValueType::Array | ValueType::Object | ValueType::File => {
            Ok(Value::String(value.into()))
        }
    }
}

fn field_value(field: &FieldSpec, raw: &OptValue, from_body: bool) -> Result<Value> {
    match raw {
        OptValue::Bool(b) => Ok(Value::Bool(*b)),
        OptValue::Str(s) if from_body && field.nullable && s == "null" => Ok(Value::Null),
        OptValue::List(items) => {
            let kind = field.item_type.unwrap_or(ValueType::String);
            Ok(Value::Array(
                items
                    .iter()
                    .map(|v| convert(v, kind, &field.flag))
                    .collect::<Result<_>>()?,
            ))
        }
        OptValue::Str(s) if field.kind == ValueType::Array => {
            let kind = field.item_type.unwrap_or(ValueType::String);
            Ok(Value::Array(vec![convert(s, kind, &field.flag)?]))
        }
        OptValue::Str(s) => convert(s, field.kind, &field.flag),
    }
}

pub fn run(ctx: &Ctx, index: usize, positional: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let spec = &specs().commands[index];
    let mut path_values: Vec<(String, String)> = Vec::new();
    for (i, p) in spec.path_params.iter().enumerate() {
        let value = positional
            .get(i)
            .and_then(|v| v.first())
            .cloned()
            .unwrap_or_default();
        path_values.push((p.name.clone(), value));
    }
    let path = fill_path(&spec.path, &path_values)?;
    let kind = spec.response.kind;
    let output = opts.str("output");
    if kind == ResponseKind::Binary && output.is_none() {
        return Err(usage_error("Pass --output <file> (or \"-\" for stdout)."));
    }

    let mut query: Vec<(String, String)> = Vec::new();
    let mut body_flags: Vec<(String, Value)> = Vec::new();
    for (options, field, from_body) in option_fields(spec) {
        let Some(raw) = opts.get(&options[0].attr()) else {
            if field.required && !from_body {
                return Err(usage_error(format!("--{} is required.", field.flag)));
            }
            continue;
        };
        let value = field_value(&field, raw, from_body)?;
        if from_body {
            body_flags.push((field.name.clone(), value));
        } else {
            match value {
                Value::Array(items) => query.extend(
                    items
                        .iter()
                        .map(|v| (field.name.clone(), crate::js::to_js_string(v))),
                ),
                v => query.push((field.name.clone(), crate::js::to_js_string(&v))),
            }
        }
    }
    if let Some(fixed) = &spec.fixed_query {
        for (k, v) in fixed {
            query.push((k.clone(), crate::js::to_js_string(v)));
        }
    }
    let max = spec.max_limit.unwrap_or(MAX_LIMIT);
    let mut page = PageQuery::default();
    let mut before = BeforeQuery::default();
    if kind == ResponseKind::Page {
        page = page_query(opts.str("limit"), opts.str("cursor"), max)?;
        if let Some(n) = page.per_page {
            query.push(("per_page".into(), n.to_string()));
        }
        if let Some(n) = page.page {
            query.push(("page".into(), n.to_string()));
        }
    } else if kind == ResponseKind::Before {
        before = before_query(opts.str("limit"), opts.str("cursor"), max)?;
        if let Some(n) = before.limit {
            query.push(("limit".into(), n.to_string()));
        }
        if let Some(b) = &before.before {
            query.push(("before".into(), b.clone()));
        }
    }

    // Ask before reading stdin, so a script without --yes fails at once. A
    // preview (such as --dry-run) changes nothing, so it does not ask.
    let preview = spec.preview_flag.as_deref().is_some_and(|p| {
        body_flags
            .iter()
            .any(|(n, v)| n == p && *v == Value::Bool(true))
            || query.iter().any(|(n, v)| n == p && v == "true")
    });
    if spec.destructive && !preview {
        let mut words = vec!["nocal".to_string()];
        words.extend(spec.command.iter().cloned());
        words.extend(path_values.iter().map(|(_, v)| v.clone()));
        let command_line = words.join(" ");
        let question = match &spec.confirm {
            Some(template) => fill_angle(template, &path_values),
            None => {
                let summary = spec
                    .summary
                    .strip_suffix(['.', '!', '?'])
                    .unwrap_or(&spec.summary);
                format!("{summary}: {command_line}?")
            }
        };
        crate::confirm::confirm_action(opts.flag("yes"), &question, &command_line)?;
    }

    let mut request = ApiRequest::new(&spec.method, path);
    request.query = query;
    match spec.body.as_ref().map(|b| b.content_type) {
        Some(ContentType::Json) => {
            if let Some(body) = json_body(spec, opts, body_flags)? {
                request.body = RequestBody::Json(body);
            }
        }
        Some(ContentType::Multipart) => request.body = multipart_body(spec, &body_flags)?,
        None => {}
    }
    if kind == ResponseKind::Binary {
        request.binary = true;
        request.stream = true;
    }
    if kind == ResponseKind::Binary
        || spec
            .body
            .as_ref()
            .is_some_and(|b| b.content_type == ContentType::Multipart)
    {
        request.long = true;
    }

    let api = ctx.api()?;
    let response = api.request(&request)?;
    if !response.ok {
        return Err(api.error_for(&response));
    }
    let out = ctx.output();
    if kind == ResponseKind::Binary
        && response.data.is_none()
        && (response.stream.is_some() || response.bytes.is_some())
    {
        return crate::download::write_download(&out, output.unwrap_or("-"), response);
    }
    let Some(data) = response.data else {
        if !response.text.is_empty() {
            let ct = if response.content_type.is_empty() {
                "(none)"
            } else {
                &response.content_type
            };
            return Err(api_error(
                format!(
                    "Expected JSON from {} but got content type {ct} (HTTP {}).",
                    response.url, response.status
                ),
                Some(response.status),
            ));
        }
        let mut ok = Map::new();
        ok.insert("ok".into(), Value::Bool(true));
        for (name, value) in path_values {
            ok.insert(name, Value::String(value));
        }
        out.result(&Value::Object(ok), |_| "Done.".into());
        return Ok(());
    };
    let result = normalize_result(spec, data, &page, &before)?;
    out.result(&result, |v| to_text(spec.columns.as_deref(), v));
    Ok(())
}

/// `<name>` in a confirm template becomes the path value.
fn fill_angle(template: &str, values: &[(String, String)]) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('<') {
        let Some(len) = rest[start + 1..].find('>').filter(|l| *l > 0) else {
            out.push_str(&rest[..=start]);
            rest = &rest[start + 1..];
            continue;
        };
        let name = &rest[start + 1..start + 1 + len];
        out.push_str(&rest[..start]);
        match values.iter().find(|(n, _)| n == name) {
            Some((_, v)) => out.push_str(v),
            None => out.push_str(&rest[start..start + len + 2]),
        }
        rest = &rest[start + len + 2..];
    }
    out.push_str(rest);
    out
}

fn json_body(
    spec: &CommandSpec,
    opts: &OptMap,
    body_flags: Vec<(String, Value)>,
) -> Result<Option<Value>> {
    let body_spec = spec.body.as_ref().expect("json body");
    let mut fields = Vec::new();
    for f in opts.list("field") {
        fields.push(parse_field(&f, true)?);
    }
    for f in opts.list("rawField") {
        fields.push(parse_field(&f, false)?);
    }
    let base: Option<Value> = match opts.str("input") {
        Some(source) => {
            let text = crate::input::read_text_input(source, "--input")?;
            Some(serde_json::from_str(&text).map_err(|_| usage_error("--input must be JSON."))?)
        }
        None => None,
    };
    let mut extra = build_body(&fields)?;
    for (name, value) in body_flags {
        if extra.contains_key(&name) {
            return Err(usage_error(format!(
                "Field \"{name}\" is set both by a flag and by -F/-f."
            )));
        }
        extra.insert(name, value);
    }
    let has_extra = !extra.is_empty();
    let mut body = match base {
        Some(Value::Object(map)) => map,
        Some(other) => {
            if has_extra {
                return Err(usage_error(
                    "--input is not a JSON object, so flags and -F fields cannot be added to it.",
                ));
            }
            return Ok(Some(other));
        }
        None => {
            if !has_extra && !body_spec.required {
                return Ok(None);
            }
            Map::new()
        }
    };
    for (k, v) in extra {
        body.insert(k, v);
    }
    for field in &body_spec.fields {
        if field.required && !body.contains_key(&field.name) {
            let how = if is_flag_field(field) && !body_spec.input_only {
                format!("--{}", field.flag)
            } else {
                format!("-F {}=... or --input", field.name)
            };
            return Err(usage_error(format!(
                "The {} field is required. Pass {how}.",
                field.name
            )));
        }
    }
    Ok(Some(Value::Object(body)))
}

/// A multipart form, encoded as fetch's FormData encodes it.
fn multipart_body(spec: &CommandSpec, body_flags: &[(String, Value)]) -> Result<RequestBody> {
    let boundary = format!("----formdata-nocal-{}", crate::private_file::random_hex(12));
    let mut bytes: Vec<u8> = Vec::new();
    let escape = |s: &str| {
        s.replace('\n', "%0A")
            .replace('\r', "%0D")
            .replace('"', "%22")
    };
    for field in &spec.body.as_ref().expect("multipart body").fields {
        let Some((_, value)) = body_flags.iter().find(|(n, _)| *n == field.name) else {
            if field.required {
                return Err(usage_error(format!("--{} is required.", field.flag)));
            }
            continue;
        };
        if field.kind == ValueType::File {
            let path = crate::js::to_js_string(value);
            let content = std::fs::read(&path).map_err(|e| {
                usage_error(format!(
                    "Could not read --{} file {path}: {}",
                    field.flag,
                    crate::input::node_message(&e, "open", &path)
                ))
            })?;
            let filename = std::path::Path::new(&path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            bytes.extend(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n",
                    escape(&field.name),
                    escape(&filename)
                )
                .as_bytes(),
            );
            bytes.extend(content);
            bytes.extend(b"\r\n");
        } else {
            let items: Vec<Value> = match value {
                Value::Array(items) => items.clone(),
                v => vec![v.clone()],
            };
            for item in items {
                let text = crate::js::to_js_string(&item)
                    .replace("\r\n", "\n")
                    .replace('\r', "\n")
                    .replace('\n', "\r\n");
                bytes.extend(
                    format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{text}\r\n", escape(&field.name)).as_bytes(),
                );
            }
        }
    }
    bytes.extend(format!("--{boundary}--\r\n").as_bytes());
    Ok(RequestBody::Multipart {
        content_type: format!("multipart/form-data; boundary={boundary}"),
        bytes,
    })
}

/// The generated-command JSON rules: a DRF page is `{items, next, count}`,
/// a before page `{items, next}`, an array `{items, next: null}`, an object
/// as is, any other value `{value}`.
pub fn normalize_result(
    spec: &CommandSpec,
    data: Value,
    page: &PageQuery,
    before: &BeforeQuery,
) -> Result<Value> {
    if let Value::Object(record) = &data {
        if spec.response.kind == ResponseKind::Page
            && record.get("results").is_some_and(Value::is_array)
        {
            return to_page_list_output(record, page);
        }
        if spec.response.kind == ResponseKind::Before
            && let Some(key) = &spec.response.items_key
            && let Some(Value::Array(items)) = record.get(key)
        {
            return to_before_list_output(
                items.clone(),
                record.get("has_more") == Some(&Value::Bool(true)),
                before,
            );
        }
    }
    Ok(match data {
        Value::Array(items) => json!({"items": items, "next": null}),
        Value::Object(_) => data,
        other => json!({"value": other}),
    })
}

const LABEL_KEYS: [&str; 8] = [
    "title", "name", "summary", "label", "value", "email", "status", "kind",
];

fn default_columns(item: Option<&Value>) -> Vec<String> {
    let Some(Value::Object(map)) = item else {
        return Vec::new();
    };
    let label = LABEL_KEYS.iter().find(|k| map.contains_key(**k));
    if map.contains_key("id") {
        return match label {
            Some(l) => vec!["id".into(), l.to_string()],
            None => vec!["id".into()],
        };
    }
    map.iter()
        .filter(|(_, v)| !v.is_object() && !v.is_array())
        .take(3)
        .map(|(k, _)| k.clone())
        .collect()
}

fn cell(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "-".into(),
        Some(Value::Array(items)) => format!(
            "[{} item{}]",
            items.len(),
            if items.len() == 1 { "" } else { "s" }
        ),
        Some(v @ Value::Object(_)) => {
            let text = crate::js::stringify(v);
            let text = if crate::js::utf16_len(&text) > 80 {
                format!("{}...", crate::js::utf16_prefix(&text, 77))
            } else {
                text
            };
            strip_control(&text)
        }
        Some(v) => strip_control(&crate::js::to_js_string(v)),
    }
}

/// The text a generated command prints on a terminal.
pub fn to_text(columns: Option<&[String]>, value: &Value) -> String {
    if let Some(items) = value.get("items").and_then(Value::as_array)
        && value.get("next").is_some()
    {
        let columns: Vec<String> = match columns {
            Some(c) => c.to_vec(),
            None => default_columns(items.first()),
        };
        return list_text(value, "No results.", |item| {
            columns
                .iter()
                .map(|c| cell(item.as_object().and_then(|m| m.get(c))))
                .collect::<Vec<_>>()
                .join("  ")
        });
    }
    let Value::Object(map) = value else {
        return cell(Some(value));
    };
    let mut lines = Vec::new();
    for (key, v) in map {
        match v {
            Value::String(s) if s.contains('\n') => {
                lines.push(format!("{}:", strip_control(key)));
                lines.extend(sanitize_body(s).split('\n').map(|l| format!("  {l}")));
            }
            _ => lines.push(format!("{}: {}", strip_control(key), cell(Some(v)))),
        }
    }
    if lines.is_empty() {
        "Done.".into()
    } else {
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_parses_and_builds() {
        let file = specs();
        assert!(!file.commands.is_empty());
        let mut root = Cmd::new("nocal", "");
        register(&mut root);
        // Every generated command can be found by its words.
        for spec in &file.commands {
            let mut cmd = &root;
            for word in &spec.command {
                cmd = &cmd.commands[cmd.find(word).expect(word)];
            }
            let want = file
                .commands
                .iter()
                .position(|s| s.command == spec.command)
                .unwrap();
            assert!(matches!(cmd.action, Some(Action::Spec(i)) if i == want));
        }
    }

    #[test]
    fn paths() {
        let v = |n: &str, x: &str| vec![(n.to_string(), x.to_string())];
        assert_eq!(
            fill_path("/notes/{id}/", &v("id", "a/b c")).unwrap(),
            "/notes/a%2Fb%20c/"
        );
        assert_eq!(
            fill_path("/notes/{id}/", &v("id", ".."))
                .unwrap_err()
                .message,
            "\"..\" is not a valid id."
        );
        assert_eq!(
            fill_angle("Delete note <id>? <x>", &v("id", "7")),
            "Delete note 7? <x>"
        );
    }

    #[test]
    fn spec_values_are_closed_sets() {
        // A new field or value in the spec must fail here, not be ignored.
        let mut file: Value = serde_json::from_str(SPEC_JSON).unwrap();
        file["commands"][0]["response"]["kind"] = json!("stream");
        assert!(serde_json::from_value::<SpecFile>(file).is_err());
        let mut file: Value = serde_json::from_str(SPEC_JSON).unwrap();
        file["commands"][0]["newThing"] = json!(1);
        assert!(serde_json::from_value::<SpecFile>(file).is_err());
        let mut file: Value = serde_json::from_str(SPEC_JSON).unwrap();
        file["commands"][0]["query"] =
            json!([{"name": "a", "flag": "a", "type": "date", "required": false}]);
        assert!(serde_json::from_value::<SpecFile>(file).is_err());
    }

    #[test]
    fn conversions() {
        assert_eq!(convert("-12", ValueType::Integer, "n").unwrap(), json!(-12));
        assert_eq!(
            convert("1.5", ValueType::Integer, "n").unwrap_err().message,
            "--n must be a whole number."
        );
        assert_eq!(convert("1.5", ValueType::Number, "n").unwrap(), json!(1.5));
        assert_eq!(
            convert(" ", ValueType::Number, "n").unwrap_err().message,
            "--n must be a number."
        );
        assert_eq!(
            convert("Infinity", ValueType::Number, "n")
                .unwrap_err()
                .message,
            "--n must be a number."
        );
        assert_eq!(
            convert("yes", ValueType::Boolean, "n").unwrap(),
            json!(false)
        );
    }

    #[test]
    fn text_output() {
        let list = json!({"items": [{"id": 1, "title": "A\u{1b}"}, {"id": 2}], "next": null});
        assert_eq!(to_text(None, &list), "1  A\n2  -");
        assert_eq!(
            to_text(None, &json!({"items": [], "next": null})),
            "No results."
        );
        assert_eq!(
            to_text(None, &json!({"a": "x\ny", "b": [1]})),
            "a:\n  x\n  y\nb: [1 item]"
        );
        assert_eq!(to_text(None, &json!({})), "Done.");
        assert_eq!(
            to_text(
                None,
                &json!({"items": [{"a": 1, "b": {}, "c": 2, "d": 3, "e": 4}], "next": null})
            ),
            "1  2  3"
        );
    }

    #[test]
    fn stubs() {
        let file = specs();
        if !file.blocked.is_empty() {
            let err = not_available_yet(0);
            assert_eq!(err.code, "not_available_yet");
            assert!(err.message.contains("is not available yet"));
        }
    }

    /// One list from scripts/reserved-flags.mjs: `export const <name> = [...];`.
    fn reserved(name: &str) -> Vec<String> {
        let source = include_str!("../../../scripts/reserved-flags.mjs");
        let start = source
            .find(&format!("export const {name} = ["))
            .unwrap_or_else(|| panic!("{name} not found"));
        let rest = &source[start..];
        let open = rest.find('[').unwrap();
        let close = rest.find(']').unwrap();
        let mut list: Vec<String> = serde_json::from_str(&rest[open..=close]).expect("JSON list");
        list.sort();
        list
    }

    fn long_names(cmd: &Cmd) -> Vec<String> {
        cmd.options
            .iter()
            .filter_map(|o| o.long.as_deref())
            .map(|l| l.trim_start_matches("--").to_string())
            .collect()
    }

    /// The generator refuses a schema field whose flag the CLI already
    /// uses, from the lists in scripts/reserved-flags.mjs. A new global or
    /// runtime flag fails here until the lists have it.
    #[test]
    fn reserved_flags_match_the_program() {
        let mut global = long_names(&crate::program());
        // --help is built in, outside the options.
        global.push("help".into());
        global.sort();
        assert_eq!(global, reserved("GLOBAL_FLAGS"));

        // A spec with every runtime feature: a page, a JSON body, a
        // download and a confirm.
        let all: CommandSpec = serde_json::from_value(json!({
            "operationId": "thing_all", "command": ["things", "all"], "method": "POST",
            "path": "/things/", "summary": "All.", "description": "All.",
            "scopes": ["notes:write"], "pathParams": [], "query": [],
            "body": {"contentType": "json", "required": false, "inputOnly": false, "fields": []},
            "response": {"kind": "page"}, "destructive": true
        }))
        .unwrap();
        let binary: CommandSpec = serde_json::from_value(json!({
            "operationId": "thing_file", "command": ["things", "file"], "method": "GET",
            "path": "/things/file/", "summary": "File.", "scopes": ["notes:read"],
            "pathParams": [], "query": [], "body": null,
            "response": {"kind": "binary"}, "destructive": false
        }))
        .unwrap();
        let mut runtime: Vec<String> = [spec_command(&all, 0), spec_command(&binary, 1)]
            .iter()
            .flat_map(long_names)
            .collect();
        runtime.sort();
        runtime.dedup();
        assert_eq!(runtime, reserved("RUNTIME_FLAGS"));
    }

    fn spec_file(commands: &[&[&str]]) -> SpecFile {
        let commands: Vec<Value> = commands
            .iter()
            .enumerate()
            .map(|(i, words)| {
                json!({
                    "operationId": format!("op_{i}"), "command": words, "method": "GET",
                    "path": format!("/op/{i}/"), "summary": "S.", "scopes": [],
                    "pathParams": [], "query": [], "body": null,
                    "response": {"kind": "json"}, "destructive": false
                })
            })
            .collect();
        serde_json::from_value(json!({
            "$about": "", "schemaVersion": "0", "nouns": {},
            "commands": commands, "blocked": [], "removed": []
        }))
        .unwrap()
    }

    fn register_panics(file: SpecFile, root: Cmd) -> String {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let mut root = root;
            register_from(&mut root, &file);
        }));
        let err = result.expect_err("register did not panic");
        err.downcast_ref::<String>().cloned().unwrap_or_default()
    }

    /// A generated command may not go under a command that runs, nor
    /// replace one: either order of `runs get` and `runs get cancel`
    /// panics, and so does one under a curated command.
    #[test]
    fn generated_commands_never_hang_under_a_leaf() {
        let message = register_panics(
            spec_file(&[&["runs", "get"], &["runs", "get", "cancel"]]),
            Cmd::new("nocal", ""),
        );
        assert!(
            message.contains("goes under the command \"runs get\""),
            "{message}"
        );
        let message = register_panics(
            spec_file(&[&["runs", "get", "cancel"], &["runs", "get"]]),
            Cmd::new("nocal", ""),
        );
        assert!(
            message.contains("clashes with an existing command"),
            "{message}"
        );
        let mut root = Cmd::new("nocal", "");
        root.commands
            .push(Cmd::new("whoami", "").action(Action::Spec(0)));
        let message = register_panics(spec_file(&[&["whoami", "extra"]]), root);
        assert!(
            message.contains("goes under the command \"whoami\""),
            "{message}"
        );
        // Siblings in a group are fine.
        let mut root = Cmd::new("nocal", "");
        register_from(
            &mut root,
            &spec_file(&[&["runs", "get"], &["runs", "list"]]),
        );
        assert_eq!(root.commands[0].commands.len(), 2);
    }
}
