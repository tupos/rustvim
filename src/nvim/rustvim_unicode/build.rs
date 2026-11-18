//! Generates Unicode property and Neovim word-class tables from vendored data.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::env;
use std::error::Error;
use std::fmt::Write;
use std::fs;
use std::hash::Hash;
use std::ops::RangeInclusive;
use std::path::PathBuf;

/// Vendored Unicode category data, also tracked as a Cargo build input.
const DATA_PATH: &str = "data/18.0.0/DerivedGeneralCategory.txt";

/// Number of entries in each deduplicated Unicode block.
const BLOCK_SIZE: usize = 256;

/// Complete Unicode codepoint space, including surrogate codepoints.
const CODEPOINT_COUNT: usize = 0x110000;

/// Writes generated Unicode tables into Cargo's output directory.
fn main() -> Result<(), Box<dyn Error>> {
    let source = read_unicode_data(DATA_PATH, "# DerivedGeneralCategory-18.0.0.txt")?;

    // More specific mark groups override the broader alphanumeric group.
    let mut categories = vec!["Other"; CODEPOINT_COUNT];
    for (group, names) in [
        ("Unassigned", &["Cn"][..]),
        (
            "Alphanumeric",
            &[
                "Lu", "Ll", "Lt", "Lm", "Lo", "Mn", "Mc", "Me", "Nd", "Nl", "No",
            ][..],
        ),
        ("LegacyComposing", &["Mn", "Me"][..]),
    ] {
        for range in property_ranges(DATA_PATH, &source, names)? {
            categories[*range.start() as usize..=*range.end() as usize].fill(group);
        }
    }
    let mut generated = String::from("// Generated from Unicode 18.0.0; do not edit.\n");
    generated.push_str(&block_table(
        "CATEGORIES",
        "CategoryGroup",
        &categories,
        |group| format!("CategoryGroup::{group}"),
    )?);

    let output = env::var_os("OUT_DIR").ok_or("Cargo must set OUT_DIR")?;
    let output = PathBuf::from(output);
    fs::write(output.join("categories.rs"), generated)?;

    let grapheme_path = "data/18.0.0/GraphemeBreakProperty.txt";
    let emoji_path = "data/18.0.0/emoji-data.txt";
    let indic_path = "data/18.0.0/DerivedCoreProperties.txt";
    let graphemes = read_unicode_data(grapheme_path, "# GraphemeBreakProperty-18.0.0.txt")?;
    let emoji = read_unicode_data(emoji_path, "# Version: 18.0.0")?;
    let indic = read_unicode_data(indic_path, "# DerivedCoreProperties-18.0.0.txt")?;

    let mut boundaries = vec!["Other"; CODEPOINT_COUNT];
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

    let mut indic_roles = vec!["None"; CODEPOINT_COUNT];
    for (property, variant) in [
        ("InCB; Linker", "Linker"),
        ("InCB; Consonant", "Consonant"),
        ("InCB; Extend", "Extend"),
    ] {
        for range in property_ranges(indic_path, &indic, &[property])? {
            indic_roles[*range.start() as usize..=*range.end() as usize].fill(variant);
        }
    }

    // Match the native provider: unassigned scalars always have default properties.
    for range in property_ranges(DATA_PATH, &source, &["Cn"])? {
        let range = *range.start() as usize..=*range.end() as usize;
        boundaries[range.clone()].fill("Other");
        indic_roles[range].fill("None");
    }
    let properties: Vec<_> = boundaries.into_iter().zip(indic_roles).collect();
    let mut generated = String::from("// Generated from Unicode 18.0.0; do not edit.\n");
    generated.push_str(&block_table(
        "GRAPHEME_PROPERTIES",
        "Properties",
        &properties,
        |(boundary, indic)| {
            format!(
                "Properties {{ boundary: BoundaryClass::{boundary}, indic: IndicClass::{indic} }}"
            )
        },
    )?);
    fs::write(output.join("grapheme_properties.rs"), generated)?;

    let word_path = "data/word_classes.txt";
    let words = read_unicode_data(word_path, "# Neovim word classes")?;
    let mut classes = vec!["Word"; CODEPOINT_COUNT];
    for group in [
        "Blank",
        "Punctuation",
        "Superscript",
        "Subscript",
        "Braille",
        "Hiragana",
        "Katakana",
        "Ideograph",
        "Hangul",
    ] {
        for range in property_ranges(word_path, &words, &[group])? {
            classes[*range.start() as usize..=*range.end() as usize].fill(group);
        }
    }
    for (class, (boundary, _)) in classes.iter_mut().zip(&properties) {
        if matches!(*boundary, "ExtendedPictographic" | "RegionalIndicator") {
            *class = "Emoji";
        }
    }
    let generated = block_table("WORD_CLASSES", "WordClass", &classes, |group| {
        format!("WordClass::{group}")
    })?;
    fs::write(output.join("word_classes.rs"), generated)?;
    fs::write(output.join("widths.rs"), width_table(&source)?)?;
    fs::write(output.join("case_folding.rs"), case_folding_table()?)?;
    fs::write(output.join("simple_case.rs"), simple_case_tables()?)?;
    Ok(())
}

/// Generates intrinsic widths and ambiguity flags using the native Unicode rules.
///
/// Category defaults precede East Asian Width overrides. Nonspacing marks and
/// compatibility exceptions follow those overrides; unassigned codepoints retain
/// the native default record regardless of their East Asian Width property.
fn width_table(categories: &str) -> Result<String, Box<dyn Error>> {
    let path = "data/18.0.0/EastAsianWidth.txt";
    let source = read_unicode_data(path, "# EastAsianWidth-18.0.0.txt")?;
    let mut widths = vec![("Single", false); CODEPOINT_COUNT];
    for range in property_ranges(
        DATA_PATH,
        categories,
        &["Mn", "Mc", "Me", "Zl", "Zp", "Cc", "Cf", "Cs"],
    )? {
        widths[*range.start() as usize..=*range.end() as usize].fill(("Zero", false));
    }
    for (property, width, ambiguous) in [
        ("W", "Double", false),
        ("F", "Double", false),
        ("Na", "Single", false),
        ("H", "Single", false),
        ("A", "Single", true),
    ] {
        for range in property_ranges(path, &source, &[property])? {
            widths[*range.start() as usize..=*range.end() as usize].fill((width, ambiguous));
        }
    }
    for range in property_ranges(DATA_PATH, categories, &["Mn"])? {
        for value in &mut widths[*range.start() as usize..=*range.end() as usize] {
            value.0 = "Zero";
        }
    }
    // Soft hyphen occupies a cell; line and paragraph separators have zero width.
    widths[0x00ad].0 = "Single";
    widths[0x2028].0 = "Zero";
    widths[0x2029].0 = "Zero";
    for range in property_ranges(DATA_PATH, categories, &["Cn"])? {
        widths[*range.start() as usize..=*range.end() as usize].fill(("Single", false));
    }
    block_table(
        "WIDTHS",
        "WidthProperties",
        &widths,
        |(width, ambiguous)| {
            format!("WidthProperties {{ width: CellWidth::{width}, ambiguous: {ambiguous} }}")
        },
    )
}

/// Generates offsets for full case folds that produce exactly one codepoint.
///
/// Common and full mappings define the native fold. Simple-only and Turkic
/// mappings are excluded; expanding full folds retain their original value.
/// Zero offsets let unchanged blocks share storage across the Unicode space.
fn case_folding_table() -> Result<String, Box<dyn Error>> {
    let path = "data/18.0.0/CaseFolding.txt";
    let source = read_unicode_data(path, "# CaseFolding-18.0.0.txt")?;
    let mut offsets = vec![0_i32; CODEPOINT_COUNT];
    for (index, line) in source.lines().enumerate() {
        let line = line.split_once('#').map_or(line, |(data, _)| data).trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<_> = line.split(';').map(str::trim).collect();
        let [codepoint, status, mapping, ""] = fields.as_slice() else {
            return Err(format!("{path}:{}: invalid case-folding record", index + 1).into());
        };
        let parse = |value| parse_case_scalar(path, index + 1, value);
        let character = parse(codepoint)?;
        let mapping = mapping
            .split_whitespace()
            .map(parse)
            .collect::<Result<Vec<_>, _>>()?;
        if mapping.is_empty() || (*status != "F" && mapping.len() != 1) {
            return Err(format!("{path}:{}: invalid folding result length", index + 1).into());
        }
        match *status {
            "C" | "F" => {
                if let [target] = mapping.as_slice() {
                    offsets[character as usize] =
                        i32::try_from(u32::from(*target))? - i32::try_from(u32::from(character))?;
                }
            }
            "S" | "T" => {}
            _ => return Err(format!("{path}:{}: invalid folding status", index + 1).into()),
        }
    }
    block_table("CASE_FOLD_DELTAS", "i32", &offsets, ToString::to_string)
}

/// Generates the simple uppercase and lowercase offsets from UnicodeData.txt.
///
/// Missing mappings have a zero offset. The uppercase table preserves utf8proc's
/// explicit sharp S mapping, which the Unicode data leaves empty.
fn simple_case_tables() -> Result<String, Box<dyn Error>> {
    let path = "data/18.0.0/UnicodeData.txt";
    println!("cargo::rerun-if-changed={path}");
    let source = fs::read_to_string(path)?;
    // UnicodeData.txt ends with the last private-use record rather than an EOF comment.
    if !source
        .lines()
        .last()
        .is_some_and(|line| line.starts_with("10FFFD;"))
    {
        return Err(format!("{path}: incomplete table data").into());
    }

    let mut uppercase = vec![0_i32; CODEPOINT_COUNT];
    let mut lowercase = vec![0_i32; CODEPOINT_COUNT];
    for (line, record) in (1..).zip(source.lines()) {
        let fields: Vec<_> = record.split(';').collect();
        if fields.len() != 15 {
            return Err(format!("{path}:{line}: expected 15 UnicodeData fields").into());
        }
        // Fields 12 and 13 hold the simple case mappings (zero-based).
        let (upper, lower) = (fields[12], fields[13]);
        if upper.is_empty() && lower.is_empty() {
            continue;
        }
        let character = parse_case_scalar(path, line, fields[0])?;
        for (mapping, offsets) in [(upper, &mut uppercase), (lower, &mut lowercase)] {
            if !mapping.is_empty() {
                let target = parse_case_scalar(path, line, mapping)?;
                offsets[character as usize] = target as i32 - character as i32;
            }
        }
    }
    uppercase['ß' as usize] = 'ẞ' as i32 - 'ß' as i32;

    let mut generated = block_table("UPPERCASE_DELTAS", "i32", &uppercase, ToString::to_string)?;
    generated.push_str(&block_table(
        "LOWERCASE_DELTAS",
        "i32",
        &lowercase,
        ToString::to_string,
    )?);
    Ok(generated)
}

/// Parses a codepoint used as the source or target of a case mapping.
fn parse_case_scalar(path: &str, line: usize, hex: &str) -> Result<char, Box<dyn Error>> {
    let value = u32::from_str_radix(hex, 16).map_err(|error| format!("{path}:{line}: {error}"))?;
    char::from_u32(value)
        .ok_or_else(|| format!("{path}:{line}: invalid Unicode scalar {value:#x}").into())
}

/// Reads a table input and checks its identifying header and completion marker.
fn read_unicode_data(path: &str, header: &str) -> Result<String, Box<dyn Error>> {
    println!("cargo::rerun-if-changed={path}");
    let source = fs::read_to_string(path)?;
    if !source.lines().any(|line| line == header) {
        return Err(format!("{path}: expected {header}").into());
    }
    if !matches!(source.lines().last(), Some("# EOF" | "#EOF")) {
        return Err(format!("{path}: incomplete table data").into());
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

/// Emits a two-level table with deterministic, deduplicated 256-codepoint blocks.
///
/// Block IDs follow first occurrence in codepoint order. Value constants keep
/// generated source compact without adding another indirection to the lookup.
fn block_table<T: Eq + Hash>(
    name: &str,
    type_name: &str,
    values: &[T],
    render: impl Fn(&T) -> String,
) -> Result<String, Box<dyn Error>> {
    if values.len() != CODEPOINT_COUNT {
        return Err(format!("{name}: incomplete Unicode table").into());
    }

    let mut block_ids = HashMap::new();
    let mut blocks = Vec::new();
    let mut indices = Vec::new();
    for block in values.as_chunks::<BLOCK_SIZE>().0 {
        let next = u16::try_from(blocks.len())?;
        let id = *block_ids.entry(block).or_insert_with(|| {
            blocks.push(block);
            next
        });
        indices.push(id);
    }

    let mut generated = String::new();
    let mut value_ids = HashMap::new();
    for &block in &blocks {
        for value in block {
            let next = value_ids.len();
            if let std::collections::hash_map::Entry::Vacant(entry) = value_ids.entry(value) {
                entry.insert(next);
                writeln!(generated, "/// Generated Unicode property value.")?;
                writeln!(
                    generated,
                    "const {name}_{next}: {type_name} = {};",
                    render(value)
                )?;
            }
        }
    }
    writeln!(
        generated,
        "/// Generated Unicode 18.0.0 deduplicated blocks."
    )?;
    writeln!(
        generated,
        "pub(super) static {name}: BlockTable<{type_name}> = BlockTable {{"
    )?;
    writeln!(generated, "    indices: &[")?;
    for row in indices.chunks(16) {
        for id in row {
            write!(generated, "{id}, ")?;
        }
        writeln!(generated)?;
    }
    writeln!(generated, "    ],\n    blocks: &[")?;
    for block in blocks {
        write!(generated, "        [")?;
        for value in block {
            write!(generated, "{name}_{}, ", value_ids[value])?;
        }
        writeln!(generated, "],")?;
    }
    writeln!(generated, "    ],\n}};")?;
    Ok(generated)
}
