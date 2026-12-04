//! `nocal api` (port of `src/commands/api.ts`): a raw request to the REST
//! API, with the response body on stdout.

use crate::args::{Action, Arg, Cmd, Opt, OptMap, OptMapExt};
use crate::body::{build_body, parse_field};
use crate::context::Ctx;
use crate::errors::{CliError, Result, api_error, strip_control, usage_error};
use crate::guard::assert_not_approve_route;
use crate::http::{ApiRequest, ApiResponse, HTTP_METHODS, RequestBody, resolve_api_url};
use crate::output::{Output, write_stderr};
use serde_json::Value;
use std::collections::HashSet;
use url::Url;

pub const DESCRIPTION: &str =
    "Send a raw request to the nocal REST API and print the response body";

pub const AFTER_HELP: &str = r##"
Fields go to the query string for GET, and to a JSON body otherwise.
With --input, the file is the body and fields go to the query string.
The response body goes to stdout. A non-2xx status exits with code 3 (401) or 4.
The CLI never approves agent proposals: approve routes and /mcp exit 2.

--paginate follows the "next" URL in each page body (DRF pages) and prints
each body on its own line (NDJSON), like gh api --paginate.
--output writes a successful body to the file and prints {"path","bytes"}.
An error body still goes to stdout.

Examples:
  nocal api GET /me/
  nocal api GET /notes/search/ -F q=standup -F per_page=5
  nocal api POST /notes/ -f title="Plan" -f content="# Plan"
  echo '{"title":"Plan"}' | nocal api POST /notes/ --input -
  nocal api GET /notes/ --paginate -F per_page=100
  nocal api GET /notes/export/ --output notes.zip
  nocal api GET /me/ -i -H "Accept-Language: de""##;

/// Parse `-H "Name: value"` values. Refuses Authorization and Host.
pub fn parse_headers(raw: &[String]) -> Result<Vec<(String, String)>> {
    raw.iter()
        .map(|item| {
            let colon = item.find(':');
            let name = match colon {
                Some(c) if c > 0 => crate::js::trim(&item[..c]),
                _ => "",
            };
            let valid = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+.^_`|~-".contains(&b));
            if !valid {
                return Err(usage_error(format!(
                    "Header \"{item}\" must look like Name:value."
                )));
            }
            if matches!(name.to_ascii_lowercase().as_str(), "authorization" | "host") {
                return Err(usage_error(format!(
                    "-H cannot set {name}. The CLI sets it from your login and API URL."
                )));
            }
            let value = crate::js::trim(&item[colon.unwrap_or(0) + 1..]);
            if value.contains(['\r', '\n', '\0']) {
                return Err(usage_error(format!(
                    "Header \"{name}\" has a line break in its value."
                )));
            }
            Ok((name.to_string(), value.to_string()))
        })
        .collect()
}

/// A request from `nocal api` arguments, and the `--input` source.
#[derive(Debug)]
pub struct Parsed {
    pub request: ApiRequest,
    pub input: Option<String>,
}

/// Turn `nocal api` arguments into a request. Fields go to the query for
/// GET or with `--input`, else to a JSON body.
pub fn parse_api_args(method_arg: &str, path: &str, opts: &OptMap) -> Result<Parsed> {
    // JS toUpperCase, close enough for ASCII method names.
    let method = method_arg.to_uppercase();
    if !HTTP_METHODS.contains(&method.as_str()) {
        return Err(usage_error(format!(
            "Unknown HTTP method \"{method_arg}\". Use one of: {}.",
            HTTP_METHODS.join(", ")
        )));
    }
    if path.is_empty() {
        return Err(usage_error(
            "Pass an API path, for example: nocal api GET /me/",
        ));
    }
    let mut fields = Vec::new();
    for f in opts.list("field") {
        fields.push(parse_field(&f, true)?);
    }
    for f in opts.list("rawField") {
        fields.push(parse_field(&f, false)?);
    }
    let input = opts.str("input").map(str::to_string);
    let fields_to_query = method == "GET" || input.is_some();
    if input.is_some() && method == "GET" {
        return Err(usage_error(
            "--input sends a request body, which GET does not take.",
        ));
    }
    let mut request = ApiRequest::new(&method, path);
    if !fields.is_empty() {
        if fields_to_query {
            request.query = fields
                .iter()
                .map(|(k, v)| {
                    let key = k.strip_suffix("[]").unwrap_or(k).to_string();
                    let value = if v.is_null() {
                        String::new()
                    } else {
                        crate::js::to_js_string(v)
                    };
                    (key, value)
                })
                .collect();
        } else {
            request.body = RequestBody::Json(Value::Object(build_body(&fields)?));
        }
    }
    Ok(Parsed { request, input })
}

/// The `next` URL of a page body, when it is an http(s) URL.
fn next_page_url(data: Option<&Value>) -> Option<Url> {
    let next = data?.get("next")?.as_str().filter(|s| !s.is_empty())?;
    let url = Url::parse(next).ok()?;
    matches!(url.scheme(), "https" | "http").then_some(url)
}

/// `nocal api <method> <path>` and its flags.
pub fn command() -> Cmd {
    let methods = HTTP_METHODS.join(", ");
    Cmd::new("api", DESCRIPTION)
        .arg(Arg::new("<method>", &format!("HTTP method: {methods}")))
        .arg(Arg::new(
            "<path>",
            "API path, for example /me/ or /notes/search/",
        ))
        .option(
            Opt::new(
                "-F, --field <key=value>",
                "Add a typed field (true, false, null and integers become JSON)",
            )
            .collect(),
        )
        .option(Opt::new("-f, --raw-field <key=value>", "Add a string field").collect())
        .option(Opt::new(
            "--input <file>",
            "Read the request body from a file, or \"-\" for stdin",
        ))
        .option(
            Opt::new(
                "-H, --header <name:value>",
                "Add a request header. Repeat for more. Not Authorization or Host",
            )
            .collect(),
        )
        .option(Opt::new(
            "--paginate",
            "GET only: follow each page's next link and print every page body, one JSON line each",
        ))
        .option(Opt::new(
            "-i, --include",
            "Print the HTTP status and response headers to stderr",
        ))
        .option(Opt::new(
            "--output <file>",
            "Write the response body to a file (for a zip or other file), or \"-\" for stdout",
        ))
        .after(AFTER_HELP)
        .action(Action::Run(run_command))
}

fn run_command(ctx: &Ctx, args: &[Vec<String>], opts: &OptMap) -> Result<()> {
    run(
        ctx,
        crate::args::arg(args, 0),
        crate::args::arg(args, 1),
        opts,
    )
}

pub fn run(ctx: &Ctx, method: &str, path: &str, opts: &OptMap) -> Result<()> {
    let Parsed { mut request, input } = parse_api_args(method, path, opts)?;
    let headers = parse_headers(&opts.list("header"))?;
    let paginate = opts.flag("paginate");
    let output = opts.str("output");
    if paginate && request.method != "GET" {
        return Err(usage_error("--paginate works only with GET."));
    }
    if paginate && output.is_some() {
        return Err(usage_error(
            "--paginate and --output cannot be used together.",
        ));
    }
    // The API client checks this too. Check now so a refused request does
    // not wait on stdin first.
    let first_url = resolve_api_url(&ctx.endpoints()?.api_url, &request.path, &request.query)?;
    assert_not_approve_route(&first_url)?;
    if let Some(source) = &input {
        request.body = RequestBody::Raw(crate::input::read_text_input(source, "--input")?);
    }
    request.headers = headers.clone();
    if output.is_some() {
        request.binary = true;
        request.stream = true;
        request.long = true;
    }

    let api = ctx.api()?;
    let out = ctx.output();
    let mut seen = HashSet::new();
    let mut next = Some(request);
    while let Some(req) = next.take() {
        let response = api.request(&req)?;
        if opts.flag("include") {
            print_head(&response);
        }
        if !response.ok {
            print_body(&out, &response, paginate);
            let err = api.error_for(&response);
            out.error(&err);
            // The body is already on stdout; exit with the error's code.
            return Err(CliError::silent_exit(err.exit_code));
        }
        if let Some(path) = output {
            return crate::download::write_download(&out, path, response);
        }
        print_body(&out, &response, paginate);
        if paginate {
            next = next_page_request(&response, &first_url, &headers, &mut seen)?;
        }
    }
    Ok(())
}

/// Pretty JSON on a terminal, one line per page with --paginate, else the raw text.
fn print_body(out: &Output, response: &ApiResponse, paginate: bool) {
    if let Some(data) = &response.data {
        if paginate {
            out.raw(&crate::js::stringify(data));
        } else {
            out.json(data);
        }
    } else if !response.text.is_empty() {
        out.raw(&response.text);
    }
}

/// `-i`: "HTTP 200 OK", then one "name: value" line per header, then a blank line.
fn print_head(response: &ApiResponse) {
    let mut lines = vec![strip_control(
        format!("HTTP {} {}", response.status, response.status_text).trim(),
    )];
    for (name, value) in &response.headers {
        lines.push(strip_control(&format!("{name}: {value}")));
    }
    write_stderr(&format!("{}\n\n", lines.join("\n")));
}

/// The next page: the first URL with the query of the body's `next` link,
/// so the token never goes to a host or path the API names in a body.
fn next_page_request(
    response: &ApiResponse,
    first_url: &Url,
    headers: &[(String, String)],
    seen: &mut HashSet<String>,
) -> Result<Option<ApiRequest>> {
    let Some(next) = next_page_url(response.data.as_ref()) else {
        return Ok(None);
    };
    let query: Vec<(String, String)> = next
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let key = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(query.iter())
        .finish();
    if !seen.insert(key) {
        return Err(api_error(
            format!(
                "The API sent the same next page twice ({}). Stopped.",
                strip_control(next.as_str())
            ),
            None,
        ));
    }
    let mut request = ApiRequest::new(
        "GET",
        format!("{}{}", crate::http::origin_of(first_url), first_url.path()),
    );
    request.query = query;
    request.headers = headers.to_vec();
    Ok(Some(request))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::OptValue;

    #[test]
    fn headers() {
        let ok = parse_headers(&["X-A: b ".into(), "Accept-Language:de".into()]).unwrap();
        assert_eq!(
            ok,
            vec![
                ("X-A".into(), "b".into()),
                ("Accept-Language".into(), "de".into())
            ]
        );
        assert_eq!(
            parse_headers(&["nope".into()]).unwrap_err().message,
            "Header \"nope\" must look like Name:value."
        );
        assert_eq!(
            parse_headers(&[":x".into()]).unwrap_err().message,
            "Header \":x\" must look like Name:value."
        );
        assert_eq!(
            parse_headers(&["authorization: x".into()])
                .unwrap_err()
                .message,
            "-H cannot set authorization. The CLI sets it from your login and API URL."
        );
        assert_eq!(
            parse_headers(&["X: a\0b".into()]).unwrap_err().message,
            "Header \"X\" has a line break in its value."
        );
    }

    #[test]
    fn args() {
        let mut opts = OptMap::new();
        opts.insert(
            "field".into(),
            OptValue::List(vec!["n=1".into(), "ids[]=2".into(), "z=null".into()]),
        );
        let p = parse_api_args("get", "/x/", &opts).unwrap();
        assert_eq!(p.request.method, "GET");
        assert_eq!(
            p.request.query,
            vec![
                ("n".into(), "1".into()),
                ("ids".into(), "2".into()),
                ("z".into(), String::new())
            ]
        );
        let p = parse_api_args("post", "/x/", &opts).unwrap();
        assert!(
            matches!(p.request.body, RequestBody::Json(ref v) if v["ids"] == serde_json::json!([2]))
        );
        assert_eq!(
            parse_api_args("FETCH", "/x/", &opts).unwrap_err().message,
            "Unknown HTTP method \"FETCH\". Use one of: GET, POST, PUT, PATCH, DELETE."
        );
        assert!(parse_api_args("GET", "", &opts).is_err());
        opts.insert("input".into(), OptValue::Str("-".into()));
        assert_eq!(
            parse_api_args("GET", "/x/", &opts).unwrap_err().message,
            "--input sends a request body, which GET does not take."
        );
    }
}
