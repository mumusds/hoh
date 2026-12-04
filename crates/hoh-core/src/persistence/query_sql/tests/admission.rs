//! ADR-044 G2 part 2 (DC-TYPED-REG): the admission check of both getRun registers, in `admission/tests.rs`. Its
//! negatives and its analysed-store fixture write the events table, and the source guards of persistence/hold read
//! every file not named tests.rs as product code (AC-013-04: events rows are inserted by writer::insert only), so the
//! test code is in a tests.rs.
mod tests;
