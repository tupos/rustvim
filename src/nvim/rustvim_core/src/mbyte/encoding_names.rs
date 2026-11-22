//! Neovim's encoding names and compatibility spellings.

#![forbid(unsafe_code)]

use std::borrow::Cow;

use EncodingKind::*;

/// Encodings distinguished by the editor's conversion paths.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EncodingKind {
    /// A generic single-byte encoding.
    SingleByte,
    /// An encoding with double-byte characters.
    DoubleByte,
    /// ISO 8859-1.
    Latin1,
    /// ISO 8859-15.
    Latin9,
    /// Mac Roman.
    MacRoman,
    /// UTF-8.
    Utf8,
    /// Big-endian UCS-2.
    Ucs2Be,
    /// Little-endian UCS-2.
    Ucs2Le,
    /// Big-endian UTF-16.
    Utf16Be,
    /// Little-endian UTF-16.
    Utf16Le,
    /// Big-endian UCS-4.
    Ucs4Be,
    /// Little-endian UCS-4.
    Ucs4Le,
}

/// Canonical names in completion order.
pub(crate) const NAMES: &[&str] = &[
    "latin1",
    "iso-8859-2",
    "iso-8859-3",
    "iso-8859-4",
    "iso-8859-5",
    "iso-8859-6",
    "iso-8859-7",
    "iso-8859-8",
    "iso-8859-9",
    "iso-8859-10",
    "iso-8859-11",
    "iso-8859-13",
    "iso-8859-14",
    "iso-8859-15",
    "koi8-r",
    "koi8-u",
    "utf-8",
    "ucs-2",
    "ucs-2le",
    "utf-16",
    "utf-16be",
    "utf-16le",
    "ucs-4",
    "ucs-4le",
    "debug",
    "euc-jp",
    "sjis",
    "euc-kr",
    "euc-cn",
    "euc-tw",
    "big5",
    "cp437",
    "cp737",
    "cp775",
    "cp850",
    "cp852",
    "cp855",
    "cp857",
    "cp860",
    "cp861",
    "cp862",
    "cp863",
    "cp865",
    "cp866",
    "cp869",
    "cp874",
    "cp932",
    "cp936",
    "cp949",
    "cp950",
    "cp1250",
    "cp1251",
    "cp1253",
    "cp1254",
    "cp1255",
    "cp1256",
    "cp1257",
    "cp1258",
    "macroman",
    "hp-roman8",
];

/// Finds an exact spelling in the canonical list.
fn canonical(name: &str) -> Option<&'static str> {
    NAMES.iter().copied().find(|&spelling| spelling == name)
}

/// Resolves an alias after trying the canonical names.
/// Duplicate alias spellings use the first mapping from the native table.
fn alias(name: &str) -> Option<&'static str> {
    Some(match name {
        "ansi" | "iso-8859-1" | "iso-8859" => "latin1",
        "latin2" => "iso-8859-2",
        "latin3" => "iso-8859-3",
        "latin4" => "iso-8859-4",
        "cyrillic" => "iso-8859-5",
        "arabic" => "iso-8859-6",
        "greek" => "iso-8859-7",
        "hebrew" => "iso-8859-8",
        "latin5" | "turkish" => "iso-8859-9",
        "latin6" | "nordic" => "iso-8859-10",
        "thai" => "iso-8859-11",
        "latin7" => "iso-8859-13",
        "latin8" => "iso-8859-14",
        "latin9" => "iso-8859-15",
        "utf8" => "utf-8",
        "unicode" | "ucs2" | "ucs2be" | "ucs-2be" => "ucs-2",
        "ucs2le" => "ucs-2le",
        "utf16" => "utf-16",
        "utf16be" => "utf-16be",
        "utf16le" => "utf-16le",
        "ucs4" | "ucs4be" | "ucs-4be" | "utf32" | "utf-32" | "utf32be" | "utf-32be" => "ucs-4",
        "ucs4le" | "utf32le" | "utf-32le" => "ucs-4le",
        "932" => "cp932",
        "949" => "cp949",
        "936" | "gbk" => "cp936",
        "950" => "cp950",
        "eucjp" | "unix-jis" | "ujis" | "japan" => "euc-jp",
        "shift-jis" | "pck" => "sjis",
        "euckr" | "5601" | "korea" => "euc-kr",
        "euccn" | "gb2312" | "prc" | "zh-cn" | "chinese" => "euc-cn",
        "euctw" | "zh-tw" | "taiwan" => "euc-tw",
        "mac" | "mac-roman" => "macroman",
        _ => return None,
    })
}

/// Finds the conversion class of a canonical name or a recognized prefix.
pub(crate) fn kind(name: &str) -> Option<EncodingKind> {
    Some(match name {
        "latin1" => Latin1,
        "iso-8859-15" => Latin9,
        "utf-8" => Utf8,
        "ucs-2" => Ucs2Be,
        "ucs-2le" => Ucs2Le,
        "utf-16" | "utf-16be" => Utf16Be,
        "utf-16le" => Utf16Le,
        "ucs-4" => Ucs4Be,
        "ucs-4le" => Ucs4Le,
        "debug" | "euc-jp" | "sjis" | "euc-kr" | "euc-cn" | "euc-tw" | "big5" | "cp932"
        | "cp936" | "cp949" | "cp950" => DoubleByte,
        "macroman" => MacRoman,
        _ => return prefix_kind(name).or_else(|| canonical(name).map(|_| SingleByte)),
    })
}

/// Looks for a format hint in a Vim-specific or ISO 8859 prefix.
pub(crate) fn prefix_kind(name: &str) -> Option<EncodingKind> {
    if name.starts_with("2byte-") {
        Some(DoubleByte)
    } else if name.starts_with("8bit-") || name.starts_with("iso-8859-") {
        Some(SingleByte)
    } else {
        None
    }
}

/// Strips a single Vim-specific encoding prefix.
pub(crate) fn skip_prefix(name: &str) -> &str {
    name.strip_prefix("2byte-")
        .or_else(|| name.strip_prefix("8bit-"))
        .unwrap_or(name)
}

/// Applies the ASCII case and separator rules to an encoding name.
fn normalize_ascii(name: &str) -> Cow<'_, str> {
    if name
        .bytes()
        .any(|byte| byte.is_ascii_uppercase() || byte == b'_')
    {
        Cow::Owned(
            name.chars()
                .map(|character| match character {
                    '_' => '-',
                    character => character.to_ascii_lowercase(),
                })
                .collect(),
        )
    } else {
        Cow::Borrowed(name)
    }
}

/// Extracts the ASCII codeset spelling from a UTF-8 locale name.
/// A bare EUC codeset uses the locale territory, as in `ja_JP.EUC`.
pub(crate) fn locale_codeset(
    locale: &str,
    max_len: usize,
    is_locale_alnum: impl Fn(u8) -> bool,
) -> Cow<'_, str> {
    let (language, codeset) = locale.split_once('.').unwrap_or(("", locale));
    if let [.., b'_', left, right] = language.as_bytes()
        && let Some((prefix, suffix)) = codeset.split_at_checked(3)
        && prefix.eq_ignore_ascii_case("euc")
        && suffix
            .bytes()
            .next()
            .is_none_or(|byte| byte != b'-' && !is_locale_alnum(byte))
    {
        let mut regional = String::from("euc-");
        regional.extend(
            [*left, *right]
                .into_iter()
                .take_while(u8::is_ascii_alphanumeric)
                .map(|byte| char::from(byte.to_ascii_lowercase())),
        );
        regional.truncate(max_len);
        return Cow::Owned(regional);
    }

    let len = codeset
        .bytes()
        .take(max_len)
        .take_while(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        .count();
    normalize_ascii(&codeset[..len])
}

/// Rewrites legacy code page, ISO 8859, and Latin spellings.
fn rewrite_spelling(name: &str) -> Option<String> {
    if let Some(suffix) = name.strip_prefix("microsoft-cp") {
        return Some(format!("cp{suffix}"));
    }
    if let Some(suffix) = name.strip_prefix("iso8859") {
        let separator = if suffix.starts_with(|character: char| character.is_ascii_digit()) {
            "-"
        } else {
            ""
        };
        return Some(format!("iso-8859{separator}{suffix}"));
    }
    if let Some(suffix) = name.strip_prefix("iso-8859")
        && suffix.starts_with(|character: char| character.is_ascii_digit())
    {
        return Some(format!("iso-8859-{suffix}"));
    }
    name.strip_prefix("latin-")
        .map(|suffix| format!("latin{suffix}"))
}

/// Normalizes the spelling, preserving any explicit encoding prefix.
/// The C adapter also uses this for the UTF-8 prefix of an invalid byte name.
pub(crate) fn normalize_spelling(name: &str) -> Cow<'_, str> {
    let spelling = normalize_ascii(name);
    let stem = skip_prefix(&spelling);

    let Some(rewritten) = rewrite_spelling(stem) else {
        return spelling;
    };
    let prefix = &spelling[..spelling.len() - stem.len()];
    if prefix.is_empty() {
        Cow::Owned(rewritten)
    } else {
        Cow::Owned(format!("{prefix}{rewritten}"))
    }
}

/// Normalizes an encoding name and returns the canonical spelling when known.
/// Unrecognized names retain their normalized prefix.
pub(crate) fn normalize(name: &str) -> Cow<'_, str> {
    let spelling = normalize_spelling(name);
    let stem = skip_prefix(&spelling);
    if let Some(known) = canonical(stem).or_else(|| alias(stem)) {
        return Cow::Borrowed(known);
    }
    spelling
}

#[cfg(test)]
mod tests {
    use super::EncodingKind;
    use super::NAMES;
    use super::kind;
    use super::locale_codeset;
    use super::normalize;
    use super::skip_prefix;

    /// Checks native precedence and preservation of private spellings.
    #[test]
    fn normalizes_native_encoding_spellings() {
        let cases = [
            ("", ""),
            ("UTF8", "utf-8"),
            ("2BYTE_ISO885915", "iso-8859-15"),
            ("ISO88591", "latin1"),
            ("8BIT_latin-9", "iso-8859-15"),
            ("MICROSOFT_CP936", "cp936"),
            ("cp950", "cp950"),
            ("950", "cp950"),
            ("8bit-private_É", "8bit-private-É"),
            ("8bit-microsoft-cp42", "8bit-cp42"),
            ("2byte-8bit-utf8", "2byte-8bit-utf8"),
            ("8bit-iso885998", "8bit-iso-8859-98"),
        ];
        for (name, expected) in cases {
            assert_eq!(normalize(name).as_ref(), expected, "{name:?}");
        }
    }

    /// Checks locale suffixes, codeset spelling, and regional EUC names.
    #[test]
    fn extracts_locale_codesets() {
        let cases = [
            ("", ""),
            ("UTF_8", "utf-8"),
            ("ANSI_X3.4-1968", "4-1968"),
            ("en_US.UTF-8@modifier", "utf-8"),
            ("ja_JP.EUC", "euc-jp"),
            ("zh_CN.euc@modifier", "euc-cn"),
            ("ko_KR.EUC-KR", "euc-kr"),
            ("ja_JP.EUCJP", "eucjp"),
            ("en_US.UTF-8é", "utf-8"),
        ];
        for (locale, expected) in cases {
            let codeset = locale_codeset(locale, 49, |byte| byte.is_ascii_alphanumeric());
            assert_eq!(codeset.as_ref(), expected, "{locale:?}");
        }
    }

    /// Checks the buffer limit and native classification after EUC.
    #[test]
    fn preserves_native_locale_codeset_limits() {
        let long_name = "A".repeat(60);
        assert_eq!(
            locale_codeset(&long_name, 49, |byte| byte.is_ascii_alphanumeric()),
            "a".repeat(49)
        );
        let locale = "ja_JP.EUCé";
        assert_eq!(locale_codeset(locale, 49, |_| false), "euc-jp");
        assert_eq!(locale_codeset(locale, 49, |byte| byte == 0xc3), "euc");
    }

    /// Checks prefix fallback, exact canonical lookup, and completion indices.
    #[test]
    fn preserves_lookup_and_completion_behavior() {
        assert_eq!(skip_prefix("2byte-8bit-utf8"), "8bit-utf8");
        assert_eq!(skip_prefix("8bit-"), "");
        assert_eq!(skip_prefix("2BYTE-utf8"), "2BYTE-utf8");
        assert_eq!(kind("cp950"), Some(EncodingKind::DoubleByte));
        assert_eq!(kind("2byte-vendor"), Some(EncodingKind::DoubleByte));
        assert_eq!(kind("8bit-vendor"), Some(EncodingKind::SingleByte));
        assert_eq!(kind("iso-8859-42"), Some(EncodingKind::SingleByte));
        assert_eq!(kind("utf-16le"), Some(EncodingKind::Utf16Le));
        assert_eq!(kind("iso-8859-15"), Some(EncodingKind::Latin9));
        assert_eq!(kind("ANSI"), None);
        assert_eq!(NAMES.first(), Some(&"latin1"));
        assert_eq!(NAMES.get(16), Some(&"utf-8"));
        assert_eq!(NAMES.get(59), Some(&"hp-roman8"));
        assert_eq!(NAMES.len(), 60);
    }
}
