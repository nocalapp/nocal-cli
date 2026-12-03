//! Case files: `cases/*.json`, each `{"cases": [ ... ]}`.

use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// One case file and its cases, kept as JSON so the recorder can write it
/// back with its keys in the same order.
pub struct CaseFile {
    pub path: PathBuf,
    pub doc: Value,
}

impl CaseFile {
    pub fn load(path: &Path) -> CaseFile {
        let text =
            fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let doc: Value =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()));
        assert!(
            doc.get("cases").is_some_and(Value::is_array),
            "{}: needs a \"cases\" array",
            path.display()
        );
        CaseFile {
            path: path.to_path_buf(),
            doc,
        }
    }

    pub fn cases(&self) -> &Vec<Value> {
        self.doc["cases"].as_array().expect("cases")
    }

    pub fn set_expect(&mut self, index: usize, expect: Value) {
        self.doc["cases"][index]["expect"] = expect;
    }

    pub fn save(&self) {
        let mut text = serde_json::to_string_pretty(&self.doc).expect("serialize");
        text.push('\n');
        fs::write(&self.path, text)
            .unwrap_or_else(|e| panic!("write {}: {e}", self.path.display()));
    }

    /// The file name without `.json`, used in case ids.
    pub fn stem(&self) -> String {
        self.path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

/// Every case file in `dir`, sorted by name.
pub fn load_all(dir: &Path) -> Vec<CaseFile> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    paths.iter().map(|p| CaseFile::load(p)).collect()
}

/// Typed read access to one case.
pub struct Case<'a>(pub &'a Value);

impl<'a> Case<'a> {
    pub fn name(&self) -> &'a str {
        self.0["name"].as_str().expect("case needs a name")
    }

    pub fn argv(&self) -> Vec<String> {
        self.0["argv"]
            .as_array()
            .unwrap_or_else(|| panic!("{}: argv must be an array", self.name()))
            .iter()
            .map(|v| {
                v.as_str()
                    .unwrap_or_else(|| panic!("{}: argv items must be strings", self.name()))
                    .to_string()
            })
            .collect()
    }

    /// Env changes: a string sets the variable, `null` removes it.
    pub fn env(&self) -> Vec<(String, Option<String>)> {
        object(&self.0["env"])
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().map(str::to_string)))
            .collect()
    }

    pub fn stdin(&self) -> Option<&'a str> {
        self.0["stdin"].as_str()
    }

    /// Files to write in the config folder: path to text (a string) or JSON (anything else).
    pub fn config_files(&self) -> Vec<(String, String)> {
        files(&self.0["config"])
    }

    /// Files to write in the case's work folder, the binary's working directory.
    pub fn work_files(&self) -> Vec<(String, String)> {
        files(&self.0["files"])
    }

    pub fn routes(&self) -> Vec<Value> {
        self.0["routes"].as_array().cloned().unwrap_or_default()
    }

    pub fn expect(&self) -> Option<&'a Value> {
        self.0.get("expect")
    }
}

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn files(value: &Value) -> Vec<(String, String)> {
    object(value)
        .into_iter()
        .map(|(path, content)| {
            let text = match content {
                Value::String(s) => s,
                other => serde_json::to_string(&other).expect("json"),
            };
            (path, text)
        })
        .collect()
}
