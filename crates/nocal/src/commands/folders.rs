//! `nocal folders tree`, and the tree reader `notes pin` uses (port of
//! `src/commands/folders.ts`). The other folder commands are generated.

use crate::args::{Action, Cmd, Opt, OptMap, OptMapExt};
use crate::commands::notes::to_note_summary;
use crate::context::Ctx;
use crate::errors::{Result, api_error, strip_control};
use crate::request::request;
use serde_json::{Map, Value, json};

/// The whole folder tree, as the API sends it.
pub struct ApiTree {
    pub roots: Vec<Value>,
    /// Only with `include_notes`.
    pub unfiled: Option<Vec<Value>>,
}

/// Read the nested folder tree. With `include_notes`, each folder has its
/// notes and the result has the unfiled notes, all in one request.
///
/// Without `flat=true` the API sends the tree: a bare array of root
/// folders, or with `include_notes=true` an object with `tree` and
/// `unfiled_notes`.
pub fn read_folder_tree(ctx: &Ctx, include_notes: bool) -> Result<ApiTree> {
    let query = if include_notes {
        vec![("include_notes".to_string(), "true".to_string())]
    } else {
        Vec::new()
    };
    let body = request(&ctx.api()?, "GET", "/folders/", &[], query, None)?;
    if let Value::Array(roots) = body {
        return Ok(ApiTree {
            roots,
            unfiled: None,
        });
    }
    if let Some(Value::Array(tree)) = body.get("tree") {
        return Ok(ApiTree {
            roots: tree.clone(),
            unfiled: body.get("unfiled_notes").and_then(Value::as_array).cloned(),
        });
    }
    Err(api_error(
        "The API sent a folder list the CLI cannot read as a tree. It may be older or newer than this CLI.",
        None,
    ))
}

fn list<'a>(node: &'a Value, key: &str) -> &'a [Value] {
    node.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// Every note in the tree: unfiled notes, each folder's notes and each
/// space's own note.
pub fn notes_in_tree(tree: &ApiTree) -> Vec<Value> {
    fn walk(nodes: &[Value], out: &mut Vec<Value>) {
        for node in nodes {
            if let Some(space) = node.get("space_note")
                && crate::js::truthy(Some(space))
            {
                out.push(space.clone());
            }
            out.extend(list(node, "notes").iter().cloned());
            walk(list(node, "children"), out);
        }
    }
    let mut out: Vec<Value> = tree.unfiled.clone().unwrap_or_default();
    walk(&tree.roots, &mut out);
    out
}

/// `value ?? fallback`, as JSON (a missing key or null gives the fallback).
fn or(node: &Value, key: &str, fallback: Value) -> Value {
    match node.get(key) {
        None | Some(Value::Null) => fallback,
        Some(v) => v.clone(),
    }
}

/// One folder in `nocal folders tree --json`. Public contract: add fields only.
fn to_folder_node(node: &Value, with_notes: bool) -> Value {
    let mut out = Map::new();
    // A missing id or name is left out, as JSON.stringify drops undefined.
    for key in ["id", "name"] {
        if let Some(v) = node.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    out.insert("parent_id".into(), or(node, "parent_id", Value::Null));
    out.insert("is_space".into(), or(node, "is_space", Value::Bool(false)));
    out.insert("icon".into(), or(node, "icon", Value::Null));
    out.insert("color".into(), or(node, "color", Value::Null));
    out.insert(
        "children".into(),
        Value::Array(
            list(node, "children")
                .iter()
                .map(|c| to_folder_node(c, with_notes))
                .collect(),
        ),
    );
    out.insert(
        "notes".into(),
        if with_notes {
            Value::Array(list(node, "notes").iter().map(to_note_summary).collect())
        } else {
            Value::Null
        },
    );
    Value::Object(out)
}

fn text(value: Option<&Value>) -> String {
    match value {
        Some(v) => strip_control(&crate::js::to_js_string(v)),
        None => String::new(),
    }
}

fn tree_text(tree: &Value) -> String {
    let mut lines: Vec<String> = Vec::new();
    fn note_line(lines: &mut Vec<String>, note: &Value, depth: usize) {
        let title = text(note.get("title"));
        let title = if title.is_empty() {
            "(untitled)".to_string()
        } else {
            title
        };
        lines.push(format!(
            "{}{title}  {}",
            "  ".repeat(depth),
            strip_control(&crate::js::template(note.get("id")))
        ));
    }
    fn walk(lines: &mut Vec<String>, nodes: &[Value], depth: usize) {
        for node in nodes {
            let kind = if crate::js::truthy(node.get("is_space")) {
                " (space)"
            } else {
                ""
            };
            let name = text(node.get("name"));
            let name = if name.is_empty() {
                "(unnamed)".to_string()
            } else {
                name
            };
            lines.push(format!(
                "{}{name}/{kind}  {}",
                "  ".repeat(depth),
                strip_control(&crate::js::template(node.get("id")))
            ));
            walk(lines, list(node, "children"), depth + 1);
            for note in list(node, "notes") {
                note_line(lines, note, depth + 1);
            }
        }
    }
    walk(&mut lines, list(tree, "items"), 0);
    let unfiled = list(tree, "unfiled_notes");
    if !unfiled.is_empty() {
        lines.push("(no folder)/".into());
        for note in unfiled {
            note_line(&mut lines, note, 1);
        }
    }
    if lines.is_empty() {
        "No folders.".into()
    } else {
        lines.join("\n")
    }
}

const TREE_HELP: &str = "
On a terminal this prints one folder per line, indented under its parent,
with its id. A space is marked \"(space)\". With --notes, each folder's notes
follow its subfolders, and notes in no folder come last under \"(no folder)/\".

Output: {\"items\":[folder],\"next\":null,\"unfiled_notes\":[note] or null}. Each
folder has \"children\" (folders) and \"notes\" (null without --notes).

API: GET /folders/ (folders_list)
Needs scope: folders:read";

/// `nocal folders`: the curated `tree`. The generated folder commands join it.
pub fn command() -> Cmd {
    let mut folders = Cmd::new("folders", "Folders and the note tree");
    folders.commands.push(
        Cmd::new("tree", "Show your folders as an indented tree")
            .option(Opt::new(
                "--notes",
                "Also show the notes in each folder, and the notes in no folder",
            ))
            .after(TREE_HELP)
            .action(Action::Run(tree)),
    );
    folders
}

fn tree(ctx: &Ctx, _: &[Vec<String>], opts: &OptMap) -> Result<()> {
    let with_notes = opts.flag("notes");
    let tree = read_folder_tree(ctx, with_notes)?;
    let unfiled = if with_notes {
        Value::Array(
            tree.unfiled
                .unwrap_or_default()
                .iter()
                .map(to_note_summary)
                .collect(),
        )
    } else {
        Value::Null
    };
    let result = json!({
        "items": tree.roots.iter().map(|n| to_folder_node(n, with_notes)).collect::<Vec<_>>(),
        "next": null,
        "unfiled_notes": unfiled,
    });
    ctx.output().result(&result, tree_text);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_walk_order() {
        let tree = ApiTree {
            roots: vec![json!({
                "id": "f1", "name": "A", "space_note": {"id": "s"},
                "notes": [{"id": "n1"}],
                "children": [{"id": "f2", "name": "B", "notes": [{"id": "n2"}]}]
            })],
            unfiled: Some(vec![json!({"id": "u"})]),
        };
        let ids: Vec<String> = notes_in_tree(&tree)
            .iter()
            .map(|n| n["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(ids, ["u", "s", "n1", "n2"]);
    }

    #[test]
    fn text_tree() {
        let out = json!({
            "items": [{"id": "f1", "name": "Work\u{1b}", "is_space": true, "children": [
                {"id": "f2", "name": "", "is_space": false, "children": [], "notes": null}
            ], "notes": [{"id": "n1", "title": ""}]}],
            "next": null,
            "unfiled_notes": [{"id": "n2", "title": "Loose"}]
        });
        assert_eq!(
            tree_text(&out),
            "Work/ (space)  f1\n  (unnamed)/  f2\n  (untitled)  n1\n(no folder)/\n  Loose  n2"
        );
        assert_eq!(
            tree_text(&json!({"items": [], "unfiled_notes": null})),
            "No folders."
        );
    }
}
