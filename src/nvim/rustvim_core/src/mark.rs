//! Mark position correction against the bytes of a buffer line.

use std::ffi::c_char;
use std::ffi::c_int;
use std::slice;

use crate::mbyte::CodepointProperties;
use crate::mbyte::DisplayOptions;
use crate::mbyte::adjust_position_at_column;
use crate::mbyte::codepoint_properties;
use crate::mbyte::display_options;
use crate::pos::Pos;

/// Adjusts a mark that lies inside a multibyte cluster or past the line end.
/// A position needing correction past the end of the line goes to column zero.
fn adjust_position(
    line: &[u8],
    mark: Pos,
    options: DisplayOptions,
    properties: impl Fn(u32) -> CodepointProperties,
) -> Pos {
    if mark.col <= 0 && mark.col_add <= 1 {
        return mark;
    }

    let column = usize::try_from(mark.col)
        .ok()
        .filter(|&column| column <= line.len())
        .unwrap_or(0);
    adjust_position_at_column(line, mark, column, options, properties)
}

/// Adjusts the byte column and virtual offset in a native mark position.
///
/// # Safety
/// Line must be non-null and readable for len immutable bytes in one allocation.
/// Len must be the nonnegative count before the line terminator. Call on the
/// editor thread while the display settings are stable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_adjust_mark_position(
    line: *const c_char,
    len: c_int,
    mark: Pos,
) -> Pos {
    let len = usize::try_from(len).expect("the buffer line length is nonnegative");
    // SAFETY: The caller supplies the exact readable line bytes.
    let line = unsafe { slice::from_raw_parts(line.cast::<u8>(), len) };
    adjust_position(
        line,
        mark,
        display_options(crate::grid::MAX_SCHAR_SIZE - 1),
        codepoint_properties,
    )
}

#[cfg(test)]
mod tests {
    use super::adjust_position;
    use crate::mbyte::CodepointProperties;
    use crate::mbyte::DisplayOptions;
    use crate::pos::Pos;

    /// Exercises mark-specific columns, virtual offsets, and multibyte recovery.
    #[test]
    fn mark_positions_follow_native_rules() {
        let options = DisplayOptions {
            arabic_ligatures: false,
            emoji: true,
            glyph_capacity: crate::grid::MAX_SCHAR_SIZE - 1,
        };
        let properties = |value| {
            let cells = match value {
                0x09 | 0x754c => 2,
                _ => 1,
            };
            CodepointProperties::new(value, cells)
        };

        for (line, (col, col_add), (expected_col, expected_col_add)) in [
            ("ae\u{301}z".as_bytes(), (3, 0), (1, 0)),
            ("a界".as_bytes(), (2, 1), (1, 0)),
            ("a界".as_bytes(), (6, 1), (0, 1)),
            ("界a".as_bytes(), (7, 1), (0, 0)),
            ("a界".as_bytes(), (4, 1), (4, 1)),
            ("a界".as_bytes(), (2, 2), (1, 2)),
            (b"a\t", (1, 1), (1, 1)),
            ("界".as_bytes(), (0, 1), (0, 1)),
            ("界".as_bytes(), (-1, 1), (-1, 1)),
            (b"", (5, 1), (0, 1)),
            (b"a\xff", (1, 1), (1, 0)),
            (b"a\x80", (1, 1), (1, 1)),
        ] {
            let mark = Pos {
                line_num: 3,
                col,
                col_add,
            };
            let expected = Pos {
                col: expected_col,
                col_add: expected_col_add,
                ..mark
            };
            assert_eq!(
                adjust_position(line, mark, options, properties),
                expected,
                "line {line:x?}, column {col}, virtual offset {col_add}"
            );
        }
    }
}
