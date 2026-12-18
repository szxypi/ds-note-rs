//! Custom Serde deserialization helpers for `ds-types`.

use serde::Deserialize;
use std::fmt::Write as _;

enum JsonRepr {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(String),
    Seq(Vec<Self>),
    Map(Vec<(String, Self)>),
}

impl JsonRepr {
    fn to_json_string(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    fn write_json(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Self::UInt(n) => {
                let _ = write!(out, "{n}");
            }
            Self::Float(f) => {
                if f.is_finite() {
                    let _ = write!(out, "{f}");
                } else {
                    out.push_str("null");
                }
            }
            Self::Str(s) => write_json_escaped(s, out),
            Self::Seq(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_json(out);
                }
                out.push(']');
            }
            Self::Map(entries) => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json_escaped(k, out);
                    out.push(':');
                    v.write_json(out);
                }
                out.push('}');
            }
        }
    }
}

fn write_json_escaped(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

impl<'de> Deserialize<'de> for JsonRepr {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct JsonReprVisitor;

        impl<'de> serde::de::Visitor<'de> for JsonReprVisitor {
            type Value = JsonRepr;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a string, JSON object, or null")
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<JsonRepr, E> {
                Ok(JsonRepr::Null)
            }

            fn visit_none<E: serde::de::Error>(self) -> Result<JsonRepr, E> {
                Ok(JsonRepr::Null)
            }

            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<JsonRepr, E> {
                Ok(JsonRepr::Bool(v))
            }

            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<JsonRepr, E> {
                Ok(JsonRepr::Int(v))
            }

            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<JsonRepr, E> {
                Ok(JsonRepr::UInt(v))
            }

            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<JsonRepr, E> {
                Ok(JsonRepr::Float(v))
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<JsonRepr, E> {
                Ok(JsonRepr::Str(v.to_owned()))
            }

            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<JsonRepr, E> {
                Ok(JsonRepr::Str(v))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<JsonRepr, A::Error> {
                let mut items = Vec::new();
                while let Some(elem) = seq.next_element()? {
                    items.push(elem);
                }
                Ok(JsonRepr::Seq(items))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<JsonRepr, A::Error> {
                let mut entries = Vec::new();
                while let Some((k, v)) = map.next_entry()? {
                    entries.push((k, v));
                }
                Ok(JsonRepr::Map(entries))
            }
        }

        deserializer.deserialize_any(JsonReprVisitor)
    }
}

pub(crate) fn deserialize_opt_string_or_json<'de, D>(
    deserializer: D,
) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<JsonRepr>::deserialize(deserializer)? {
        None | Some(JsonRepr::Null) => Ok(None),
        Some(JsonRepr::Str(s)) => Ok(Some(s)),
        Some(other) => Ok(Some(other.to_json_string())),
    }
}

pub(crate) fn deserialize_string_or_number<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<JsonRepr>::deserialize(deserializer)? {
        None | Some(JsonRepr::Null) => Ok(String::new()),
        Some(JsonRepr::Str(s)) => Ok(s),
        Some(JsonRepr::Int(n)) => Ok(n.to_string()),
        Some(JsonRepr::UInt(n)) => Ok(n.to_string()),
        Some(JsonRepr::Float(f)) => {
            if f.is_finite() {
                if f.fract() == 0.0 {
                    Ok((f as i64).to_string())
                } else {
                    Ok(f.to_string())
                }
            } else {
                Ok(String::new())
            }
        }
        Some(JsonRepr::Bool(b)) => Ok(b.to_string()),
        Some(JsonRepr::Map(entries)) => {
            for key in ["display_name", "name", "username"] {
                if let Some((_, val)) = entries.iter().find(|(k, _)| k == key) {
                    return match val {
                        JsonRepr::Str(s) => Ok(s.clone()),
                        JsonRepr::Int(n) => Ok(n.to_string()),
                        JsonRepr::UInt(n) => Ok(n.to_string()),
                        _ => Ok(val.to_json_string()),
                    };
                }
            }
            Ok(JsonRepr::Map(entries).to_json_string())
        }
        Some(other) => Ok(other.to_json_string()),
    }
}

pub(crate) fn deserialize_opt_string_or_number<'de, D>(
    deserializer: D,
) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<JsonRepr>::deserialize(deserializer)? {
        None | Some(JsonRepr::Null) => Ok(None),
        Some(JsonRepr::Str(s)) => Ok((!s.is_empty()).then_some(s)),
        Some(JsonRepr::Int(n)) => Ok(Some(n.to_string())),
        Some(JsonRepr::UInt(n)) => Ok(Some(n.to_string())),
        Some(JsonRepr::Float(f)) => {
            if f.is_finite() {
                if f.fract() == 0.0 {
                    Ok(Some((f as i64).to_string()))
                } else {
                    Ok(Some(f.to_string()))
                }
            } else {
                Ok(None)
            }
        }
        Some(other) => {
            let rendered = other.to_json_string();
            Ok((!rendered.is_empty()).then_some(rendered))
        }
    }
}

pub(crate) fn deserialize_i64_flexible<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<JsonRepr>::deserialize(deserializer)? {
        None | Some(JsonRepr::Null) => Ok(0),
        Some(JsonRepr::Int(n)) => Ok(n),
        Some(JsonRepr::UInt(n)) => Ok(i64::try_from(n).unwrap_or(i64::MAX)),
        Some(JsonRepr::Float(f)) => Ok(if f.is_finite() { f as i64 } else { 0 }),
        Some(JsonRepr::Str(s)) => Ok(s.trim().parse::<i64>().unwrap_or(0)),
        _ => Ok(0),
    }
}
