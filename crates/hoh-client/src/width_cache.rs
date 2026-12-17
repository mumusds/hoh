//! Process-wide cache of the production width intersection (T1, T5).
//!
//! This module is outside `width`. The standalone no_std build mounts only `width` and therefore
//! defines no `static`. Production code here names only the pure production builder.

use std::sync::OnceLock;

use crate::width::embedded::build_production_intersection;
use crate::width::{Intersection, TableError};

static EMBEDDED_INTERSECTION: OnceLock<Result<Intersection, TableError>> = OnceLock::new();

// Client-only. Not mounted by the no_std guard, so a cfg(test) build of that crate type-checks
// production width only (T1, T4).
#[cfg(test)]
mod width_client_tests;

impl Intersection {
    /// The production intersection of every embedded platform and path, built once with
    /// `ADOPTS_LAST_COLUMN_EXCEPTION`.
    pub fn embedded() -> Result<&'static Self, &'static TableError> {
        EMBEDDED_INTERSECTION
            .get_or_init(build_production_intersection)
            .as_ref()
    }
}
