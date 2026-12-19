//! Behaviour tests that need `pub(crate)` or `#[cfg(test)]` items.
//! Each file's body is `#[cfg(test)]`. The modules stay unconditional so the lib, dev and
//! release dep-info list the same sources (W3).
mod classify;
mod embedded;
mod observed;
mod rules;
mod visibility;
