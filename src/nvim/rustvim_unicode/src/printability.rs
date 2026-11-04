//! Neovim's display printability policy and register-only SIMD kernels.

#![forbid(unsafe_code)]

/// Exclusive lower bounds of the eight BMP intervals checked in parallel.
///
/// Signed comparisons preserve the native 16-bit representation. Every interval
/// stays on one side of the signed wrap between U+7FFF and U+8000.
#[cfg(any(
    target_arch = "x86",
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
pub(crate) const LOWER_BOUNDS: [i16; 8] = [
    0x180a,
    0x200a,
    0x2029,
    0x205f,
    0xd7ff_u16 as i16,
    0xfefe_u16 as i16,
    0xfff8_u16 as i16,
    0xfffd_u16 as i16,
];

/// Inclusive upper bounds corresponding to LOWER_BOUNDS.
#[cfg(any(
    target_arch = "x86",
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_feature = "neon")
))]
pub(crate) const UPPER_BOUNDS: [i16; 8] = [
    0x180e,
    0x200f,
    0x202e,
    0x206f,
    0xdfff_u16 as i16,
    0xfeff_u16 as i16,
    0xfffb_u16 as i16,
    0xffff_u16 as i16,
];

/// Applies the native printability ranges without architecture-specific instructions.
///
/// ASCII handling belongs to the caller. Values outside these excluded ranges,
/// including legacy non-Unicode values, retain the native result of true.
pub fn scalar(value: u32) -> bool {
    !matches!(
        value,
        0x070f
            | 0x180b..=0x180e
            | 0x200b..=0x200f
            | 0x202a..=0x202e
            | 0x2060..=0x206f
            | 0xd800..=0xdfff
            | 0xfeff
            | 0xfff9..=0xfffb
            | 0xfffe..=0xffff
    )
}

/// Register-only implementations for x86 CPUs.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub(crate) mod x86 {
    #[cfg(target_arch = "x86")]
    use std::arch::x86 as arch;
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64 as arch;

    use super::LOWER_BOUNDS as LOW;
    use super::UPPER_BOUNDS as HIGH;

    /// Checks the eight BMP intervals with the original SSE2 comparison scheme.
    ///
    /// U+070F is handled separately by the native entrypoint.
    #[target_feature(enable = "sse2")]
    pub(crate) fn sse2(value: u16) -> bool {
        let low = arch::_mm_setr_epi16(
            LOW[0], LOW[1], LOW[2], LOW[3], LOW[4], LOW[5], LOW[6], LOW[7],
        );
        let high = arch::_mm_setr_epi16(
            HIGH[0], HIGH[1], HIGH[2], HIGH[3], HIGH[4], HIGH[5], HIGH[6], HIGH[7],
        );
        let value = arch::_mm_set1_epi16(value as i16);
        arch::_mm_movemask_epi8(arch::_mm_cmpgt_epi16(value, low))
            == arch::_mm_movemask_epi8(arch::_mm_cmpgt_epi16(value, high))
    }

    /// Checks both sets of BMP interval bounds in one AVX2 comparison.
    ///
    /// Matching halves of the byte mask mean no interval contains value.
    /// U+070F is handled separately by the native entrypoint.
    #[target_feature(enable = "avx2")]
    pub(crate) fn avx2(value: u16) -> bool {
        let bounds = arch::_mm256_setr_epi16(
            LOW[0], LOW[1], LOW[2], LOW[3], LOW[4], LOW[5], LOW[6], LOW[7], HIGH[0], HIGH[1],
            HIGH[2], HIGH[3], HIGH[4], HIGH[5], HIGH[6], HIGH[7],
        );
        let value = arch::_mm256_set1_epi16(value as i16);
        let mask = arch::_mm256_movemask_epi8(arch::_mm256_cmpgt_epi16(value, bounds)) as u32;
        (mask as u16) == (mask >> 16) as u16
    }
}

/// Register-only implementation for targets whose baseline includes AArch64 NEON.
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
pub(crate) mod aarch64 {
    use std::arch::aarch64 as arch;

    use super::LOWER_BOUNDS;
    use super::UPPER_BOUNDS;

    /// Constructs eight constant interval bounds in lane order.
    #[inline]
    #[target_feature(enable = "neon")]
    fn bounds(values: [i16; 8]) -> arch::int16x8_t {
        let vector = arch::vdupq_n_s16(values[0]);
        let vector = arch::vsetq_lane_s16::<1>(values[1], vector);
        let vector = arch::vsetq_lane_s16::<2>(values[2], vector);
        let vector = arch::vsetq_lane_s16::<3>(values[3], vector);
        let vector = arch::vsetq_lane_s16::<4>(values[4], vector);
        let vector = arch::vsetq_lane_s16::<5>(values[5], vector);
        let vector = arch::vsetq_lane_s16::<6>(values[6], vector);
        arch::vsetq_lane_s16::<7>(values[7], vector)
    }

    /// Checks the eight BMP intervals using NEON comparisons and a horizontal reduction.
    ///
    /// U+070F is handled separately by the native entrypoint.
    #[target_feature(enable = "neon")]
    pub(crate) fn neon(value: u16) -> bool {
        let value = arch::vdupq_n_s16(value as i16);
        let low = arch::vcgtq_s16(value, bounds(LOWER_BOUNDS));
        let high = arch::vcgtq_s16(value, bounds(UPPER_BOUNDS));
        arch::vmaxvq_u16(arch::veorq_u16(low, high)) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::scalar;

    /// Native exclusions retain their exact endpoints and leave neighboring values printable.
    #[test]
    fn excluded_ranges_have_exact_boundaries() {
        for (first, last) in [
            (0x070f, 0x070f),
            (0x180b, 0x180e),
            (0x200b, 0x200f),
            (0x202a, 0x202e),
            (0x2060, 0x206f),
            (0xd800, 0xdfff),
            (0xfeff, 0xfeff),
            (0xfff9, 0xfffb),
            (0xfffe, 0xffff),
        ] {
            assert!(scalar(first - 1), "before U+{first:04X}");
            assert!(!scalar(first), "U+{first:04X}");
            assert!(!scalar(last), "U+{last:04X}");
            assert!(scalar(last + 1), "after U+{last:04X}");
        }
    }

    /// The low-level predicate leaves ASCII policy to callers and preserves legacy values.
    #[test]
    fn ascii_and_legacy_values_retain_native_results() {
        for value in [0, 0x1f, 0x7f, 0x80, 0x10000, 0x10ffff, 0x110000, u32::MAX] {
            assert!(scalar(value), "{value:#x}");
        }
    }
}
