//! Generates category and grapheme tables from the vendored Unicode 18 data.

#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::fmt::Write;
use std::fs;
use std::ops::RangeInclusive;
use std::path::PathBuf;

/// Vendored Unicode category data, also tracked as a Cargo build input.
const DATA_PATH: &str = "data/18.0.0/DerivedGeneralCategory.txt";

/// Writes generated Unicode tables into Cargo's output directory.
fn main() -> Result<(), Box<dyn Error>> {
    let source = read_unicode_data(DATA_PATH, "# DerivedGeneralCategory-18.0.0.txt")?;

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
        for range in property_ranges(DATA_PATH, &source, categories)? {
            writeln!(generated, "    {:#x}..={:#x},", range.start(), range.end())?;
        }
        writeln!(generated, "];")?;
    }

    let output = env::var_os("OUT_DIR").ok_or("Cargo must set OUT_DIR")?;
    let output = PathBuf::from(output);
    fs::write(output.join("categories.rs"), generated)?;

    let grapheme_path = "data/18.0.0/GraphemeBreakProperty.txt";
    let emoji_path = "data/18.0.0/emoji-data.txt";
    let indic_path = "data/18.0.0/DerivedCoreProperties.txt";
    let graphemes = read_unicode_data(grapheme_path, "# GraphemeBreakProperty-18.0.0.txt")?;
    let emoji = read_unicode_data(emoji_path, "# Version: 18.0.0")?;
    let indic = read_unicode_data(indic_path, "# DerivedCoreProperties-18.0.0.txt")?;

    let mut boundaries = vec!["Other"; 0x110000];
    for (property, variant) in [
        ("CR", "CarriageReturn"),
        ("LF", "LineFeed"),
        ("Control", "Control"),
        ("Extend", "Extend"),
        ("L", "HangulL"),
        ("V", "HangulV"),
        ("T", "HangulT"),
        ("LV", "HangulLv"),
        ("LVT", "HangulLvt"),
        ("Regional_Indicator", "RegionalIndicator"),
        ("SpacingMark", "SpacingMark"),
        ("Prepend", "Prepend"),
        ("ZWJ", "Zwj"),
    ] {
        for range in property_ranges(grapheme_path, &graphemes, &[property])? {
            boundaries[*range.start() as usize..=*range.end() as usize].fill(variant);
        }
    }
    for (property, variant) in [
        ("Extended_Pictographic", "ExtendedPictographic"),
        ("Emoji_Modifier", "Extend"),
    ] {
        for range in property_ranges(emoji_path, &emoji, &[property])? {
            boundaries[*range.start() as usize..=*range.end() as usize].fill(variant);
        }
    }

    let mut indic_roles = vec!["None"; 0x110000];
    for (property, variant) in [
        ("InCB; Linker", "Linker"),
        ("InCB; Consonant", "Consonant"),
        ("InCB; Extend", "Extend"),
    ] {
        for range in property_ranges(indic_path, &indic, &[property])? {
            indic_roles[*range.start() as usize..=*range.end() as usize].fill(variant);
        }
    }

    let mut generated = String::from("// Generated from Unicode 18.0.0; do not edit.\n");
    generated.push_str(&property_table(
        "BOUNDARY",
        "BoundaryClass",
        &boundaries,
        "Other",
    )?);
    generated.push_str(&property_table(
        "INDIC",
        "IndicClass",
        &indic_roles,
        "None",
    )?);
    fs::write(output.join("grapheme_properties.rs"), generated)?;
    Ok(())
}

/// Reads one pinned Unicode input and checks its version and completion marker.
fn read_unicode_data(path: &str, header: &str) -> Result<String, Box<dyn Error>> {
    println!("cargo::rerun-if-changed={path}");
    let source = fs::read_to_string(path)?;
    if !source.lines().any(|line| line == header) {
        return Err(format!("{path}: expected {header}").into());
    }
    if !matches!(source.lines().last(), Some("# EOF" | "#EOF")) {
        return Err(format!("{path}: incomplete Unicode data").into());
    }
    Ok(source)
}

/// Parses selected Unicode properties and merges adjacent or overlapping ranges.
///
/// Input files group ranges by property, so sorting is required before merging.
/// Invalid records and ranges outside the Unicode codepoint space fail the build.
fn property_ranges(
    path: &str,
    source: &str,
    properties: &[&str],
) -> Result<Vec<RangeInclusive<u32>>, Box<dyn Error>> {
    let mut ranges = Vec::new();
    for (index, line) in source.lines().enumerate() {
        let line = line.split_once('#').map_or(line, |(data, _)| data).trim();
        if line.is_empty() {
            continue;
        }
        let (codepoints, property) = line
            .split_once(';')
            .ok_or_else(|| format!("{path}:{}: missing property separator", index + 1))?;
        let codepoints = codepoints.trim();
        let (start, end) = codepoints
            .split_once("..")
            .unwrap_or((codepoints, codepoints));
        let parse = |value: &str| {
            u32::from_str_radix(value, 16).map_err(|error| format!("{path}:{}: {error}", index + 1))
        };
        let (start, end) = (parse(start)?, parse(end)?);
        if start > end || end > 0x10ffff {
            return Err(format!("{path}:{}: invalid codepoint range", index + 1).into());
        }
        if properties.contains(&property.trim()) {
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

/// Emits non-default runs as a typed table consumed by the safe property lookup.
fn property_table(
    name: &str,
    enum_name: &str,
    values: &[&str],
    default: &str,
) -> Result<String, Box<dyn Error>> {
    let mut generated = format!(
        "/// Generated Unicode 18.0.0 {enum_name} ranges.\npub(super) static {name}: &[PropertyRange<{enum_name}>] = &[\n"
    );
    let mut start = 0;
    for group in values.chunk_by(|first, second| first == second) {
        let end = start + group.len() - 1;
        let value = group[0];
        if value != default {
            writeln!(
                generated,
                "    PropertyRange {{ codepoints: {start:#x}..={end:#x}, value: {enum_name}::{value} }},"
            )?;
        }
        start = end + 1;
    }
    writeln!(generated, "];")?;
    Ok(generated)
}
