//! Generates native-compatible category tables from the vendored Unicode 18 data.

#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::fmt::Write;
use std::fs;
use std::ops::RangeInclusive;
use std::path::PathBuf;

/// Vendored Unicode category data, also tracked as a Cargo build input.
const DATA_PATH: &str = "data/18.0.0/DerivedGeneralCategory.txt";

/// Writes sorted category ranges into Cargo's output directory.
fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed={DATA_PATH}");
    let source = fs::read_to_string(DATA_PATH)?;
    if source.lines().next() != Some("# DerivedGeneralCategory-18.0.0.txt") {
        return Err("expected Unicode 18.0.0 general-category data".into());
    }
    if source.lines().last() != Some("# EOF") {
        return Err("Unicode general-category data is incomplete".into());
    }

    let mut generated = String::from("// Generated from Unicode 18.0.0; do not edit.\n");
    for (name, categories) in [
        ("LEGACY_COMPOSING", &["Mn", "Me"][..]),
        ("UNASSIGNED", &["Cn"][..]),
        (
            "ALPHANUMERIC",
            &[
                "Lu", "Ll", "Lt", "Lm", "Lo", "Mn", "Mc", "Me", "Nd", "Nl", "No",
            ][..],
        ),
    ] {
        writeln!(
            generated,
            "/// Generated Unicode 18.0.0 ranges for {}.",
            categories.join(", ")
        )?;
        writeln!(
            generated,
            "pub(super) static {name}: &[std::ops::RangeInclusive<u32>] = &["
        )?;
        for range in category_ranges(&source, categories)? {
            writeln!(generated, "    {:#x}..={:#x},", range.start(), range.end())?;
        }
        writeln!(generated, "];")?;
    }

    let output = env::var_os("OUT_DIR").ok_or("Cargo must set OUT_DIR")?;
    fs::write(PathBuf::from(output).join("categories.rs"), generated)?;
    Ok(())
}

/// Parses selected general categories and merges adjacent or overlapping ranges.
///
/// The source groups ranges by category, so sorting is required before merging.
/// Invalid records and ranges outside the Unicode codepoint space fail the build.
fn category_ranges(
    source: &str,
    categories: &[&str],
) -> Result<Vec<RangeInclusive<u32>>, Box<dyn Error>> {
    let mut ranges = Vec::new();
    for (index, line) in source.lines().enumerate() {
        let line = line.split_once('#').map_or(line, |(data, _)| data).trim();
        if line.is_empty() {
            continue;
        }
        let (codepoints, category) = line
            .split_once(';')
            .ok_or_else(|| format!("{DATA_PATH}:{}: missing category separator", index + 1))?;
        let codepoints = codepoints.trim();
        let (start, end) = codepoints
            .split_once("..")
            .unwrap_or((codepoints, codepoints));
        let parse = |value: &str| {
            u32::from_str_radix(value, 16)
                .map_err(|error| format!("{DATA_PATH}:{}: {error}", index + 1))
        };
        let (start, end) = (parse(start)?, parse(end)?);
        if start > end || end > 0x10ffff {
            return Err(format!("{DATA_PATH}:{}: invalid codepoint range", index + 1).into());
        }
        let category = category.trim();
        if ![
            "Lu", "Ll", "Lt", "Lm", "Lo", "Mn", "Mc", "Me", "Nd", "Nl", "No", "Pc", "Pd", "Ps",
            "Pe", "Pi", "Pf", "Po", "Sm", "Sc", "Sk", "So", "Zs", "Zl", "Zp", "Cc", "Cf", "Cs",
            "Co", "Cn",
        ]
        .contains(&category)
        {
            return Err(format!("{DATA_PATH}:{}: unknown category {category}", index + 1).into());
        }
        if categories.contains(&category) {
            ranges.push(start..=end);
        }
    }
    ranges.sort_unstable_by_key(|range| *range.start());

    let mut merged: Vec<RangeInclusive<u32>> = Vec::new();
    for range in ranges {
        if let Some(previous) = merged.last_mut()
            && *range.start() <= *previous.end() + 1
        {
            *previous = *previous.start()..=(*previous.end()).max(*range.end());
        } else {
            merged.push(range);
        }
    }
    Ok(merged)
}
