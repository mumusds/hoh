//! CR-046 proofs (self-test, not acceptance). The tests live in the standard child
//! `tests.rs`, so source guards that treat `tests.rs` as test code read them as such (CR046-500).
#[cfg(test)]
mod tests;
// Its only user outside this module is the debug-only real-producer equivalence test.
#[cfg(all(test, debug_assertions))]
pub(super) use tests::snapshot;
