//! Script runtime: manifests, parameters, permissions and rate limiting for automation scripts.
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod log_batch;
pub mod manifest;
pub mod permission;
pub mod rate;
