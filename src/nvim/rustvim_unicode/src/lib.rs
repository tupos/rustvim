//! Safe Unicode operations and Neovim-compatible byte handling.

/// UTF-8 byte-order mark removal.
pub mod bom;
/// Unicode case mapping and folding with Neovim's single-codepoint result rule.
pub mod case;
/// Unicode category predicates backed by vendored Unicode 18 data.
pub mod classification;
pub mod clusters;
pub mod decoding;
pub mod encoding;
pub mod ffi;
pub mod graphemes;
pub mod indexing;
/// Built-in ISO 8859-1 and ISO 8859-15 conversion.
pub mod latin;
/// Shared lookup structure for generated Unicode property blocks.
mod tables;
/// Intrinsic Unicode cell widths and East Asian ambiguity.
pub mod width;
/// Generated word classes for Unicode scalars.
pub mod words;
