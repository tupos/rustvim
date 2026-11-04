//! Safe Unicode operations and Neovim-compatible byte handling.

pub mod clusters;
pub mod decoding;
pub mod encoding;
pub mod ffi;
pub mod graphemes;
pub mod indexing;
/// Native display printability with portable and SIMD implementations.
pub mod printability;
