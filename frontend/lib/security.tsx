import type { AnchorHTMLAttributes, ReactNode } from "react";

/**
 * Provenance labels for external content.
 *
 * Every piece of external market metadata rendered in the UI must carry one of
 * these labels so users know where the content originated and can judge its
 * trustworthiness.
 */
export type ContentProvenance =
  | "operator"       // Configured by the market operator — highest trust
  | "creator"        // Submitted by the market creator — user-generated
  | "external-feed"  // Fetched from an external data source — lower trust
  | "unknown";       // Source cannot be determined — lowest trust

/** Human-readable labels surfaced in the UI for each provenance tier. */
export const PROVENANCE_LABELS: Record<ContentProvenance, string> = {
  operator: "Provided by operator",
  creator: "Provided by creator",
  "external-feed": "From external feed",
  unknown: "Source unknown",
};

/** Treat untrusted content as plain text; the supported rich-text allowlist is empty. */
export function sanitizeRichText(input: unknown, maxLength = 10_000): string {
  if (typeof input !== "string") return "";
  const withoutDangerousBlocks = input.replace(
    /<(script|style|iframe|object|embed|svg|math)\b[^>]*>[\s\S]*?<\/\1\s*>/gi,
    " ",
  );
  const plainText = withoutDangerousBlocks
    .replace(/<[^>]*>/g, " ")
    .normalize("NFKC")
    .replace(
      /[\u0000-\u001F\u007F-\u009F\u2028\u2029\u200B-\u200F\u202A-\u202E\u2060\u2066-\u2069\uFEFF]/g,
      " ",
    )
    .replace(/\s+/g, " ")
    .trim();
  return plainText.length <= maxLength
    ? plainText
    : `${plainText.slice(0, Math.max(0, maxLength - 1)).trimEnd()}…`;
}

/** Return a normalized web URL, or null for non-web/scriptable destinations. */
export function normalizeExternalUrl(input: unknown): string | null {
  if (typeof input !== "string") return null;
  const candidate = input
    .normalize("NFKC")
    .replace(/[\u0000-\u001F\u007F-\u009F\u200B-\u200F\u202A-\u202E\u2060\u2066-\u2069\uFEFF]/g, "")
    .trim();
  try {
    const url = new URL(candidate);
    if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) return null;
    return url.toString();
  } catch {
    return null;
  }
}

type SafeExternalLinkProps = Omit<AnchorHTMLAttributes<HTMLAnchorElement>, "href" | "children"> & {
  href: string | null | undefined;
  children: ReactNode;
  /**
   * Provenance of the link destination. Rendered as an accessible label and
   * used as a signal for future link-policy enforcement. Defaults to "unknown".
   */
  provenance?: ContentProvenance;
};

export function SafeExternalLink({
  href,
  children,
  rel,
  provenance = "unknown",
  ...props
}: SafeExternalLinkProps) {
  const safeHref = normalizeExternalUrl(href);
  const provenanceLabel = PROVENANCE_LABELS[provenance];
  return (
    <a
      {...props}
      href={safeHref ?? undefined}
      target="_blank"
      rel={rel ? `${rel} noopener noreferrer` : "noopener noreferrer"}
      aria-disabled={safeHref ? props["aria-disabled"] : "true"}
      data-provenance={provenance}
      title={props.title ?? provenanceLabel}
    >
      {children}
    </a>
  );
}

/**
 * Shared domain-separated envelope for wallet signed messages.
 *
 * Every signed-message flow (market creation, resolution, admin actions, etc.)
 * must build its payload through `buildSignedMessagePayload` so that the
 * signature is cryptographically bound to:
 *
 * - `domain`: a fixed application/version prefix (prevents cross-app replay)
 * - `network`: the target network identifier (prevents cross-network replay)
 * - `action`: the semantic action being authorized (prevents cross-action replay)
 * - `wallet`: the signer's wallet address (prevents signature reuse by others)
 * - `nonce`: a single-use value consumed server-side (prevents replay)
 * - `expiresAt`: a unix timestamp in seconds after which the payload is invalid
 *
 * The canonical serialization is deterministic (sorted keys, no whitespace) so
 * the exact bytes signed can be reproduced and verified on the backend.
 */
export const SIGNED_MESSAGE_DOMAIN = "predictify:wallet-auth:v1";

/** Default lifetime for a signed-message payload, in seconds. */
export const DEFAULT_SIGNED_MESSAGE_TTL_SECONDS = 300;

/** Maximum accepted clock skew between client and server, in seconds. */
export const MAX_SIGNED_MESSAGE_CLOCK_SKEW_SECONDS = 60;

export interface SignedMessageEnvelope {
  domain: string;
  network: string;
  action: string;
  wallet: string;
  nonce: string;
  issuedAt: number;
  expiresAt: number;
}

export interface BuildSignedMessagePayloadInput {
  /** Target network identifier, e.g. "testnet" or "mainnet". Required. */
  network: string;
  /** Semantic action being authorized, e.g. "create_market". Required. */
  action: string;
  /** Signer wallet address. Required. */
  wallet: string;
  /** Single-use nonce. Required. */
  nonce: string;
  /** Unix timestamp (seconds) when the payload was issued. Defaults to now. */
  issuedAt?: number;
  /** Unix timestamp (seconds) when the payload expires. Defaults to issuedAt + TTL. */
  expiresAt?: number;
  /** Lifetime in seconds used when `expiresAt` is omitted. */
  ttlSeconds?: number;
}

export class SignedMessageError extends Error {
  constructor(
    message: string,
    readonly code:
      | "invalid_payload"
      | "expired"
      | "not_yet_valid"
      | "network_mismatch"
      | "action_mismatch"
      | "wallet_mismatch"
      | "domain_mismatch"
      | "nonce_reused",
  ) {
    super(message);
    this.name = "SignedMessageError";
  }
}

function requireNonEmptyString(value: unknown, field: string): string {
  if (typeof value !== "string" || value.trim().length === 0) {
    throw new SignedMessageError(`Signed message field "${field}" is required`, "invalid_payload");
  }
  return value.trim();
}

function requireTimestamp(value: unknown, field: string): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
    throw new SignedMessageError(`Signed message field "${field}" must be a positive timestamp`, "invalid_payload");
  }
  return Math.floor(value);
}

/**
 * Build a canonical, domain-separated signed-message payload.
 *
 * Returns both the structured envelope and the exact string that must be
 * passed to the wallet's `signMessage` call.
 */
export function buildSignedMessagePayload(input: BuildSignedMessagePayloadInput): {
  envelope: SignedMessageEnvelope;
  message: string;
} {
  const network = requireNonEmptyString(input.network, "network");
  const action = requireNonEmptyString(input.action, "action");
  const wallet = requireNonEmptyString(input.wallet, "wallet");
  const nonce = requireNonEmptyString(input.nonce, "nonce");

  const issuedAt = requireTimestamp(
    input.issuedAt ?? Math.floor(Date.now() / 1000),
    "issuedAt",
  );
  const ttl = input.ttlSeconds ?? DEFAULT_SIGNED_MESSAGE_TTL_SECONDS;
  if (typeof ttl !== "number" || !Number.isFinite(ttl) || ttl <= 0) {
    throw new SignedMessageError("Signed message TTL must be positive", "invalid_payload");
  }
  const expiresAt = requireTimestamp(input.expiresAt ?? issuedAt + ttl, "expiresAt");
  if (expiresAt <= issuedAt) {
    throw new SignedMessageError("Signed message expiresAt must be after issuedAt", "invalid_payload");
  }

  const envelope: SignedMessageEnvelope = {
    domain: SIGNED_MESSAGE_DOMAIN,
    network,
    action,
    wallet,
    nonce,
    issuedAt,
    expiresAt,
  };

  // Deterministic key order for canonical serialization.
  const canonical = JSON.stringify({
    domain: envelope.domain,
    network: envelope.network,
    action: envelope.action,
    wallet: envelope.wallet,
    nonce: envelope.nonce,
    issuedAt: envelope.issuedAt,
    expiresAt: envelope.expiresAt,
  });

  return { envelope, message: canonical };
}

export interface VerifySignedMessageOptions {
  /** Expected network. Mismatch rejects the payload. */
  expectedNetwork: string;
  /** Expected action. Mismatch rejects the payload. */
  expectedAction: string;
  /** Expected signer wallet. Mismatch rejects the payload. */
  expectedWallet: string;
  /** Current unix timestamp (seconds). Defaults to now. */
  now?: number;
  /** Set of nonces already consumed; if provided, a reused nonce is rejected. */
  consumedNonces?: ReadonlySet<string>;
  /** Allowed clock skew in seconds. Defaults to MAX_SIGNED_MESSAGE_CLOCK_SKEW_SECONDS. */
  clockSkewSeconds?: number;
}

/**
 * Validate a signed-message envelope against expected context.
 *
 * Throws a `SignedMessageError` with a specific `code` on any boundary
 * violation (domain, network, action, wallet, expiry, or nonce reuse).
 */
export function verifySignedMessagePayload(
  envelope: SignedMessageEnvelope,
  options: VerifySignedMessageOptions,
): SignedMessageEnvelope {
  if (!envelope || typeof envelope !== "object") {
    throw new SignedMessageError("Signed message payload is missing", "invalid_payload");
  }
  if (envelope.domain !== SIGNED_MESSAGE_DOMAIN) {
    throw new SignedMessageError("Signed message domain mismatch", "domain_mismatch");
  }
  if (envelope.network !== options.expectedNetwork) {
    throw new SignedMessageError("Signed message network mismatch", "network_mismatch");
  }
  if (envelope.action !== options.expectedAction) {
    throw new SignedMessageError("Signed message action mismatch", "action_mismatch");
  }
  if (envelope.wallet !== options.expectedWallet) {
    throw new SignedMessageError("Signed message wallet mismatch", "wallet_mismatch");
  }
  if (typeof envelope.nonce !== "string" || envelope.nonce.trim().length === 0) {
    throw new SignedMessageError("Signed message nonce is required", "invalid_payload");
  }
  if (options.consumedNonces?.has(envelope.nonce)) {
    throw new SignedMessageError("Signed message nonce has already been used", "nonce_reused");
  }

  const now = options.now ?? Math.floor(Date.now() / 1000);
  const skew = options.clockSkewSeconds ?? MAX_SIGNED_MESSAGE_CLOCK_SKEW_SECONDS;
  if (envelope.expiresAt <= now) {
    throw new SignedMessageError("Signed message has expired", "expired");
  }
  if (envelope.issuedAt > now + skew) {
    throw new SignedMessageError("Signed message issuedAt is in the future", "not_yet_valid");
  }
  return envelope;
}

/** Props for a card that renders untrusted external market metadata safely. */
export interface ExternalMetadataCardProps {
  /** Raw title string from the external source. Will be sanitized. */
  title?: unknown;
  /** Raw description string from the external source. Will be sanitized. */
  description?: unknown;
  /** Raw URL string for the metadata source link. Will be normalized. */
  sourceUrl?: unknown;
  /** Provenance tier of the metadata. Rendered as a visible label. */
  provenance?: ContentProvenance;
}

/**
 * Render external market metadata safely.
 *
 * - Title and description are sanitized with `sanitizeRichText`.
 * - The source link is validated with `normalizeExternalUrl`; unsafe schemes
 *   (javascript:, data:, etc.) result in no link being rendered.
 * - A provenance label is always shown so users know the metadata origin.
 * - Navigation from this card never interferes with the signing flow: the link
 *   opens in a new tab with `noopener noreferrer` and the component contains
 *   no form submission or history-modifying side effects.
 */
export function ExternalMetadataCard({
  title,
  description,
  sourceUrl,
  provenance = "unknown",
}: ExternalMetadataCardProps) {
  const safeTitle = sanitizeRichText(title, 120);
  const safeDescription = sanitizeRichText(description, 500);
  const safeUrl = normalizeExternalUrl(sourceUrl);
  const provenanceLabel = PROVENANCE_LABELS[provenance];

  return (
    <div data-provenance={provenance}>
      {safeTitle && <p data-testid="metadata-title">{safeTitle}</p>}
      {safeDescription && <p data-testid="metadata-description">{safeDescription}</p>}
      <span data-testid="provenance-label" aria-label={`Content provenance: ${provenanceLabel}`}>
        {provenanceLabel}
      </span>
      {safeUrl && (
        <SafeExternalLink href={safeUrl} provenance={provenance}>
          Source
        </SafeExternalLink>
      )}
    </div>
  );
}
