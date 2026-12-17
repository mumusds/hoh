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

/// The mirrored seam is `#[cfg(test)]` and has callers only in `hoh-client`.
/// This names it so a `cfg(test)` check of this crate does not report it unused.
#[cfg(test)]
#[test]
fn client_test_seam_is_named_only_here() {
    let _ = width::Intersection::build_for_client_tests::<false>;
}
