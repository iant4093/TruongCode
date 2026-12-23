//! One static opt-in directory per local child. Never infer a root from the
//! caller, the process default directory or a possibly unrelated workspace.
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use reqwest::Url;
use serde_json::{json, Value};

use crate::config::DirectoryPin;

use super::limits::MAX_RESOURCE_URI_CHARS;
use super::McpError;

pub(super) struct Root {
    directory: PathBuf,
    pin: DirectoryPin,
    uri: String,
    legacy: AtomicBool,
}

impl Root {
    pub(super) fn open(directory: &Path) -> Option<Self> {
        let text = directory.to_str()?;
        if !directory.is_absolute()
            || text.len() > MAX_RESOURCE_URI_CHARS
            || text.trim() != text
            || text.chars().any(char::is_control)
            || directory.file_name().is_none()
            || directory
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return None;
        }
        #[cfg(windows)]
        {
            use std::path::Prefix;
            if !matches!(directory.components().next(),Some(Component::Prefix(prefix)) if matches!(prefix.kind(),Prefix::Disk(_)))
                || directory.components().any(|c| matches!(c,Component::Normal(name) if name.to_str().is_none_or(|v| v.contains(':') || v.ends_with(['.', ' ']))))
            {
                return None;
            }
        }
        let uri = Url::from_file_path(directory).ok()?;
        if uri.host().is_some()
            || uri.as_str().len() > MAX_RESOURCE_URI_CHARS
            || uri.to_file_path().ok()? != directory
        {
            return None;
        }
        let pin = DirectoryPin::open(directory).ok()?;
        Some(Self {
            directory: directory.to_owned(),
            pin,
            uri: uri.to_string(),
            legacy: AtomicBool::new(false),
        })
    }

    pub(super) fn initialized(&self) {
        self.legacy.store(true, Ordering::Release);
    }

    fn list(&self) -> Option<Value> {
        self.pin
            .matches(&self.directory)
            .then(|| json!({"roots":[{"uri":self.uri}]}))
    }

    pub(super) fn reply(&self, message: &Value) -> Option<Value> {
        if !self.legacy.load(Ordering::Acquire)
            || message["jsonrpc"] != "2.0"
            || message["method"] != "roots/list"
            || message.get("result").is_some()
            || message.get("error").is_some()
        {
            return None;
        }
        let id = message.get("id")?;
        if !(id.is_i64()
            || id.is_u64()
            || id
                .as_str()
                .is_some_and(|s| s.len() <= 128 && !s.chars().any(char::is_control)))
        {
            return None;
        }
        if !valid_params(message) {
            return Some(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"Invalid parameters"}}),
            );
        }
        Some(match self.list() {
            Some(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            None => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"Root unavailable"}})
            }
        })
    }

    /// Only a single, unambiguous roots-only result qualifies. In particular,
    /// never replay one-time form answers from a previous response.
    pub(super) fn resume(&self, params: &mut Value, result: &Value) -> Result<bool, McpError> {
        if result["resultType"] != "input_required" {
            return Ok(false);
        }
        let Some(requests) = result["inputRequests"].as_object() else {
            return Ok(false);
        };
        let Some((key, request)) = requests.iter().next() else {
            return Ok(false);
        };
        if requests.len() != 1 || request["method"] != "roots/list" {
            return Ok(false);
        }
        let invalid = || McpError::Protocol("Invalid MCP root request".into());
        if !result.as_object().is_some_and(|m| {
            m.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "resultType" | "inputRequests" | "requestState" | "_meta"
                )
            })
        }) || key.is_empty()
            || key.len() > 128
            || key.chars().any(char::is_control)
            || !request
                .as_object()
                .is_some_and(|m| m.keys().all(|k| matches!(k.as_str(), "method" | "params")))
            || !valid_params(request)
            || result
                .get("requestState")
                .is_some_and(|v| v.as_str().is_none_or(|text| text.len() > 16 * 1024))
        {
            return Err(invalid());
        }
        let list = self
            .list()
            .ok_or_else(|| McpError::Protocol("MCP root unavailable".into()))?;
        let body = params.as_object_mut().ok_or_else(invalid)?;
        body.insert("inputResponses".to_owned(), json!({(key):list}));
        body.remove("requestState");
        if let Some(state) = result.get("requestState") {
            body.insert("requestState".into(), state.clone());
        }
        Ok(true)
    }
}

fn valid_params(request: &Value) -> bool {
    request.get("params").is_none_or(|p| {
        p.as_object()
            .is_some_and(|m| m.iter().all(|(k, v)| k == "_meta" && v.is_object()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root_path(dir: &Path) -> PathBuf {
        let canonical = dir.canonicalize().unwrap();
        #[cfg(windows)]
        let canonical = PathBuf::from(canonical.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
        canonical
    }

    #[test]
    fn reject_redirects_inaccessible_folders_and_ambiguous_sharing() {
        let temp = tempfile::tempdir().unwrap();
        let parent = root_path(temp.path());
        let missing = parent.join("missing");
        let named_file = parent.join("not-a-directory");
        std::fs::write(&named_file, "text").unwrap();
        for invalid in [
            &missing,
            &named_file,
            Path::new("/"),
            Path::new(""),
            Path::new("relative"),
        ] {
            assert!(Root::open(invalid).is_none());
        }
        #[cfg(unix)]
        {
            let link = parent.join("indirect");
            let child = parent.join("dir");
            std::fs::create_dir(&child).unwrap();
            std::os::unix::fs::symlink(&parent, &link).unwrap();
            assert!(Root::open(&link).is_none());
            assert!(Root::open(&link.join("dir")).is_none());
            assert!(Root::open(&child.join("..")).is_none());
        }
        #[cfg(windows)]
        for path in [
            r"C:\",
            r"\\example.invalid\share\path",
            r"\\?\GLOBALROOT\Device",
            r"\\.\UNC\untrusted\dir",
            r"C:\dir:data",
        ] {
            assert!(Root::open(Path::new(path)).is_none());
        }
    }

    #[test]
    fn no_roots_before_legacy_handshake_or_on_ambiguous_requests() {
        let temp = tempfile::tempdir().unwrap();
        let root = Root::open(&root_path(temp.path())).unwrap();
        let mut request = json!({"jsonrpc":"2.0","id":"one","method":"roots/list"});
        assert!(root.reply(&request).is_none());
        root.initialized();
        let reply = root.reply(&request).unwrap();
        assert_eq!(reply["id"], "one");
        assert_eq!(reply["result"]["roots"].as_array().unwrap().len(), 1);
        request["params"] = json!({"path":"other"});
        assert_eq!(root.reply(&request).unwrap()["error"]["code"], -32602);
        request["id"] = json!({"id":12});
        assert!(root.reply(&request).is_none());
    }

    #[test]
    fn stateless_roots_replace_answers_and_never_supply_a_legacy_handler() {
        let temp = tempfile::tempdir().unwrap();
        let root = Root::open(&root_path(temp.path())).unwrap();
        let valid = json!({"resultType":"input_required","inputRequests":{"query":{"method":"roots/list"}}});
        let original = json!({"name":"tool","arguments":{"count":5},"requestState":"tc-private-once-812","inputResponses":{"answer":"tc-private-once-812"}});
        for (field, value) in [
            ("requestState", json!({})),
            ("requestState", json!("x".repeat(16385))),
            ("extra", json!(true)),
            (
                "inputRequests",
                json!({"query":{"method":"roots/list","params":{"directory":"other"}}}),
            ),
            (
                "inputRequests",
                json!({"query":{"method":"roots/list","from":"other"}}),
            ),
            ("inputRequests", json!({"":{"method":"roots/list"}})),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = value;
            let mut payload = original.clone();
            assert!(root.resume(&mut payload, &invalid).is_err());
            assert_eq!(payload, original);
        }
        let mut params = original.clone();
        assert!(root.resume(&mut params, &valid).unwrap());
        assert_eq!(params["arguments"], original["arguments"]);
        assert_eq!(
            params,
            json!({"name":"tool","arguments":{"count":5},"inputResponses":{"query":root.list().unwrap()}})
        );
        assert_eq!(params["inputResponses"].as_object().unwrap().len(), 1);
        assert!(params["inputResponses"]["query"]["roots"].is_array());
        assert!(!params.to_string().contains("tc-private-once-812"));
        assert!(root
            .reply(&json!({"jsonrpc":"2.0","id":2,"method":"roots/list"}))
            .is_none());
    }

    #[cfg(unix)]
    #[test]
    fn directory_replacement_invalidates_both_protocols_without_disclosing_another_path() {
        let temp = tempfile::tempdir().unwrap();
        let base = root_path(temp.path());
        let dir = base.join("private-name");
        std::fs::create_dir(&dir).unwrap();
        let root = Root::open(&dir).unwrap();
        root.initialized();
        std::fs::rename(&dir, base.join("old")).unwrap();
        std::fs::create_dir(&dir).unwrap();
        let reply = root
            .reply(&json!({"jsonrpc":"2.0","id":2,"method":"roots/list"}))
            .unwrap();
        assert_eq!(reply["error"]["code"], -32000);
        assert!(!reply.to_string().contains("private-name"));
        let mut params = json!({});
        assert!(root.resume(&mut params,&json!({"resultType":"input_required","inputRequests":{"query":{"method":"roots/list"}}})).is_err());
        assert_eq!(params, json!({}));
    }
}
