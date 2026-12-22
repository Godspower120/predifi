-- Retention and deletion policy for private user records.
--
-- Classification (see docs/data-inventory.md):
--   * Public chain data (pools, predictions, referrals, projected contract
--     events) is NOT touched by this policy. It mirrors on-chain state and is
--   reproducible by re-indexing.
--   * Private platform data is classified below with an explicit retention
--     window and deletion behaviour.

-- Field classification vocabulary (see docs/data-inventory.md):
--   * personal     - identifies or relates to a natural person (user id, email,
--                    profile content, notification targets, export artifacts).
--   * operational  - platform plumbing with no personal payload (TTL keys, job
--                    metadata, revocation markers).
--   * public       - mirrors on-chain state; reproducible by re-indexing.
--   * audit        - append-only evidence of privileged actions; identifiers only.
--
-- Every record type must declare an explicit classification, an explicit
-- retention window (NULL only where indefinite retention is justified) and an
-- explicit deletion mode. The CHECK constraints below enforce that contract so
-- a misclassified or unbounded record type cannot be inserted.

CREATE TABLE IF NOT EXISTS retention_policy (
    record_type     TEXT PRIMARY KEY,
    classification  TEXT NOT NULL CHECK (classification IN ('public', 'personal', 'operational', 'audit')),
    retention_days  INTEGER,            -- NULL = indefinite (public / audit / account-scoped personal)
    deletion_mode   TEXT NOT NULL CHECK (deletion_mode IN ('hard_delete', 'tombstone', 'ttl_purge', 'none')),
    description     TEXT NOT NULL,
    -- Public chain data must never be deleted by this policy.
    CONSTRAINT retention_policy_public_not_deleted
        CHECK (classification <> 'public' OR deletion_mode = 'none'),
    -- Public chain data is retained indefinitely (reproducible by re-index).
    CONSTRAINT retention_policy_public_indefinite
        CHECK (classification <> 'public' OR retention_days IS NULL),
    -- TTL-purged records must declare a bounded retention window.
    CONSTRAINT retention_policy_ttl_requires_window
        CHECK (deletion_mode <> 'ttl_purge' OR (retention_days IS NOT NULL AND retention_days > 0)),
    -- Audit records must be retained for a bounded, positive window.
    CONSTRAINT retention_policy_audit_bounded
        CHECK (classification <> 'audit' OR (retention_days IS NOT NULL AND retention_days > 0)),
    -- Personal records must be removable: either on account deletion or by TTL.
    CONSTRAINT retention_policy_personal_removable
        CHECK (classification <> 'personal' OR deletion_mode IN ('hard_delete', 'tombstone', 'ttl_purge')),
    -- Any declared retention window must be positive.
    CONSTRAINT retention_policy_positive_window
        CHECK (retention_days IS NULL OR retention_days > 0)
);

INSERT INTO retention_policy (record_type, classification, retention_days, deletion_mode, description) VALUES
    ('pools',                    'public',      NULL, 'none',        'Mirrors chain state; reproducible by re-index'),
    ('predictions',              'public',      NULL, 'none',        'Mirrors chain state; reproducible by re-index'),
    ('referrals',                'public',      NULL, 'none',        'Mirrors chain state; reproducible by re-index'),
    ('contract_events',          'public',      NULL, 'none',        'Raw projection of chain events; replayable'),
    ('profiles',                 'personal',    NULL, 'hard_delete', 'Deleted on account deletion, cascades to dependents'),
    ('discussions',              'personal',    NULL, 'tombstone',   'Content tombstoned on account deletion'),
    ('tags',                     'personal',    NULL, 'hard_delete', 'Removed on account deletion'),
    ('claims',                   'personal',    NULL, 'hard_delete', 'Revoked and removed on account deletion'),
    ('notification_outbox',      'personal',    7,    'ttl_purge',   'Purged after delivery or expiry window'),
    ('notification_deliveries',  'personal',    30,   'ttl_purge',   'Delivery status retained for bounded retry window'),
    ('exports',                  'personal',    2,    'ttl_purge',   'Export artifacts expire after download window'),
    ('export_requests',          'personal',    2,    'ttl_purge',   'Export request metadata purged after download window'),
    ('deletion_requests',        'personal',    NULL, 'tombstone',   'Deletion request state tombstoned; no personal data retained'),
    ('idempotency_keys',         'operational', 1,    'ttl_purge',   'Request-scoped TTL'),
    ('background_jobs',          'operational', 14,   'ttl_purge',   'Completed job payloads purged after short retention'),
    ('token_revocation',         'operational', NULL, 'ttl_purge',   'Retained until token would have expired'),
    ('credential_rotation_audit','audit',        365,  'ttl_purge',   'Operational audit of key rotation; identifiers only, never secrets')
ON CONFLICT (record_type) DO UPDATE SET
    classification = EXCLUDED.classification,
    retention_days = EXCLUDED.retention_days,
    deletion_mode  = EXCLUDED.deletion_mode,
    description    = EXCLUDED.description;

-- Deletion audit log. Records that a deletion happened without retaining the
-- deleted personal data itself (only an opaque subject reference and counts).
CREATE TABLE IF NOT EXISTS retention_audit (
    id            BIGSERIAL PRIMARY KEY,
    record_type   TEXT NOT NULL,
    subject_ref   TEXT,                 -- salted hash of the user id, not the raw id
    action        TEXT NOT NULL CHECK (action IN ('hard_delete', 'tombstone', 'ttl_purge')),
    affected_rows BIGINT NOT NULL,
    executed_at   TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_retention_audit_executed_at ON retention_audit (executed_at);

-- Account data export / deletion audit evidence.
--
-- Policy requires that we can prove an export or deletion was performed for a
-- subject without retaining the deleted personal data. We therefore store only:
--   * an opaque, salted subject reference (never the raw user id),
--   * the action performed and its outcome,
--   * aggregate counts of affected records per record type,
--   * timestamps.
-- No field values, payloads or export contents are stored here.
CREATE TABLE IF NOT EXISTS account_data_audit (
    id            BIGSERIAL PRIMARY KEY,
    subject_ref   TEXT NOT NULL,        -- salted hash of the user id, not the raw id
    action        TEXT NOT NULL CHECK (action IN ('export', 'delete')),
    outcome       TEXT NOT NULL CHECK (outcome IN ('completed', 'partial', 'failed')),
    record_counts JSONB NOT NULL DEFAULT '{}'::jsonb,  -- {record_type: affected_rows}
    requested_at  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    completed_at  TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_account_data_audit_subject_ref ON account_data_audit (subject_ref);
CREATE INDEX IF NOT EXISTS idx_account_data_audit_requested_at ON account_data_audit (requested_at);

-- Idempotent deletion support: track that a subject's private data has already
-- been deleted so repeated requests are no-ops. Stores only the opaque subject
-- reference and a timestamp; no personal data.
CREATE TABLE IF NOT EXISTS account_deletion_ledger (
    subject_ref   TEXT PRIMARY KEY,     -- salted hash of the user id, not the raw id
    deleted_at    TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Classification consistency validation.
--
-- These checks are executed by the migration test suite (and can be run
-- manually against any environment) to prove the policy table is internally
-- consistent and that every classified record type has an explicit retention
-- window and deletion mode. They are read-only and safe to run at any time.
CREATE OR REPLACE VIEW retention_policy_violations AS
SELECT record_type, classification, retention_days, deletion_mode,
       CASE
           WHEN classification = 'public' AND deletion_mode <> 'none'
               THEN 'public record type must not be deleted by retention policy'
           WHEN classification = 'public' AND retention_days IS NOT NULL
               THEN 'public record type must be retained indefinitely'
           WHEN deletion_mode = 'ttl_purge' AND (retention_days IS NULL OR retention_days <= 0)
               THEN 'ttl_purge requires a positive retention_days window'
           WHEN classification = 'audit' AND (retention_days IS NULL OR retention_days <= 0)
               THEN 'audit record type requires a bounded positive retention window'
           WHEN classification = 'personal' AND deletion_mode = 'none'
               THEN 'personal record type must declare a deletion mode'
           WHEN retention_days IS NOT NULL AND retention_days <= 0
               THEN 'retention_days must be positive when set'
           ELSE NULL
       END AS violation
FROM retention_policy
WHERE
       (classification = 'public' AND deletion_mode <> 'none')
    OR (classification = 'public' AND retention_days IS NOT NULL)
    OR (deletion_mode = 'ttl_purge' AND (retention_days IS NULL OR retention_days <= 0))
    OR (classification = 'audit' AND (retention_days IS NULL OR retention_days <= 0))
    OR (classification = 'personal' AND deletion_mode = 'none')
    OR (retention_days IS NOT NULL AND retention_days <= 0);
