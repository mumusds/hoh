//! Standalone no_std compilation of the width mirror (T1').
//! Not product code: the four product crates are unchanged.
//! `width.rs` and `width/` are a byte copy of `crates/hoh-client/src/width.rs`
//! and `crates/hoh-client/src/width/`, at the same depth below the repository root.
#![no_std]
#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]
extern crate alloc;

pub mod width;

/// The one production intersection. Calling it links width's builder into this crate (T5).
pub fn production_intersection() -> Result<width::Intersection, width::TableError> {
    width::embedded::build_production_intersection()
}
