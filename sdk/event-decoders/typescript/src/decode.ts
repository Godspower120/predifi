import { EventDecodeError } from "./errors.ts";
import {
  EVENT_DECODERS,
  EVENT_RELEASE,
  EVENT_SCHEMA_VERSION,
  type DecodedEvent,
} from "./generated/events.generated.ts";

export { EVENT_RELEASE, EVENT_SCHEMA_VERSION };
export type { DecodedEvent };

/** Transport-agnostic envelope understood by {@link decodeEvent}. */
export interface EventEnvelope {
  /** Value of `EVENT_SCHEMA_VERSION` the producer emitted. */
  readonly schemaVersion: number;
  /** Stable discriminator, normally `topics[0]` from Soroban RPC. */
  readonly topic: string;
  /** Named field map from the event data payload. */
  readonly data: unknown;
}

/** Shape of a single event as returned by Soroban RPC `getEvents`. */
export interface SorobanRpcEvent {
  readonly topics: readonly string[];
  readonly value: unknown;
  /** Optional: defaults to the schema version this decoder was built for. */
  readonly schemaVersion?: number;
}

/**
 * Decodes a contract event payload.
 *
 * Unknown fields are ignored, matching the additive-only evolution rules in
 * `docs/EVENT_SCHEMAS.md`. Unknown topics, missing fields, wrong JSON types,
 * out-of-range numbers, and any schema version other than the pinned one are
 * rejected with a stable {@link EventDecodeError} code.
 */
export function decodeEvent(envelope: EventEnvelope): DecodedEvent {
  const topic = typeof envelope.topic === "string" ? envelope.topic : "";

  if (envelope.schemaVersion !== EVENT_SCHEMA_VERSION) {
    throw new EventDecodeError(
      "unsupported_schema_version",
      topic,
      undefined,
      { expected: EVENT_SCHEMA_VERSION, found: envelope.schemaVersion },
    );
  }

  if (!Object.hasOwn(EVENT_DECODERS, topic)) {
    throw new EventDecodeError("unknown_topic", topic);
  }

  if (
    typeof envelope.data !== "object" ||
    envelope.data === null ||
    Array.isArray(envelope.data)
  ) {
    throw new EventDecodeError("invalid_type", topic, "$", {
      expected: "object",
      found: envelope.data,
    });
  }

  const decoder = EVENT_DECODERS[topic];
  const data = decoder(envelope.data as Record<string, unknown>);
  return { topic, data } as DecodedEvent;
}

/** Convenience wrapper for events returned by Soroban RPC `getEvents`. */
export function decodeRpcEvent(event: SorobanRpcEvent): DecodedEvent {
  return decodeEvent({
    schemaVersion: event.schemaVersion ?? EVENT_SCHEMA_VERSION,
    topic: event.topics[0] ?? "",
    data: event.value,
  });
}
