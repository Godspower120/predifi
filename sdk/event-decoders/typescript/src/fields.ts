import { EventDecodeError } from "./errors.ts";

const U32_MAX = 4_294_967_295;
const U64_MAX = 18_446_744_073_709_551_615n;
const I128_MAX = 170_141_183_460_469_231_731_687_303_715_884_105_727n;
const UNSIGNED_DECIMAL = /^(0|[1-9][0-9]*)$/;
const SIGNED_DECIMAL = /^(0|-?[1-9][0-9]*)$/;

function readRaw(
  data: Record<string, unknown>,
  topic: string,
  field: string,
): unknown {
  if (!Object.hasOwn(data, field)) {
    throw new EventDecodeError("missing_field", topic, field);
  }
  return data[field];
}

function typeError(
  topic: string,
  field: string,
  expected: string,
  found: unknown,
): never {
  throw new EventDecodeError("invalid_type", topic, field, {
    expected,
    found,
  });
}

function valueError(
  topic: string,
  field: string,
  expected: string,
  found: unknown,
): never {
  throw new EventDecodeError("invalid_value", topic, field, {
    expected,
    found,
  });
}

function readText(
  data: Record<string, unknown>,
  topic: string,
  field: string,
): string {
  const value = readRaw(data, topic, field);
  if (typeof value !== "string") {
    return typeError(topic, field, "string", value);
  }
  return value;
}

export const readAddress = readText;
export const readSymbol = readText;
export const readString = readText;

export function readBool(
  data: Record<string, unknown>,
  topic: string,
  field: string,
): boolean {
  const value = readRaw(data, topic, field);
  if (typeof value !== "boolean") {
    return typeError(topic, field, "boolean", value);
  }
  return value;
}

export function readU32(
  data: Record<string, unknown>,
  topic: string,
  field: string,
): number {
  const value = readRaw(data, topic, field);
  if (typeof value !== "number") {
    return typeError(topic, field, "u32", value);
  }
  if (!Number.isInteger(value) || value < 0 || value > U32_MAX) {
    return valueError(topic, field, "u32", value);
  }
  return value;
}

/**
 * Decodes a `u64` into a canonical decimal string.
 *
 * Numbers are accepted only while they are safe integers; larger values must be
 * sent as decimal strings, which is how Soroban RPC and this package represent
 * them. The returned string has no sign and no leading zeros.
 */
export function readU64(
  data: Record<string, unknown>,
  topic: string,
  field: string,
): string {
  const value = readRaw(data, topic, field);
  if (typeof value === "string") {
    if (!UNSIGNED_DECIMAL.test(value)) {
      return valueError(topic, field, "u64 decimal string", value);
    }
    const parsed = BigInt(value);
    if (parsed > U64_MAX) {
      return valueError(topic, field, "u64", value);
    }
    return parsed.toString();
  }
  if (typeof value === "number") {
    if (!Number.isSafeInteger(value) || value < 0) {
      return valueError(topic, field, "u64", value);
    }
    return BigInt(value).toString();
  }
  return typeError(topic, field, "u64", value);
}

/**
 * Decodes an `i128` into a canonical decimal string. As with `u64`, only safe
 * integers are accepted as JSON numbers.
 */
export function readI128(
  data: Record<string, unknown>,
  topic: string,
  field: string,
): string {
  const value = readRaw(data, topic, field);
  if (typeof value === "string") {
    if (!SIGNED_DECIMAL.test(value)) {
      return valueError(topic, field, "i128 decimal string", value);
    }
    const parsed = BigInt(value);
    if (parsed > I128_MAX || parsed < -I128_MAX - 1n) {
      return valueError(topic, field, "i128", value);
    }
    return parsed.toString();
  }
  if (typeof value === "number") {
    if (!Number.isSafeInteger(value)) {
      return valueError(topic, field, "i128", value);
    }
    return BigInt(value).toString();
  }
  return typeError(topic, field, "i128", value);
}

export function readStringArray(
  data: Record<string, unknown>,
  topic: string,
  field: string,
): readonly string[] {
  const value = readRaw(data, topic, field);
  if (!Array.isArray(value)) {
    return typeError(topic, field, "string[]", value);
  }
  if (!value.every((entry) => typeof entry === "string")) {
    return typeError(topic, field, "string[]", value);
  }
  return value;
}
