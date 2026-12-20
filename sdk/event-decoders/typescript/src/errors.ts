/**
 * Error raised by the event decoders.
 *
 * `code` is stable across languages: the Rust decoder reports the same codes so
 * a consumer can log and alert on either implementation identically.
 */
export type DecodeErrorCode =
  | "unsupported_schema_version"
  | "unknown_topic"
  | "missing_field"
  | "invalid_type"
  | "invalid_value";

export interface DecodeErrorDetail {
  readonly found?: unknown;
  readonly expected?: unknown;
}

export class EventDecodeError extends Error {
  readonly code: DecodeErrorCode;
  readonly topic: string;
  readonly field?: string;
  readonly detail: DecodeErrorDetail;

  constructor(
    code: DecodeErrorCode,
    topic: string,
    field?: string,
    detail: DecodeErrorDetail = {},
  ) {
    const location = field === undefined ? topic : `${topic}.${field}`;
    super(`${code}: ${location}`);
    this.name = "EventDecodeError";
    this.code = code;
    this.topic = topic;
    this.field = field;
    this.detail = detail;
  }
}
