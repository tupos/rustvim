//! Buffer management and recovery for system encoding conversions.

#![forbid(unsafe_code)]

/// Reason an iconv call stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(in crate::mbyte) enum StepError {
    /// The converter needs more output space.
    #[error("iconv output buffer is full")]
    OutputFull,
    /// The final input sequence is incomplete.
    #[error("incomplete input sequence")]
    Incomplete,
    /// Input is malformed or cannot be represented in the destination.
    #[error("invalid or unrepresentable input sequence")]
    Invalid,
    /// The system converter reported another error.
    #[error("system encoding conversion failed")]
    Other,
}

/// Progress from one call to the system converter, including a partial write.
pub(in crate::mbyte) struct Step {
    /// Input bytes consumed.
    pub(in crate::mbyte) consumed: usize,
    /// Output bytes written.
    pub(in crate::mbyte) written: usize,
    /// Whether the converter finished the supplied input.
    pub(in crate::mbyte) status: Result<(), StepError>,
}

/// Editor recovery for an unconvertible sequence.
pub(in crate::mbyte) struct Replacement {
    /// Input bytes to skip.
    pub(in crate::mbyte) skip: usize,
    /// Whether the replacement occupies two cells.
    pub(in crate::mbyte) double_width: bool,
}

/// Converted bytes and an optional incomplete input tail.
pub(in crate::mbyte) struct Converted {
    /// Counted output, which can contain NUL bytes.
    pub(in crate::mbyte) bytes: Vec<u8>,
    /// Number of bytes to retain for the next call.
    pub(in crate::mbyte) unconverted: Option<usize>,
}

/// Runs the converter until it finishes or needs more input from the caller.
///
/// The callback reuses the same native descriptor across attempts. Recovery
/// receives the failing input's byte offset and the remaining byte count.
pub(in crate::mbyte) fn convert(
    input: &[u8],
    strict: bool,
    report_unconverted: bool,
    mut step: impl FnMut(&[u8], &mut [u8]) -> Step,
    mut replacement: impl FnMut(usize, usize) -> Replacement,
) -> Option<Converted> {
    let mut output = Vec::new();
    grow_output(&mut output, input.len())?;
    let mut consumed = 0;
    let mut written = 0;
    let unconverted = loop {
        let remaining = &input[consumed..];
        // Reserve two bytes for a width-preserving replacement.
        if output.len() - written < 2 {
            grow_output(&mut output, remaining.len())?;
        }
        let end = output.len() - 2;
        let result = step(remaining, &mut output[written..end]);
        consumed += result.consumed;
        written += result.written;
        let left = input.len() - consumed;
        match result.status {
            Ok(()) => break None,
            Err(StepError::OutputFull) => grow_output(&mut output, left)?,
            Err(StepError::Incomplete) if !strict && report_unconverted => break Some(left),
            Err(StepError::Invalid | StepError::Incomplete) if !strict && left != 0 => {
                let fallback = replacement(consumed, left);
                let width = 1 + usize::from(fallback.double_width);
                output[written..written + width].fill(b'?');
                written += width;
                // A rejected byte must make progress, even at a raw NUL.
                consumed += fallback.skip.clamp(1, left);
            }
            Err(_) => return None,
        }
    };
    output.truncate(written);
    Some(Converted {
        bytes: output,
        unconverted,
    })
}

/// Extends the output by the native growth increment for the unread input.
fn grow_output(output: &mut Vec<u8>, remaining: usize) -> Option<()> {
    let extra = remaining.checked_mul(2)?.checked_add(40)?;
    output.try_reserve_exact(extra).ok()?;
    output.resize(output.len() + extra, 0);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::Step;
    use super::StepError;
    use super::convert;

    /// A retry retains output and reports an incomplete sequence as a tail.
    #[test]
    fn preserves_output_when_retrying_with_more_space() {
        let converted = convert(
            b"ab",
            false,
            true,
            |input, output| match input {
                b"ab" => {
                    assert_eq!(output.len(), 42);
                    output[0] = b'x';
                    Step {
                        consumed: 1,
                        written: 1,
                        status: Err(StepError::OutputFull),
                    }
                }
                b"b" => {
                    assert!(output.len() > 42);
                    Step {
                        consumed: 0,
                        written: 0,
                        status: Err(StepError::Incomplete),
                    }
                }
                _ => panic!("unexpected input"),
            },
            |_, _| panic!("incomplete tail should be returned"),
        )
        .unwrap();
        assert_eq!(converted.bytes, b"x");
        assert_eq!(converted.unconverted, Some(1));
    }
}
