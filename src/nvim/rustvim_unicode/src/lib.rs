//! Safe Unicode operations and Neovim-compatible byte handling.

mod bom;
/// Unicode case mapping and folding with Neovim's single-codepoint result rule.
pub mod case;
/// Unicode category predicates backed by vendored Unicode 18 data.
pub mod classification;
pub mod clusters;
pub mod decoding;
pub mod encoding;
mod encoding_names;
pub mod ffi;
pub mod graphemes;
pub mod indexing;
/// Built-in ISO 8859-1 and ISO 8859-15 conversion.
pub mod latin;
/// Native display printability with portable and SIMD implementations.
pub mod printability;
/// Neovim's punctuation rules for wrapping and joining lines.
pub mod punctuation;
/// Shared lookup structure for generated Unicode property blocks.
mod tables;
/// Intrinsic Unicode cell widths and East Asian ambiguity.
pub mod width;
/// Neovim word classes for Unicode scalars and buffer keyword membership.
pub mod words;
