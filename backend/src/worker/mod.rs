//! Background workers.
//!
//! [`lease`] provides the Postgres-backed job queue shared by every backend
//! replica: jobs are claimed under expiring leases with fencing tokens, so a
//! job is completed by exactly one valid holder and a crashed holder's job is
//! redelivered a bounded number of times.
//!
//! [`stellar_listener`] polls the Soroban RPC event stream and projects events
//! into the database under canonical chain identity (see
//! [`crate::event_identity`]), pausing nonessential enrichment while its
//! dependencies are degraded (see [`crate::load_shed`]).

pub mod lease;
pub mod queue;
pub mod stellar_listener;
pub mod sync;
