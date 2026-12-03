//! `credentials.json` (port of `src/auth/store.ts`): saved logins, one per
//! API base URL within a profile. Unknown top-level keys and entry fields
//! survive a write. Writes take `credentials.json.lock`.

use crate::config_file::DEFAULT_PROFILE;
use crate::errors::{Result, plain_error};
use crate::private_file::{with_file_lock, write_private_json};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

pub const CREDENTIALS_FILE_VERSION: i64 = 1;

/// One saved login, as JSON, so unknown fields are kept.
pub type StoredTokens = Map<String, Value>;

/// A change to a saved entry: `Some` sets a field, `None` removes it.
pub type TokenUpdate = Vec<(String, Option<Value>)>;

pub fn credentials_path(dir: &Path) -> PathBuf {
    dir.join("credentials.json")
}

/// Merge a change into a saved entry. The change wins; `None` removes.
pub fn merge_entry(saved: Option<&StoredTokens>, next: &TokenUpdate) -> StoredTokens {
    let mut merged = saved.cloned().unwrap_or_default();
    for (key, value) in next {
        match value {
            Some(v) => {
                merged.insert(key.clone(), v.clone());
            }
            None => {
                merged.shift_remove(key);
            }
        }
    }
    merged
}

pub struct FileTokenStore {
    pub path: PathBuf,
    profile: String,
}

impl FileTokenStore {
    pub fn new(path: PathBuf, profile: &str) -> Self {
        FileTokenStore {
            path,
            profile: profile.to_string(),
        }
    }

    /// Fail if a newer CLI saved the file. Call before a refresh, which
    /// rotates the server's refresh token.
    pub fn assert_writable(&self) -> Result<()> {
        self.assert_version(&self.read()?)
    }

    pub fn get(&self, api_url: &str) -> Result<Option<StoredTokens>> {
        let data = self.read()?;
        Ok(self
            .hosts(&data)
            .and_then(|h| h.get(api_url))
            .and_then(Value::as_object)
            .cloned())
    }

    /// Merge `tokens` into the saved entry, under the lock.
    pub fn set(&self, api_url: &str, tokens: &TokenUpdate) -> Result<()> {
        with_file_lock(&self.path, || {
            let mut data = self.read()?;
            self.assert_version(&data)?;
            let hosts = self.hosts_mut(&mut data);
            let merged = merge_entry(hosts.get(api_url).and_then(Value::as_object), tokens);
            hosts.insert(api_url.to_string(), Value::Object(merged));
            write_private_json(&self.path, &Value::Object(data))
        })
    }

    /// Returns true if there was an entry to delete.
    pub fn delete(&self, api_url: &str) -> Result<bool> {
        with_file_lock(&self.path, || {
            let mut data = self.read()?;
            if !self.hosts(&data).is_some_and(|h| h.contains_key(api_url)) {
                return Ok(false);
            }
            self.assert_version(&data)?;
            self.hosts_mut(&mut data).shift_remove(api_url);
            if self.profile != DEFAULT_PROFILE {
                let profiles = data["profiles"].as_object_mut().expect("profiles");
                let entry = profiles[&self.profile].as_object().expect("profile");
                let hosts_empty = entry
                    .get("hosts")
                    .and_then(Value::as_object)
                    .is_some_and(Map::is_empty);
                if hosts_empty && entry.keys().all(|k| k == "hosts") {
                    profiles.shift_remove(&self.profile);
                }
                if profiles.is_empty() {
                    data.shift_remove("profiles");
                }
            }
            let hosts_empty = data["hosts"].as_object().is_some_and(Map::is_empty);
            if hosts_empty && data.keys().all(|k| k == "version" || k == "hosts") {
                match std::fs::remove_file(&self.path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(plain_error(e.to_string())),
                }
            } else {
                write_private_json(&self.path, &Value::Object(data))?;
            }
            Ok(true)
        })
    }

    fn hosts<'a>(&self, data: &'a Map<String, Value>) -> Option<&'a Map<String, Value>> {
        if self.profile == DEFAULT_PROFILE {
            return data.get("hosts")?.as_object();
        }
        data.get("profiles")?
            .get(&self.profile)?
            .get("hosts")?
            .as_object()
    }

    fn hosts_mut<'a>(&self, data: &'a mut Map<String, Value>) -> &'a mut Map<String, Value> {
        if self.profile == DEFAULT_PROFILE {
            return data
                .get_mut("hosts")
                .and_then(Value::as_object_mut)
                .expect("hosts");
        }
        if !data.get("profiles").is_some_and(Value::is_object) {
            data.insert("profiles".into(), Value::Object(Map::new()));
        }
        let profiles = data["profiles"].as_object_mut().expect("profiles");
        if !profiles.get(&self.profile).is_some_and(Value::is_object) {
            profiles.insert(self.profile.clone(), Value::Object(Map::new()));
        }
        let entry = profiles[&self.profile].as_object_mut().expect("profile");
        if !entry.get("hosts").is_some_and(Value::is_object) {
            entry.insert("hosts".into(), Value::Object(Map::new()));
        }
        entry["hosts"].as_object_mut().expect("hosts")
    }

    fn read(&self) -> Result<Map<String, Value>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut data = Map::new();
                data.insert("version".into(), Value::from(CREDENTIALS_FILE_VERSION));
                data.insert("hosts".into(), Value::Object(Map::new()));
                return Ok(data);
            }
            Err(e) => return Err(plain_error(e.to_string())),
        };
        let parsed: Value =
            serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| {
                plain_error(format!(
                    "The credentials file is not valid JSON: {}. Delete it and run `nocal login`.",
                    self.path.display()
                ))
            })?;
        let Value::Object(mut data) = parsed else {
            return Err(plain_error(format!(
                "The credentials file is not a JSON object: {}. Delete it and run `nocal login`.",
                self.path.display()
            )));
        };
        if !data.get("version").is_some_and(Value::is_number) {
            data.insert("version".into(), Value::from(CREDENTIALS_FILE_VERSION));
        }
        // TS keeps any object (arrays too) here; an array has no hosts to find.
        if !data
            .get("hosts")
            .is_some_and(|h| h.is_object() || h.is_array())
        {
            data.insert("hosts".into(), Value::Object(Map::new()));
        }
        if data["hosts"].is_array() {
            data.insert("hosts".into(), Value::Object(Map::new()));
        }
        Ok(data)
    }

    fn assert_version(&self, data: &Map<String, Value>) -> Result<()> {
        let version = data.get("version").and_then(Value::as_f64).unwrap_or(1.0);
        if version > CREDENTIALS_FILE_VERSION as f64 {
            return Err(plain_error(format!(
                "The credentials file {} was saved by a newer nocal CLI (format {}). Upgrade nocal to change your login.",
                self.path.display(),
                crate::js::to_js_string(&data["version"])
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nocal-store-{}",
            crate::private_file::random_hex(6)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        credentials_path(&dir)
    }

    fn update(pairs: &[(&str, Option<Value>)]) -> TokenUpdate {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn default_profile_uses_top_level_hosts_and_keeps_unknown_fields() {
        let path = temp();
        std::fs::write(
            &path,
            r#"{"version":1,"hosts":{"https://a":{"access_token":"t","x":1}},"other":true}"#,
        )
        .unwrap();
        let store = FileTokenStore::new(path.clone(), "default");
        assert_eq!(store.get("https://a").unwrap().unwrap()["x"], json!(1));
        store
            .set(
                "https://a",
                &update(&[
                    ("access_token", Some(json!("t2"))),
                    ("x", None),
                    ("y", Some(json!(2))),
                ]),
            )
            .unwrap();
        let data: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            data,
            json!({"version": 1, "hosts": {"https://a": {"access_token": "t2", "y": 2}}, "other": true})
        );
        assert!(store.delete("https://a").unwrap());
        assert!(path.exists(), "other keys keep the file");
        assert!(!store.delete("https://a").unwrap());
    }

    #[test]
    fn named_profile_and_cleanup() {
        let path = temp();
        let store = FileTokenStore::new(path.clone(), "work");
        assert!(store.get("https://a").unwrap().is_none());
        store
            .set("https://a", &update(&[("access_token", Some(json!("t")))]))
            .unwrap();
        let data: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            data,
            json!({"version": 1, "hosts": {}, "profiles": {"work": {"hosts": {"https://a": {"access_token": "t"}}}}})
        );
        assert!(
            FileTokenStore::new(path.clone(), "default")
                .get("https://a")
                .unwrap()
                .is_none()
        );
        assert!(store.delete("https://a").unwrap());
        assert!(!path.exists());
    }

    #[test]
    fn newer_version_refuses_writes() {
        let path = temp();
        std::fs::write(&path, r#"{"version":2,"hosts":{}}"#).unwrap();
        let store = FileTokenStore::new(path, "default");
        assert!(
            store
                .assert_writable()
                .unwrap_err()
                .message
                .contains("newer nocal CLI (format 2)")
        );
        assert!(
            store
                .set("https://a", &update(&[("access_token", Some(json!("t")))]))
                .is_err()
        );
    }
}
