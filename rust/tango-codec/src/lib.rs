//! Generated Tango CORBA-CDR codec (unbounded profile).
//!
//! `cdr` is the hand-written primitive runtime. `generated` is emitted from the
//! language-neutral IR by `scripts/gen_rust.exs` (`Tango.Codegen.Rust`) and must
//! not be hand-edited — regenerate it instead.

pub mod canonical;
pub mod cdr;
pub mod facade;
pub mod generated;
pub mod server;
pub mod transforms;

pub use cdr::{Cdr, CdrReader, CdrWriter};
