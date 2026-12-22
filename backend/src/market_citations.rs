//! Structured, verifiable market source citations (#239).
//!
//! Citation metadata lives apart from the user-facing question text. Every
//! create, update and resolution appends an immutable snapshot; earlier
//! snapshots are never rewritten.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_URL_LEN: usize = 2048;
pub const MAX_NAME_LEN: usize = 120;
pub const MIN_RULE_LEN: usize = 10;
pub const MAX_RULE_LEN: usize = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCitation {
    pub source_url: Option<String>,
    pub source_name: Option<String>,
    pub resolution_rule: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CitationIssue {
    pub field: &'static str,
    pub message: String,
}

fn issue(field: &'static str, message: impl Into<String>) -> CitationIssue {
    CitationIssue {
        field,
        message: message.into(),
    }
}

/// Retrieval rules for user-supplied metadata URLs (#489).
///
/// Every place that fetches a citation URL must go through these checks so
/// that DNS/IP, redirect, size and content-type policy stays in one place:
///
/// * scheme allowlist: only `http` and `https`;
/// * length: at most [`MAX_URL_LEN`] characters;
/// * host: no loopback, private, link-local, CGNAT, multicast, unspecified or
///   otherwise non-global addresses (literal IPs and `localhost`-style names
///   are rejected up front; resolved addresses must be re-checked by the
///   fetcher before connecting);
/// * redirects: at most [`MAX_REDIRECTS`] hops, each hop re-validated with
///   [`validate_retrieval_url`] and only to `http`/`https`;
/// * response body: at most [`MAX_RESPONSE_BYTES`] bytes;
/// * content type: must be in [`ALLOWED_CONTENT_TYPES`].
pub const MAX_REDIRECTS: usize = 3;
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
pub const ALLOWED_CONTENT_TYPES: &[&str] = &[
    "text/html",
    "text/plain",
    "application/json",
    "application/xml",
    "text/xml",
];

/// Reasons a metadata URL may not be retrieved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetrievalError {
    /// Not an absolute `http(s)` URL, or longer than [`MAX_URL_LEN`].
    InvalidUrl,
    /// Host is a literal address or name in a non-global range.
    BlockedHost(String),
    /// Too many redirect hops.
    TooManyRedirects,
    /// Response body exceeded [`MAX_RESPONSE_BYTES`].
    ResponseTooLarge,
    /// Response content type is not in [`ALLOWED_CONTENT_TYPES`].
    DisallowedContentType(String),
}

impl std::fmt::Display for RetrievalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RetrievalError::InvalidUrl => write!(f, "URL must be a valid http(s) URL"),
            RetrievalError::BlockedHost(h) => write!(f, "host {h} is not a public address"),
            RetrievalError::TooManyRedirects => write!(f, "too many redirects"),
            RetrievalError::ResponseTooLarge => write!(f, "response body too large"),
            RetrievalError::DisallowedContentType(t) => {
                write!(f, "content type {t} is not allowed")
            }
        }
    }
}

impl std::error::Error for RetrievalError {}

/// Split an `http(s)` URL into its lowercased host and optional port.
/// Returns `None` for any other scheme or malformed authority.
fn parse_http_authority(url: &str) -> Option<(String, Option<u16>)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() => (h, Some(p.parse::<u16>().ok()?)),
        Some((h, _)) => (h, None),
        None => (host_port, None),
    };
    if host.is_empty() {
        return None;
    }
    Some((host.to_ascii_lowercase(), port))
}

fn is_valid_http_url(url: &str) -> bool {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((host, _)) = parse_http_authority(url) else {
        return false;
    };
    host.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// True when `ip` is a globally routable unicast address. Loopback, private,
/// link-local, CGNAT, multicast, unspecified and documentation ranges are
/// rejected so user-supplied URLs cannot reach internal services.
pub fn is_public_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || v4.is_unspecified()
                || o[0] == 0
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
                || (seg[0] & 0xffc0) == 0xfec0
                || (seg[0] == 0x2001 && seg[1] == 0x0db8))
        }
    }
}

/// Hostnames that always resolve to loopback or link-local addresses.
fn is_blocked_hostname(host: &str) -> bool {
    let h = host.trim_end_matches('.');
    h == "localhost"
        || h.ends_with(".localhost")
        || h == "localhost.localdomain"
        || h.ends_with(".local")
        || h.ends_with(".internal")
        || h.ends_with(".home.arpa")
}

/// Validate a user-supplied metadata URL before any network access.
///
/// Enforces the scheme allowlist, [`MAX_URL_LEN`], and rejects literal IPs and
/// hostnames in non-global ranges. Callers that resolve DNS must additionally
/// check every resolved address with [`is_public_ip`] and re-run this check on
/// each redirect target.
pub fn validate_retrieval_url(url: &str) -> Result<(), RetrievalError> {
    if url.len() > MAX_URL_LEN || !is_valid_http_url(url) {
        return Err(RetrievalError::InvalidUrl);
    }
    let (host, _) = parse_http_authority(url).ok_or(RetrievalError::InvalidUrl)?;
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return if is_public_ip(ip) {
            Ok(())
        } else {
            Err(RetrievalError::BlockedHost(host))
        };
    }
    if is_blocked_hostname(&host) {
        return Err(RetrievalError::BlockedHost(host));
    }
    Ok(())
}

/// Validate a redirect hop: the target must pass [`validate_retrieval_url`]
/// and the hop count must stay within [`MAX_REDIRECTS`].
pub fn validate_redirect(target: &str, hops: usize) -> Result<(), RetrievalError> {
    if hops > MAX_REDIRECTS {
        return Err(RetrievalError::TooManyRedirects);
    }
    validate_retrieval_url(target)
}

/// Check a response's content type against [`ALLOWED_CONTENT_TYPES`],
/// ignoring parameters such as `; charset=utf-8`.
pub fn validate_content_type(content_type: &str) -> Result<(), RetrievalError> {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if ALLOWED_CONTENT_TYPES.contains(&essence.as_str()) {
        Ok(())
    } else {
        Err(RetrievalError::DisallowedContentType(essence))
    }
}

/// Check a response body length against [`MAX_RESPONSE_BYTES`].
pub fn validate_response_size(len: usize) -> Result<(), RetrievalError> {
    if len > MAX_RESPONSE_BYTES {
        Err(RetrievalError::ResponseTooLarge)
    } else {
        Ok(())
    }
}
=======

impl SourceCitation {
    /// Normalise surrounding whitespace and treat blank optionals as absent.
    /// The stored text is otherwise kept verbatim so it renders exactly.
    pub fn normalized(&self) -> SourceCitation {
        let clean = |v: &Option<String>| {
            v.as_ref()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        SourceCitation {
            source_url: clean(&self.source_url),
            source_name: clean(&self.source_name),
            resolution_rule: self.resolution_rule.trim().to_string(),
        }
    }

    pub fn validate(&self) -> Result<(), Vec<CitationIssue>> {
        let c = self.normalized();
        let mut issues = Vec::new();

        if c.source_url.is_none() && c.source_name.is_none() {
            issues.push(issue(
                "source",
                "a source URL or a named source is required",
            ));
        }
        if let Some(url) = &c.source_url {
            match validate_retrieval_url(url) {
                Ok(()) => {}
                Err(RetrievalError::BlockedHost(_)) => issues.push(issue(
                    "source_url",
                    "source URL must point to a public internet host",
                )),
                Err(_) => issues.push(issue(
                    "source_url",
                    "source URL must be a valid http(s) URL up to 2048 characters",
                )),
            }
        }
        if let Some(name) = &c.source_name {
            if name.chars().count() > MAX_NAME_LEN {
                issues.push(issue(
                    "source_name",
                    format!("source name must be at most {MAX_NAME_LEN} characters"),
                ));
            }
        }
        let rule_len = c.resolution_rule.chars().count();
        if !(MIN_RULE_LEN..=MAX_RULE_LEN).contains(&rule_len) {
            issues.push(issue(
                "resolution_rule",
                format!("resolution rule must be {MIN_RULE_LEN}-{MAX_RULE_LEN} characters"),
            ));
        }

        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }

    /// Stable content digest over the normalised citation.
    pub fn digest(&self) -> String {
        let c = self.normalized();
        let canonical = serde_json::json!([c.source_url, c.source_name, c.resolution_rule]);
        let hash = Sha256::digest(canonical.to_string().as_bytes());
        hash.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Exact display data for detail pages: no rewriting of the rule text.
    pub fn render(&self) -> RenderedCitation {
        let c = self.normalized();
        RenderedCitation {
            label: c
                .source_name
                .clone()
                .or_else(|| c.source_url.clone())
                .unwrap_or_default(),
            href: c.source_url,
            resolution_rule: c.resolution_rule,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RenderedCitation {
    pub label: String,
    pub href: Option<String>,
    pub resolution_rule: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotStage {
    Create,
    Update,
    Resolution,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationSnapshot {
    pub sequence: u32,
    pub stage: SnapshotStage,
    pub citation: SourceCitation,
    pub digest: String,
    pub captured_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryError {
    Invalid(Vec<CitationIssue>),
    /// A citation was recorded before the market's create snapshot.
    MissingCreate,
    /// The market was already resolved; history is closed.
    Resolved,
}

/// Append-only citation history for one market.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CitationHistory {
    snapshots: Vec<CitationSnapshot>,
}

impl CitationHistory {
    pub fn snapshots(&self) -> &[CitationSnapshot] {
        &self.snapshots
    }

    pub fn current(&self) -> Option<&CitationSnapshot> {
        self.snapshots.last()
    }

    fn push(
        &mut self,
        stage: SnapshotStage,
        citation: SourceCitation,
        at: i64,
    ) -> &CitationSnapshot {
        let citation = citation.normalized();
        let snapshot = CitationSnapshot {
            sequence: self.snapshots.len() as u32 + 1,
            stage,
            digest: citation.digest(),
            citation,
            captured_at: at,
        };
        self.snapshots.push(snapshot);
        self.snapshots.last().expect("just pushed")
    }

    pub fn record_create(
        &mut self,
        citation: SourceCitation,
        at: i64,
    ) -> Result<&CitationSnapshot, HistoryError> {
        citation.validate().map_err(HistoryError::Invalid)?;
        Ok(self.push(SnapshotStage::Create, citation, at))
    }

    pub fn record_update(
        &mut self,
        citation: SourceCitation,
        at: i64,
    ) -> Result<&CitationSnapshot, HistoryError> {
        if self.snapshots.is_empty() {
            return Err(HistoryError::MissingCreate);
        }
        if self.is_resolved() {
            return Err(HistoryError::Resolved);
        }
        citation.validate().map_err(HistoryError::Invalid)?;
        Ok(self.push(SnapshotStage::Update, citation, at))
    }

    /// Freeze the citation in force at resolution time, verbatim.
    pub fn record_resolution(&mut self, at: i64) -> Result<&CitationSnapshot, HistoryError> {
        let current = self
            .snapshots
            .last()
            .ok_or(HistoryError::MissingCreate)?
            .citation
            .clone();
        if self.is_resolved() {
            return Err(HistoryError::Resolved);
        }
        Ok(self.push(SnapshotStage::Resolution, current, at))
    }

    fn is_resolved(&self) -> bool {
        self.snapshots
            .iter()
            .any(|s| s.stage == SnapshotStage::Resolution)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn citation() -> SourceCitation {
        SourceCitation {
            source_url: Some("https://www.nasa.gov/launch-schedule".into()),
            source_name: Some("NASA".into()),
            resolution_rule: "Resolves YES if NASA reports a successful launch.".into(),
        }
    }

    #[test]
    fn accepts_url_or_name_alone() {
        let mut c = citation();
        c.source_name = None;
        assert!(c.validate().is_ok());
        let mut c = citation();
        c.source_url = None;
        assert!(c.validate().is_ok());
    }

    #[test]
    fn requires_a_source() {
        let mut c = citation();
        c.source_url = Some("   ".into());
        c.source_name = None;
        let issues = c.validate().unwrap_err();
        assert!(issues.iter().any(|i| i.field == "source"));
    }

    #[test]
    fn rejects_bad_urls() {
        for bad in ["ftp://example.com", "https://", "javascript:alert(1)", "https://a b.com"] {
            let mut c = citation();
            c.source_url = Some(bad.into());
            let issues = c.validate().unwrap_err();
            assert!(issues.iter().any(|i| i.field == "source_url"), "{bad}");
        }
    }

    #[test]
    fn rejects_private_and_local_targets() {
        let blocked = [
            "http://127.0.0.1/admin",
            "http://10.0.0.5/status",
            "http://172.16.4.2/",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://100.64.0.1/",
            "http://0.0.0.0/",
            "http://[::1]/",
            "http://[fe80::1]/",
            "http://[fc00::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://localhost:8080/",
            "http://service.localhost/",
            "http://metadata.google.internal/",
            "http://printer.local/",
        ];
        for bad in blocked {
            let mut c = citation();
            c.source_url = Some(bad.into());
            let issues = c.validate().unwrap_err();
            assert!(
                issues.iter().any(|i| i.field == "source_url"),
                "expected {bad} to be rejected"
            );
            assert_eq!(validate_retrieval_url(bad), Err(RetrievalError::BlockedHost(
                parse_http_authority(bad).unwrap().0
            )), "{bad}");
        }
    }

    #[test]
    fn accepts_public_targets() {
        for good in [
            "https://www.nasa.gov/launch-schedule",
            "http://example.com:8080/path?q=1",
            "https://8.8.8.8/",
            "https://[2606:4700:4700::1111]/",
        ] {
            assert_eq!(validate_retrieval_url(good), Ok(()), "{good}");
        }
    }

    #[test]
    fn redirects_are_bounded_and_revalidated() {
        assert_eq!(
            validate_redirect("https://example.com/next", 1),
            Ok(())
        );
        assert_eq!(
            validate_redirect("https://example.com/next", MAX_REDIRECTS + 1),
            Err(RetrievalError::TooManyRedirects)
        );
        assert_eq!(
            validate_redirect("http://169.254.169.254/latest/meta-data/", 1),
            Err(RetrievalError::BlockedHost("169.254.169.254".into()))
        );
        assert_eq!(
            validate_redirect("file:///etc/passwd", 1),
            Err(RetrievalError::InvalidUrl)
        );
    }

    #[test]
    fn content_type_and_size_are_enforced() {
        assert_eq!(validate_content_type("text/html; charset=utf-8"), Ok(()));
        assert_eq!(validate_content_type("application/json"), Ok(()));
        assert_eq!(
            validate_content_type("application/octet-stream"),
            Err(RetrievalError::DisallowedContentType(
                "application/octet-stream".into()
            ))
        );
        assert_eq!(validate_response_size(MAX_RESPONSE_BYTES), Ok(()));
        assert_eq!(
            validate_response_size(MAX_RESPONSE_BYTES + 1),
            Err(RetrievalError::ResponseTooLarge)
        );
    }

    #[test]
    fn rule_length_is_bounded() {
        let mut c = citation();
        c.resolution_rule = "short".into();
        assert!(c.validate().is_err());
        c.resolution_rule = "x".repeat(MAX_RULE_LEN + 1);
        assert!(c.validate().is_err());
        c.resolution_rule = "x".repeat(MAX_RULE_LEN);
        assert!(c.validate().is_ok());
    }

    #[test]
    fn render_preserves_exact_text() {
        let rendered = citation().render();
        assert_eq!(rendered.label, "NASA");
        assert_eq!(rendered.href.as_deref(), Some("https://www.nasa.gov/launch-schedule"));
        assert_eq!(
            rendered.resolution_rule,
            "Resolves YES if NASA reports a successful launch."
        );
    }

    #[test]
    fn render_falls_back_to_url_label() {
        let mut c = citation();
        c.source_name = None;
        assert_eq!(c.render().label, "https://www.nasa.gov/launch-schedule");
    }

    #[test]
    fn digest_ignores_padding_but_tracks_content() {
        let mut padded = citation();
        padded.resolution_rule = format!("  {}  ", padded.resolution_rule);
        assert_eq!(padded.digest(), citation().digest());
        let mut changed = citation();
        changed.source_name = Some("ESA".into());
        assert_ne!(changed.digest(), citation().digest());
    }

    #[test]
    fn history_snapshots_are_immutable_through_lifecycle() {
        let mut history = CitationHistory::default();
        let original = citation();
        history.record_create(original.clone(), 100).unwrap();

        let mut updated = citation();
        updated.source_name = Some("NASA Launch Services".into());
        history.record_update(updated.clone(), 200).unwrap();
        history.record_resolution(300).unwrap();

        let snaps = history.snapshots();
        assert_eq!(snaps.len(), 3);
        assert_eq!(snaps[0].stage, SnapshotStage::Create);
        assert_eq!(snaps[0].citation, original);
        assert_eq!(snaps[1].citation, updated);
        assert_eq!(snaps[2].stage, SnapshotStage::Resolution);
        assert_eq!(snaps[2].citation, updated);
        assert_eq!(snaps[2].digest, snaps[1].digest);
        assert_eq!(
            snaps.iter().map(|s| s.sequence).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn history_rejects_invalid_and_post_resolution_changes() {
        let mut history = CitationHistory::default();
        assert_eq!(
            history.record_update(citation(), 1).unwrap_err(),
            HistoryError::MissingCreate
        );
        let mut bad = citation();
        bad.resolution_rule = String::new();
        assert!(matches!(
            history.record_create(bad, 1),
            Err(HistoryError::Invalid(_))
        ));
        history.record_create(citation(), 1).unwrap();
        history.record_resolution(2).unwrap();
        assert_eq!(
            history.record_update(citation(), 3).unwrap_err(),
            HistoryError::Resolved
        );
        assert_eq!(history.record_resolution(4).unwrap_err(), HistoryError::Resolved);
        assert_eq!(history.snapshots().len(), 2);
    }

    #[test]
    fn history_round_trips_through_json() {
        let mut history = CitationHistory::default();
        history.record_create(citation(), 1).unwrap();
        let json = serde_json::to_string(&history).unwrap();
        assert_eq!(serde_json::from_str::<CitationHistory>(&json).unwrap(), history);
    }
}
