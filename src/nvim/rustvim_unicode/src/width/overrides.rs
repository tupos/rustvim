//! Validated, owned ranges supplied by Neovim's setcellwidths() function.

#![forbid(unsafe_code)]

use std::ops::RangeInclusive;

use super::WidthOverride;

/// Invalid range endpoints or overlapping user width overrides.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum WidthOverridesError {
    /// Overrides cannot change the width of ASCII values.
    #[error("cell width range starts below U+0080: {start:#x}")]
    Ascii {
        /// Rejected inclusive lower endpoint.
        start: u64,
    },
    /// An inclusive range must contain at least one value.
    #[error("empty cell width range: {start:#x}..={end:#x}")]
    Empty {
        /// Rejected inclusive lower endpoint.
        start: u64,
        /// Rejected inclusive upper endpoint.
        end: u64,
    },
    /// Sorted ranges must not share any value, including an endpoint.
    #[error("cell width ranges overlap at range starting {start:#x}")]
    Overlap {
        /// Start of the later range in sorted order.
        start: u64,
    },
}

/// One inclusive non-ASCII range with a one- or two-cell user width.
///
/// Endpoints are integer values rather than char: setcellwidths() accepts legacy
/// values and ranges beyond Unicode, which getcellwidths() must retain unchanged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WidthRange {
    /// Inclusive endpoints, validated by the constructor.
    range: RangeInclusive<u64>,
    /// Positive width selected for every value in the range.
    width: WidthOverride,
}

impl WidthRange {
    /// Validates inclusive endpoints without restricting them to Unicode scalars.
    pub fn new(
        range: RangeInclusive<u64>,
        width: WidthOverride,
    ) -> Result<Self, WidthOverridesError> {
        let start = *range.start();
        let end = *range.end();
        if start < 0x80 {
            return Err(WidthOverridesError::Ascii { start });
        }
        if range.is_empty() {
            return Err(WidthOverridesError::Empty { start, end });
        }
        Ok(Self { range, width })
    }

    /// Borrows the original inclusive endpoints without narrowing their values.
    pub fn range(&self) -> &RangeInclusive<u64> {
        &self.range
    }

    /// Returns the width selected for this range.
    pub const fn width(&self) -> WidthOverride {
        self.width
    }
}

/// Sorted, nonoverlapping user width overrides with owned Rust storage.
///
/// Construction validates the complete replacement before callers can install
/// it. An empty default value represents setcellwidths([]). This type does not
/// access editor settings or manage publication and rollback of a replacement.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct WidthOverrides {
    /// Validated ranges in ascending endpoint order.
    ranges: Vec<WidthRange>,
}

impl TryFrom<Vec<WidthRange>> for WidthOverrides {
    type Error = WidthOverridesError;

    /// Sorts a complete replacement and rejects the first overlapping range.
    fn try_from(mut ranges: Vec<WidthRange>) -> Result<Self, Self::Error> {
        ranges.sort_unstable_by_key(|entry| *entry.range.start());
        for pair in ranges.windows(2) {
            if pair[1].range.start() <= pair[0].range.end() {
                return Err(WidthOverridesError::Overlap {
                    start: *pair[1].range.start(),
                });
            }
        }
        Ok(Self { ranges })
    }
}

impl WidthOverrides {
    /// Borrows the sorted ranges for getcellwidths() and native conversion.
    pub fn ranges(&self) -> &[WidthRange] {
        &self.ranges
    }

    /// Finds a decoded value's override with the native early exit and binary search.
    ///
    /// Missing values return None so the caller can apply the Unicode width policy.
    pub fn lookup(&self, value: u32) -> Option<WidthOverride> {
        let value = u64::from(value);
        if self
            .ranges
            .first()
            .is_none_or(|entry| value < *entry.range.start())
        {
            return None;
        }
        let index = self
            .ranges
            .partition_point(|entry| *entry.range.end() < value);
        self.ranges
            .get(index)
            .filter(|entry| *entry.range.start() <= value)
            .map(|entry| entry.width)
    }
}

/// Checks endpoint validation, native range ordering, and exact lookup coverage.
#[cfg(test)]
mod tests {
    use super::WidthOverrides;
    use super::WidthOverridesError;
    use super::WidthRange;
    use crate::width::WidthOverride::*;

    /// Constructs a valid fixture while retaining constructor checks.
    fn range(bounds: std::ops::RangeInclusive<u64>, width: super::WidthOverride) -> WidthRange {
        WidthRange::new(bounds, width).unwrap()
    }

    /// ASCII is rejected before checking the order of the endpoints.
    #[test]
    fn range_validation_preserves_native_precedence() {
        for start in [0, 0x20, 0x7f] {
            assert_eq!(
                WidthRange::new(start..=0, Double),
                Err(WidthOverridesError::Ascii { start }),
            );
        }
        assert_eq!(
            WidthRange::new(std::ops::RangeInclusive::new(0x81, 0x80), Single),
            Err(WidthOverridesError::Empty {
                start: 0x81,
                end: 0x80,
            }),
        );
        let entry = range(0x80..=0x80, Single);
        assert_eq!(entry.range(), &(0x80..=0x80));
        assert_eq!(entry.width(), Single);
    }

    /// An empty replacement has no overrides for ASCII, Unicode, or legacy values.
    #[test]
    fn empty_table_has_no_matching_values() {
        for table in [
            WidthOverrides::default(),
            WidthOverrides::try_from(Vec::new()).unwrap(),
        ] {
            assert!(table.ranges().is_empty());
            for value in [0, 0x7f, 0x80, 0x301, 0x10ffff, 0x110000, u32::MAX] {
                assert_eq!(table.lookup(value), None, "{value:#x}");
            }
        }
    }

    /// Unsorted input becomes the same sorted ranges returned by getcellwidths().
    #[test]
    fn construction_sorts_without_changing_range_widths() {
        let table = WidthOverrides::try_from(vec![
            range(0x1337..=0x1339, Double),
            range(9999..=10000, Single),
            range(0x1330..=0x1330, Double),
        ])
        .unwrap();
        assert_eq!(
            table.ranges(),
            [
                range(0x1330..=0x1330, Double),
                range(0x1337..=0x1339, Double),
                range(9999..=10000, Single),
            ],
        );
    }

    /// Lookup includes both endpoints and leaves gaps and neighboring values unmatched.
    #[test]
    fn lookup_preserves_inclusive_endpoints_and_gaps() {
        let table = WidthOverrides::try_from(vec![
            range(0x1330..=0x1330, Double),
            range(0x1337..=0x1339, Double),
            range(9999..=10000, Single),
        ])
        .unwrap();
        for (value, expected) in [
            (0x7f, None),
            (0x132f, None),
            (0x1330, Some(Double)),
            (0x1331, None),
            (0x1336, None),
            (0x1337, Some(Double)),
            (0x1338, Some(Double)),
            (0x1339, Some(Double)),
            (0x133a, None),
            (9998, None),
            (9999, Some(Single)),
            (10000, Some(Single)),
            (10001, None),
        ] {
            assert_eq!(table.lookup(value), expected, "{value:#x}");
        }
    }

    /// Adjacent intervals are valid, but a shared endpoint, nesting, or duplication is not.
    #[test]
    fn construction_rejects_inclusive_overlaps() {
        let adjacent =
            WidthOverrides::try_from(vec![range(0x80..=0x81, Single), range(0x82..=0x83, Double)])
                .unwrap();
        assert_eq!(adjacent.lookup(0x81), Some(Single));
        assert_eq!(adjacent.lookup(0x82), Some(Double));

        for (first, second, start) in [
            (0x111..=0x122, 0x115..=0x116, 0x115),
            (0x122..=0x123, 0x111..=0x122, 0x122),
            (0x111..=0x122, 0x111..=0x122, 0x111),
        ] {
            assert_eq!(
                WidthOverrides::try_from(vec![range(first, Single), range(second, Double)]),
                Err(WidthOverridesError::Overlap { start }),
            );
        }
    }

    /// Stored endpoints remain intact even when they exceed every decoded character value.
    #[test]
    fn legacy_and_large_endpoints_are_not_clamped_to_unicode() {
        let last = i64::MAX as u64;
        let table = WidthOverrides::try_from(vec![
            range(0xd800..=0xdfff, Single),
            range(0x110000..=0x7fffffff, Double),
            range(0x1_0000_0000..=last, Single),
        ])
        .unwrap();
        assert_eq!(table.lookup(0xd800), Some(Single));
        assert_eq!(table.lookup(0x10ffff), None);
        assert_eq!(table.lookup(0x110000), Some(Double));
        assert_eq!(table.lookup(0x7fffffff), Some(Double));
        assert_eq!(table.lookup(u32::MAX), None);
        assert_eq!(table.ranges()[2].range(), &(0x1_0000_0000..=last));
    }

    /// Binary search agrees with a linear membership oracle across many ranges and gaps.
    #[test]
    fn lookup_matches_linear_membership() {
        let table = WidthOverrides::try_from(
            (0..128)
                .rev()
                .map(|index| {
                    let start = 0x80 + index * 0x101;
                    let width = if index % 2 == 0 { Single } else { Double };
                    range(start..=start + index % 17, width)
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        for value in 0..=0xffff {
            let expected = table
                .ranges()
                .iter()
                .find(|entry| entry.range().contains(&u64::from(value)))
                .map(WidthRange::width);
            assert_eq!(table.lookup(value), expected, "{value:#x}");
        }
    }
}
