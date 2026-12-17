//! Standalone no_std compilation of the width mirror (T1').
//! Not product code. This red tree mirrors 8285f9fb3's width, which names `std`.
#![no_std]
#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]
extern crate alloc;

pub mod width;
