//! Neovim's punctuation rules for wrapping and joining lines.

#![forbid(unsafe_code)]

/// Sorted codepoints that cannot start a wrapped line.
const NO_BREAK_BEFORE: &[i32] = &[
    0x0021, // !
    0x0025, // %
    0x0029, // )
    0x002c, // ,
    0x003a, // :
    0x003b, // ;
    0x003e, // >
    0x003f, // ?
    0x005d, // ]
    0x007d, // }
    0x2019, // ’  right single quotation mark
    0x201d, // ”  right double quotation mark
    0x2020, // †  dagger
    0x2021, // ‡  double dagger
    0x2026, // …  horizontal ellipsis
    0x2030, // ‰  per mille sign
    0x2031, // ‱  per the thousand sign
    0x203c, // ‼  double exclamation mark
    0x2047, // ⁇  double question mark
    0x2048, // ⁈  question exclamation mark
    0x2049, // ⁉  exclamation question mark
    0x2103, // ℃  degree celsius
    0x2109, // ℉  degree fahrenheit
    0x3001, // 、 ideographic comma
    0x3002, // 。 ideographic full stop
    0x3009, // 〉 right angle bracket
    0x300b, // 》 right double angle bracket
    0x300d, // 」 right corner bracket
    0x300f, // 』 right white corner bracket
    0x3011, // 】 right black lenticular bracket
    0x3015, // 〕 right tortoise shell bracket
    0x3017, // 〗 right white lenticular bracket
    0x3019, // 〙 right white tortoise shell bracket
    0x301b, // 〛 right white square bracket
    0xff01, // ！ fullwidth exclamation mark
    0xff09, // ） fullwidth right parenthesis
    0xff0c, // ， fullwidth comma
    0xff0e, // ． fullwidth full stop
    0xff1a, // ： fullwidth colon
    0xff1b, // ； fullwidth semicolon
    0xff1f, // ？ fullwidth question mark
    0xff3d, // ］ fullwidth right square bracket
    0xff5d, // ｝ fullwidth right curly bracket
];

/// Sorted codepoints that cannot end a wrapped line.
const NO_BREAK_AFTER: &[i32] = &[
    0x0028, // (
    0x003c, // <
    0x005b, // [
    0x0060, // `
    0x007b, // {
    0x2018, // ‘  left single quotation mark
    0x201c, // “  left double quotation mark
    0x3008, // 〈 left angle bracket
    0x300a, // 《 left double angle bracket
    0x300c, // 「 left corner bracket
    0x300e, // 『 left white corner bracket
    0x3010, // 【 left black lenticular bracket
    0x3014, // 〔 left tortoise shell bracket
    0x3016, // 〖 left white lenticular bracket
    0x3018, // 〘 left white tortoise shell bracket
    0x301a, // 〚 left white square bracket
    0xff08, // （ fullwidth left parenthesis
    0xff3b, // ［ fullwidth left square bracket
    0xff5b, // ｛ fullwidth left curly bracket
];

/// Returns whether this value suppresses an inserted space during a line join.
/// Values outside the punctuation ranges, including non-scalars, return false.
pub const fn suppresses_join_space(value: i32) -> bool {
    matches!(
        value,
        0x2000..=0x206f
            | 0x2e00..=0x2e7f
            | 0x3000..=0x303f
            | 0xff01..=0xff0f
            | 0xff1a..=0xff20
            | 0xff3b..=0xff40
            | 0xff5b..=0xff65
    )
}

/// Returns whether a wrapped line may start with this value.
/// Non-scalars impose no punctuation restriction.
pub fn allows_break_before(value: i32) -> bool {
    NO_BREAK_BEFORE.binary_search(&value).is_err()
}

/// Returns whether a wrapped line may end with this value.
/// Non-scalars impose no punctuation restriction.
pub fn allows_break_after(value: i32) -> bool {
    NO_BREAK_AFTER.binary_search(&value).is_err()
}

/// Returns whether a wrapped line can split between these values.
/// Pairs of em dashes or horizontal ellipses must stay together.
pub fn allows_break_between(first: i32, second: i32) -> bool {
    if first == second && matches!(first, 0x2014 | 0x2026) {
        return false;
    }
    allows_break_after(first) && allows_break_before(second)
}

#[cfg(test)]
mod tests {
    use super::allows_break_between;
    use super::suppresses_join_space;

    /// Each join-space range includes its endpoints and excludes its neighbors.
    #[test]
    fn join_space_ranges_include_both_endpoints() {
        for (first, last) in [
            (0x2000, 0x206f),
            (0x2e00, 0x2e7f),
            (0x3000, 0x303f),
            (0xff01, 0xff0f),
            (0xff1a, 0xff20),
            (0xff3b, 0xff40),
            (0xff5b, 0xff65),
        ] {
            assert!(suppresses_join_space(first));
            assert!(suppresses_join_space(last));
            assert!(!suppresses_join_space(first - 1));
            assert!(!suppresses_join_space(last + 1));
        }
    }

    /// Wrapping keeps opening, closing, and repeated punctuation attached.
    #[test]
    fn wrapping_respects_punctuation_pairs() {
        let text = i32::from(b'a');
        assert!(!allows_break_between(0x300c, text)); // 「a
        assert!(!allows_break_between(text, 0x300d)); // a」
        assert!(allows_break_between(0x300d, text)); // 」a
        assert!(allows_break_between(text, 0x300c)); // a「
        assert!(!allows_break_between(0x2014, 0x2014)); // ——
        assert!(!allows_break_between(0x2026, 0x2026)); // ……
        assert!(allows_break_between(0x2026, text)); // …a
        assert!(allows_break_between(0x2014, text)); // —a
    }
}
