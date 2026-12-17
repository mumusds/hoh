//! Width's client tests. Outside the modules the no_std guard mounts, so a `cfg(test)`
//! build of that crate type-checks production width only (T1, T4).
mod classify;
mod embedded;
mod observed;
mod rules;
