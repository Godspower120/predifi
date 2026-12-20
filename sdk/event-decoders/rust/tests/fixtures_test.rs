//! Runs the shared fixtures in `fixtures/events.v1.json` against the Rust
//! decoder. The TypeScript package runs the exact same file, so a divergence
//! between the two implementations fails one of the two suites.

use predifi_event_decoders::{
    decode_event, DecodeError, DecodedEvent, EVENT_RELEASE, EVENT_SCHEMA_VERSION,
};
use serde_json::{json, Value};

const FIXTURES: &str = include_str!("../../fixtures/events.v1.json");
const SCHEMA: &str = include_str!("../../schema/events.v1.json");

fn fixtures() -> Value {
    serde_json::from_str(FIXTURES).expect("fixtures parse")
}

fn schema() -> Value {
    serde_json::from_str(SCHEMA).expect("schema parse")
}

fn cases() -> Vec<Value> {
    fixtures()["cases"].as_array().expect("cases array").clone()
}

fn decoded_payload(event: DecodedEvent) -> Value {
    serde_json::to_value(event)
        .expect("event serialises")
        .get("data")
        .cloned()
        .expect("tagged payload")
}

#[test]
fn fixtures_are_pinned_to_the_same_schema_version_and_release() {
    let fixtures = fixtures();
    let schema = schema();
    assert_eq!(
        fixtures["schemaVersion"].as_u64(),
        Some(u64::from(EVENT_SCHEMA_VERSION))
    );
    assert_eq!(
        schema["schemaVersion"].as_u64(),
        Some(u64::from(EVENT_SCHEMA_VERSION))
    );
    assert_eq!(fixtures["release"].as_str(), Some(EVENT_RELEASE));
    assert_eq!(schema["release"].as_str(), Some(EVENT_RELEASE));
}

#[test]
fn every_schema_event_has_a_canonical_fixture() {
    let schema = schema();
    let canonical: Vec<String> = cases()
        .iter()
        .filter(|case| {
            case["name"]
                .as_str()
                .is_some_and(|name| name.ends_with("/canonical"))
        })
        .map(|case| case["topic"].as_str().expect("topic").to_string())
        .collect();

    for event in schema["events"].as_array().expect("events array") {
        let topic = event["topic"].as_str().expect("topic");
        assert!(
            canonical.iter().any(|candidate| candidate == topic),
            "missing canonical fixture for {topic}"
        );
    }
}

#[test]
fn shared_fixtures_match_the_rust_decoder() {
    for case in cases() {
        let name = case["name"].as_str().expect("case name");
        let topic = case["topic"].as_str().expect("case topic");
        let version = case["schemaVersion"].as_u64().expect("schema version") as u32;
        let data = &case["data"];
        let expectation = &case["expect"];

        if let Some(code) = expectation["error"].as_str() {
            let error = decode_event(version, topic, data)
                .expect_err(&format!("{name} should have failed with {code}"));
            assert_eq!(error.code(), code, "{name}: wrong error code");
            if let Some(field) = expectation["field"].as_str() {
                assert_eq!(error.field(), Some(field), "{name}: wrong field");
            }
            continue;
        }

        let decoded = decode_event(version, topic, data)
            .unwrap_or_else(|error| panic!("{name} failed to decode: {error}"));
        let expected = if expectation["ok"] == json!("data") {
            data.clone()
        } else {
            expectation["ok"].clone()
        };
        assert_eq!(
            decoded_payload(decoded),
            expected,
            "{name}: payload mismatch"
        );
    }
}

#[test]
fn decoding_is_idempotent() {
    let case = &cases()[0];
    let data = &case["data"];
    let topic = case["topic"].as_str().expect("topic");
    let first = decoded_payload(decode_event(1, topic, data).expect("first decode"));
    let second = decoded_payload(decode_event(1, topic, data).expect("second decode"));
    assert_eq!(first, second);
}

#[test]
fn integers_serialise_as_decimal_strings() {
    let data = json!({
        "pool_id": 7,
        "user": "GUSER",
        "amount": 5000,
        "outcome": 1
    });
    let decoded = decode_event(1, "prediction_placed", &data).expect("decodes");
    let payload = decoded_payload(decoded);
    assert_eq!(payload["pool_id"], json!("7"));
    assert_eq!(payload["amount"], json!("5000"));
}

#[test]
fn rejects_unknown_topics_unsupported_versions_and_non_object_payloads() {
    assert!(matches!(
        decode_event(1, "pool_voided", &json!({ "pool_id": "1" })),
        Err(DecodeError::UnknownTopic(topic)) if topic == "pool_voided"
    ));
    assert!(matches!(
        decode_event(
            2,
            "pool_ready",
            &json!({ "pool_id": "1", "timestamp": "0" })
        ),
        Err(DecodeError::UnsupportedSchemaVersion {
            found: 2,
            expected: 1
        })
    ));
    assert!(matches!(
        decode_event(1, "pool_ready", &json!([])),
        Err(DecodeError::InvalidType { field: "$", .. })
    ));
}

#[test]
fn unknown_fields_are_ignored() {
    let data = json!({
        "pool_id": "42",
        "operator": "GOPERATOR",
        "outcome": 1,
        "added_in_a_later_release": "ignored"
    });
    let decoded = decode_event(1, "pool_resolved", &data).expect("decodes");
    let payload = decoded_payload(decoded);
    assert!(payload.get("added_in_a_later_release").is_none());
}
