//! The multiplexer server's start-up interlock, written and proved in Lean
//! (`lean/`) and generated into Rust (`src/generated/`) by lungo: the
//! program here is what Lean computes, and the claims it carries are proved
//! there. See README.md.

#[path = "generated/WeztermMuxServerFormal/WeztermMuxServerFormal.rs"]
mod generated;

/// How the server's start-up and a stop go together: the phase each event
/// leaves and what the server does on it, and what it says of its start-up
/// (`lean/Startup/Interlock.lean`).
pub use generated::interlock;

/// What the generated program is: its Lean and lungo versions, each export's
/// declaration, and its assurance, the claims proved of each export.
pub use generated::__meta as meta;

#[cfg(test)]
mod tests;
