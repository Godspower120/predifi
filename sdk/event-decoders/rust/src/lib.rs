//! Release-pinned decoders for PrediFi contract events.
//!
//! The schema in `../schema/events.v1.json` is the single source of truth. This
//! crate and the TypeScript package in `../typescript` are generated from it by
//! `../generator/generate.mjs`, and both are tested against the same fixtures in
//! `../fixtures/events.v1.json`.
//!
//! ```no_run
//! use predifi_event_decoders::{decode_event, DecodedEvent};
//! use serde_json::json;
//!
//! let data = json!({
//!     "pool_id": "42",
//!     "operator": "GOPERATOR",
//!     "outcome": 1
//! });
//! match decode_event(1, "pool_resolved", &data).unwrap() {
//!     DecodedEvent::PoolResolved(event) => assert_eq!(event.pool_id.0, 42),
//!     _ => unreachable!(),
//! }
//! ```

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

#[rustfmt::skip]
pub mod generated;

pub use generated::*;

/// Largest JSON number every decoder accepts for a 64-bit or 128-bit integer.
///
/// Larger values must be encoded as decimal strings, otherwise JavaScript
/// consumers would silently lose precision. Enforcing the same limit in Rust
/// keeps both implementations byte-for-byte equivalent.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// A `u64` that serialises as a canonical decimal string.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct U64(pub u64);

impl fmt::Display for U64 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<u64> for U64 {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl Serialize for U64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for U64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Text(String),
            Number(u64),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Text(text) => {
                if !is_unsigned_decimal(&text) {
                    return Err(serde::de::Error::custom("expected unsigned decimal string"));
                }
                text.parse::<u64>()
                    .map(Self)
                    .map_err(|_| serde::de::Error::custom("u64 out of range"))
            }
            Raw::Number(number) => Ok(Self(number)),
        }
    }
}

/// An `i128` that serialises as a canonical decimal string.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct I128(pub i128);

impl fmt::Display for I128 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<i128> for I128 {
    fn from(value: i128) -> Self {
        Self(value)
    }
}

impl Serialize for I128 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

impl<'de> Deserialize<'de> for I128 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Text(String),
            Number(i64),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Text(text) => {
                if !is_signed_decimal(&text) {
                    return Err(serde::de::Error::custom("expected signed decimal string"));
                }
                text.parse::<i128>()
                    .map(Self)
                    .map_err(|_| serde::de::Error::custom("i128 out of range"))
            }
            Raw::Number(number) => Ok(Self(i128::from(number))),
        }
    }
}

fn is_unsigned_decimal(text: &str) -> bool {
    text == "0"
        || (!text.is_empty()
            && !text.starts_with('0')
            && text.bytes().all(|byte| byte.is_ascii_digit()))
}

fn is_signed_decimal(text: &str) -> bool {
    if text == "0" {
        return true;
    }
    match text.strip_prefix('-') {
        Some(rest) => is_unsigned_decimal(rest) && rest != "0",
        None => is_unsigned_decimal(text),
    }
}

/// Stable failure codes shared with the TypeScript implementation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeError {
    UnsupportedSchemaVersion {
        found: u32,
        expected: u32,
    },
    UnknownTopic(String),
    MissingField {
        topic: String,
        field: &'static str,
    },
    InvalidType {
        topic: String,
        field: &'static str,
        expected: &'static str,
    },
    InvalidValue {
        topic: String,
        field: &'static str,
        expected: &'static str,
    },
}

impl DecodeError {
    /// Machine-readable code, identical to `EventDecodeError.code` in TypeScript.
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedSchemaVersion { .. } => "unsupported_schema_version",
            Self::UnknownTopic(_) => "unknown_topic",
            Self::MissingField { .. } => "missing_field",
            Self::InvalidType { .. } => "invalid_type",
            Self::InvalidValue { .. } => "invalid_value",
        }
    }

    /// Event topic that failed to decode.
    pub fn topic(&self) -> &str {
        match self {
            Self::UnsupportedSchemaVersion { .. } => "",
            Self::UnknownTopic(topic) => topic,
            Self::MissingField { topic, .. }
            | Self::InvalidType { topic, .. }
            | Self::InvalidValue { topic, .. } => topic,
        }
    }

    /// Payload field that failed to decode, if the failure is field-specific.
    pub fn field(&self) -> Option<&str> {
        match self {
            Self::MissingField { field, .. }
            | Self::InvalidType { field, .. }
            | Self::InvalidValue { field, .. } => Some(field),
            _ => None,
        }
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedSchemaVersion { found, expected } => {
                write!(
                    f,
                    "unsupported_schema_version: found {found}, expected {expected}"
                )
            }
            Self::UnknownTopic(topic) => write!(f, "unknown_topic: {topic}"),
            Self::MissingField { topic, field } => {
                write!(f, "missing_field: {topic}.{field}")
            }
            Self::InvalidType {
                topic,
                field,
                expected,
            } => write!(f, "invalid_type: {topic}.{field} expected {expected}"),
            Self::InvalidValue {
                topic,
                field,
                expected,
            } => write!(f, "invalid_value: {topic}.{field} expected {expected}"),
        }
    }
}

impl std::error::Error for DecodeError {}

type Payload = serde_json::Map<String, Value>;

/// Decodes a contract event payload against the pinned schema version.
pub fn decode_event(
    schema_version: u32,
    topic: &str,
    data: &Value,
) -> Result<DecodedEvent, DecodeError> {
    if schema_version != generated::EVENT_SCHEMA_VERSION {
        return Err(DecodeError::UnsupportedSchemaVersion {
            found: schema_version,
            expected: generated::EVENT_SCHEMA_VERSION,
        });
    }
    let payload = data.as_object().ok_or_else(|| DecodeError::InvalidType {
        topic: topic.to_string(),
        field: "$",
        expected: "object",
    })?;
    generated::decode_payload(topic, payload)
}

pub(crate) fn req_value<'a>(
    data: &'a Payload,
    topic: &str,
    field: &'static str,
) -> Result<&'a Value, DecodeError> {
    data.get(field).ok_or_else(|| DecodeError::MissingField {
        topic: topic.to_string(),
        field,
    })
}

fn invalid_type(topic: &str, field: &'static str, expected: &'static str) -> DecodeError {
    DecodeError::InvalidType {
        topic: topic.to_string(),
        field,
        expected,
    }
}

fn invalid_value(topic: &str, field: &'static str, expected: &'static str) -> DecodeError {
    DecodeError::InvalidValue {
        topic: topic.to_string(),
        field,
        expected,
    }
}

fn req_text(data: &Payload, topic: &str, field: &'static str) -> Result<String, DecodeError> {
    match req_value(data, topic, field)? {
        Value::String(text) => Ok(text.clone()),
        _ => Err(invalid_type(topic, field, "string")),
    }
}

pub(crate) fn req_address(
    data: &Payload,
    topic: &str,
    field: &'static str,
) -> Result<String, DecodeError> {
    req_text(data, topic, field)
}

pub(crate) fn req_symbol(
    data: &Payload,
    topic: &str,
    field: &'static str,
) -> Result<String, DecodeError> {
    req_text(data, topic, field)
}

pub(crate) fn req_string(
    data: &Payload,
    topic: &str,
    field: &'static str,
) -> Result<String, DecodeError> {
    req_text(data, topic, field)
}

// `bool` is part of the supported schema vocabulary even though no v1 event
// uses it yet; keep the reader so a schema addition needs no runtime change.
#[allow(dead_code)]
pub(crate) fn req_bool(
    data: &Payload,
    topic: &str,
    field: &'static str,
) -> Result<bool, DecodeError> {
    match req_value(data, topic, field)? {
        Value::Bool(value) => Ok(*value),
        _ => Err(invalid_type(topic, field, "boolean")),
    }
}

pub(crate) fn req_u32(
    data: &Payload,
    topic: &str,
    field: &'static str,
) -> Result<u32, DecodeError> {
    match req_value(data, topic, field)? {
        Value::Number(number) => number
            .as_u64()
            .filter(|value| *value <= u64::from(u32::MAX))
            .map(|value| value as u32)
            .ok_or_else(|| invalid_value(topic, field, "u32")),
        _ => Err(invalid_type(topic, field, "u32")),
    }
}

pub(crate) fn req_u64(
    data: &Payload,
    topic: &str,
    field: &'static str,
) -> Result<U64, DecodeError> {
    match req_value(data, topic, field)? {
        Value::String(text) => {
            if !is_unsigned_decimal(text) {
                return Err(invalid_value(topic, field, "u64 decimal string"));
            }
            text.parse::<u64>()
                .map(U64)
                .map_err(|_| invalid_value(topic, field, "u64"))
        }
        Value::Number(number) => number
            .as_u64()
            .filter(|value| *value <= MAX_SAFE_INTEGER)
            .map(U64)
            .ok_or_else(|| invalid_value(topic, field, "u64")),
        _ => Err(invalid_type(topic, field, "u64")),
    }
}

pub(crate) fn req_i128(
    data: &Payload,
    topic: &str,
    field: &'static str,
) -> Result<I128, DecodeError> {
    match req_value(data, topic, field)? {
        Value::String(text) => {
            if !is_signed_decimal(text) {
                return Err(invalid_value(topic, field, "i128 decimal string"));
            }
            text.parse::<i128>()
                .map(I128)
                .map_err(|_| invalid_value(topic, field, "i128"))
        }
        Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                if value.unsigned_abs() > MAX_SAFE_INTEGER {
                    return Err(invalid_value(topic, field, "i128"));
                }
                Ok(I128(i128::from(value)))
            } else if let Some(value) = number.as_u64() {
                if value > MAX_SAFE_INTEGER {
                    return Err(invalid_value(topic, field, "i128"));
                }
                Ok(I128(i128::from(value)))
            } else {
                Err(invalid_value(topic, field, "i128"))
            }
        }
        _ => Err(invalid_type(topic, field, "i128")),
    }
}

pub(crate) fn req_string_array(
    data: &Payload,
    topic: &str,
    field: &'static str,
) -> Result<Vec<String>, DecodeError> {
    match req_value(data, topic, field)? {
        Value::Array(values) => values
            .iter()
            .map(|value| match value {
                Value::String(text) => Ok(text.clone()),
                _ => Err(invalid_type(topic, field, "string[]")),
            })
            .collect(),
        _ => Err(invalid_type(topic, field, "string[]")),
    }
}
