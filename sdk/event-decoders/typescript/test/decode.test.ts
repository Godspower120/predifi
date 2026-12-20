import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import {
  decodeEvent,
  decodeRpcEvent,
  EventDecodeError,
  EVENT_RELEASE,
  EVENT_SCHEMA_VERSION,
  type EventEnvelope,
} from "../src/index.ts";

interface FixtureCase {
  readonly name: string;
  readonly topic: string;
  readonly schemaVersion: number;
  readonly data: unknown;
  readonly expect: {
    readonly ok?: unknown;
    readonly error?: string;
    readonly field?: string;
  };
}

const fixtures = JSON.parse(
  readFileSync(new URL("../../fixtures/events.v1.json", import.meta.url), "utf8"),
) as { schemaVersion: number; release: string; cases: FixtureCase[] };

const schema = JSON.parse(
  readFileSync(new URL("../../schema/events.v1.json", import.meta.url), "utf8"),
) as { schemaVersion: number; release: string; events: { topic: string }[] };

function envelope(testCase: FixtureCase): EventEnvelope {
  return {
    schemaVersion: testCase.schemaVersion,
    topic: testCase.topic,
    data: testCase.data,
  };
}

test("fixtures are pinned to the same schema version and release", () => {
  assert.equal(fixtures.schemaVersion, EVENT_SCHEMA_VERSION);
  assert.equal(schema.schemaVersion, EVENT_SCHEMA_VERSION);
  assert.equal(fixtures.release, EVENT_RELEASE);
  assert.equal(schema.release, EVENT_RELEASE);
});

test("every schema event has a canonical fixture", () => {
  const canonical = new Set(
    fixtures.cases
      .filter((testCase) => testCase.name.endsWith("/canonical"))
      .map((testCase) => testCase.topic),
  );
  for (const event of schema.events) {
    assert.ok(canonical.has(event.topic), `missing canonical fixture for ${event.topic}`);
  }
});

test("every fixture topic exists in the schema", () => {
  const topics = new Set(schema.events.map((event) => event.topic));
  for (const testCase of fixtures.cases) {
    if (testCase.expect.error === "unknown_topic") continue;
    assert.ok(topics.has(testCase.topic), `fixture uses unknown topic ${testCase.topic}`);
  }
});

for (const testCase of fixtures.cases) {
  test(`fixture: ${testCase.name}`, () => {
    if (testCase.expect.error) {
      assert.throws(
        () => decodeEvent(envelope(testCase)),
        (error: unknown) => {
          assert.ok(error instanceof EventDecodeError, "expected EventDecodeError");
          assert.equal(error.code, testCase.expect.error);
          if (testCase.expect.field !== undefined) {
            assert.equal(error.field, testCase.expect.field);
          }
          return true;
        },
      );
      return;
    }

    const decoded = decodeEvent(envelope(testCase));
    const expected = testCase.expect.ok === "data" ? testCase.data : testCase.expect.ok;
    assert.equal(decoded.topic, testCase.topic);
    assert.deepEqual(decoded.data, expected);
  });
}

test("decoding is idempotent", () => {
  const testCase = fixtures.cases[0];
  assert.deepEqual(decodeEvent(envelope(testCase)), decodeEvent(envelope(testCase)));
});

test("decodeRpcEvent reads topics[0] and defaults to the pinned version", () => {
  const testCase = fixtures.cases.find((entry) => entry.topic === "pool_resolved");
  assert.ok(testCase);
  const decoded = decodeRpcEvent({
    topics: [testCase.topic, "42"],
    value: testCase.data,
  });
  assert.equal(decoded.topic, "pool_resolved");
  assert.deepEqual(decoded.data, testCase.data);
});

test("decodeRpcEvent rejects an explicitly unsupported version", () => {
  const testCase = fixtures.cases.find((entry) => entry.topic === "pool_resolved");
  assert.ok(testCase);
  assert.throws(
    () =>
      decodeRpcEvent({
        topics: [testCase.topic],
        value: testCase.data,
        schemaVersion: 2,
      }),
    (error: unknown) =>
      error instanceof EventDecodeError &&
      error.code === "unsupported_schema_version",
  );
});
