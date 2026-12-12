//! Runs automation scripts: the JavaScript engine, the host it calls into, and the stop token
//! that ends a run.
// Release builds abort on panic, so code that runs inside the engine must never panic.
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod engine;
pub mod files;
pub mod host;
pub mod library;
pub mod run_thread;
pub mod runs;
pub mod stop;
