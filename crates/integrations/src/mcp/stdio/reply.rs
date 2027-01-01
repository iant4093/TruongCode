//! Recover one reply from a bad stdout line. Only a complete JSON-RPC
//! envelope can supply data. A partial envelope can only fail a request.
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::fmt;

pub(super) enum Recovery {
    Complete(Value),
    Invalid(u64),
}

pub(super) fn recover(line: &str) -> Option<Recovery> {
    let line = line.trim();
    let start = line.find('{')?;
    let (prefix, object) = line.split_at(start);
    // Do not fish objects out of quoted diagnostics or a broken batch.
    let prefix = prefix.trim();
    if prefix.contains('"')
        || (prefix
            .rsplit_once('[')
            .is_some_and(|(_, end)| !end.contains(']')))
    {
        return None;
    }
    let mut header = Header::default();
    let mut parser = serde_json::Deserializer::from_str(object);
    let complete = (&mut parser).deserialize_map(&mut header).is_ok() && parser.end().is_ok();
    let id = header.request_id()?;
    if prefix.is_empty() {
        return Some(Recovery::Invalid(id));
    }
    // A diagnostic may quote part of a reply. With any prefix, accept
    // only a single valid, complete response at the very end of the line.
    if !complete {
        return None;
    }
    let value = serde_json::from_str::<Value>(object).ok()?;
    if let Some(error) = value.get("error") {
        error.get("code")?.as_i64()?;
        error.get("message")?.as_str()?;
    } else {
        value.get("result")?.as_object()?;
    }
    Some(Recovery::Complete(value))
}

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "lowercase")]
enum Field {
    Jsonrpc,
    Id,
    Method,
    Result,
    Error,
    #[serde(other)]
    Other,
}

/// Use the same JSON decoder for escapes and nesting as a normal frame.
/// Keep only top-level metadata, even if a later value ends mid-string.
#[derive(Default)]
struct Header {
    version: bool,
    id: Option<u64>,
    number_pending: bool,
    body: bool,
    invalid: bool,
}

impl Header {
    fn request_id(&self) -> Option<u64> {
        if self.version && self.body && !self.invalid && !self.number_pending {
            self.id
        } else {
            None
        }
    }
}

impl<'de> Visitor<'de> for &mut Header {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON-RPC response")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        while let Some(key) = map.next_key::<Field>()? {
            // A numeric ID at the cut could be only the leading digits.
            // The next field or a closing brace proves its boundary.
            self.number_pending = false;
            match key {
                Field::Method => {
                    self.invalid = true;
                    return Ok(());
                }
                Field::Id => {
                    self.invalid |= self.id.is_some();
                    let value = map.next_value::<Value>()?;
                    self.number_pending = value.is_number();
                    self.id = match value {
                        Value::String(text) => text.parse::<u64>().ok(),
                        value => value.as_u64(),
                    };
                    self.invalid |= self.id.is_none();
                }
                Field::Jsonrpc => {
                    self.invalid |= self.version;
                    self.version = map.next_value::<Value>()? == "2.0";
                    self.invalid |= !self.version;
                }
                Field::Result | Field::Error => {
                    self.invalid |= self.body;
                    self.body = true;
                    map.next_value::<IgnoredAny>()?;
                }
                Field::Other => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        self.number_pending = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_response_can_only_fail_its_own_complete_top_level_id() {
        for frame in [
            r#"{"jsonrpc":"2.0","id":7,"result":{"id":987,"value":"unfinished"#,
            r#"{"id":"7","jsonrpc":"2.0","error":{"code":-1,"message":""#,
            r#"{"jsonrpc":"2.0","result":[{"id":302}],"id":7}x"#,
            r#"{"jsonrpc":"2.0","id":7,"result":{"data":"三","method":"inner"}}!"#,
        ] {
            assert!(
                matches!(recover(frame), Some(Recovery::Invalid(7))),
                "{frame}"
            );
        }
        let long = format!(
            r#"{{"jsonrpc":"2.0","result":"{}","id":7}}x"#,
            r#"\""#.repeat(4_000_000)
        );
        assert!(matches!(recover(&long), Some(Recovery::Invalid(7))));
    }

    #[test]
    fn diagnostics_and_unrelated_or_ambiguous_ids_cannot_settle_a_wait() {
        for frame in [
            "worker ready",
            r#"{"jsonrpc":"2.0","id":7,"method":"ping","params":{}}!"#,
            r#"{"jsonrpc":"2.0","id":7,"result":2,"method":"sampling/createMessage"}!"#,
            r#"{"jsonrpc":"2.0","params":{"id":7},"result":3}!"#,
            r#"{"jsonrpc":"2.0","id":7,"id":8,"result":2}!"#,
            r#"{"jsonrpc":"2.0","id":7,"error":{},"result":2}!"#,
            r#"{"jsonrpc":"2.0","result":3,"id":7"#,
            r#"{"jsonrpc":"2.0","result":3,"id":1.5}!"#,
            r#"{"jsonrpc":"2.0","id":null,"result":"unfinished"#,
            r#"{"jsonrpc":"2.0","id":7,"resulting":"bad"#,
            r#"{"jsonrpc":"1.0","id":7,"result":3}!"#,
            r#"{"id":7,"result":3}!"#,
            r#"[{"jsonrpc":"2.0","id":7,"result":{}}"#,
            r#"debug: [{"jsonrpc":"2.0","id":7,"result":{}}"#,
            r#"log {"jsonrpc":"2.0","id":7,"result":{"partial":"text"}"#,
            r#"log {"jsonrpc":"2.0","id":7,"result":{}} then more"#,
            r#"log {"jsonrpc":"2.0","id":7,"method":"ping"}"#,
            r#"log {"jsonrpc":"2.0","id":7,"error":{}}"#,
            r#"log {"jsonrpc":"2.0","id":7,"result":{}}{}"#,
        ] {
            assert!(recover(frame).is_none(), "{frame}");
        }
    }

    #[test]
    fn prefixed_complete_replies_use_normal_result_and_error_processing() {
        for answer in [
            serde_json::json!({"jsonrpc":"2.0","id":9,"result":{"name":"text { check }"}}),
            serde_json::json!({"jsonrpc":"2.0","id":"3","error":{"code":-32000,"message":"failed"}}),
        ] {
            let line = format!("[worker] ready — {answer}\r\n");
            assert!(matches!(recover(&line),Some(Recovery::Complete(v)) if v==answer));
        }
    }
}
