//! More Foundation classes, modelled as service objects: `NSRegularExpression`,
//! `NSCharacterSet` and `NSMutableCharacterSet`, `NSScanner`, and `NSCalendar`,
//! and the `NSString` methods that take them or produce arrays and new strings
//! (`componentsSeparatedByString:`, `rangeOfCharacterFromSet:`, ...).
//!
//! Character sets follow Foundation's definitions by Unicode general category
//! (`alphanumericCharacterSet` is L*, M*, and N*; `decimalDigitCharacterSet`
//! is Nd; ...), which the `regex` crate's Unicode tables answer. Strings are
//! scanned and measured in UTF-16 code units, as `NSString` counts them.
//!
//! `NSRegularExpression` takes ICU's pattern syntax and the Rust `regex` crate
//! runs it. The two agree on the syntax apps use for validation (classes,
//! repetition counts, anchors, groups, alternation, Unicode properties);
//! look-around and backreferences, which ICU supports and `regex` doesn't,
//! fail to compile with `NSCocoaErrorDomain` 2048 as an invalid pattern would.
//! Ranges count UTF-16 code units, as `NSString` does.

use crate::{
    simulator_darwin::SyntheticClass,
    simulator_services::{Args, Reply, ServiceObject, ServicesGuest},
};

/// `NSRegularExpressionOptions`.
const CASE_INSENSITIVE: u64 = 1 << 0;
const ALLOW_COMMENTS_AND_WHITESPACE: u64 = 1 << 1;
const IGNORE_METACHARACTERS: u64 = 1 << 2;
const DOT_MATCHES_LINE_SEPARATORS: u64 = 1 << 3;
const ANCHORS_MATCH_LINES: u64 = 1 << 4;
/// `NSMatchingOptions`: `NSMatchingAnchored`.
const MATCHING_ANCHORED: u64 = 1 << 2;
/// `NSFormattingError`... the code Foundation reports for a bad pattern.
const INVALID_PATTERN_CODE: i64 = 2048;
/// `NSNotFound`.
const NOT_FOUND: u64 = i64::MAX as u64;

#[derive(Clone, Debug, PartialEq)]
pub enum MoreObject {
    /// An `NSRegularExpression`; `pattern` is empty until an initializer runs.
    RegularExpression { pattern: Vec<u8>, options: u64 },
    /// An `NSCharacterSet`, or an `NSMutableCharacterSet` when `mutable`.
    CharacterSet { set: CharSet, mutable: bool },
    /// An `NSScanner` over `text`, at `position` characters in.
    Scanner(Scanner),
    /// An `NSCalendar` with its identifier (`gregorian`, `iso8601`, ...).
    Calendar { identifier: Vec<u8> },
}

impl MoreObject {
    pub fn class(&self) -> SyntheticClass {
        match self {
            Self::RegularExpression { .. } => SyntheticClass::NsRegularExpression,
            Self::CharacterSet { .. } => SyntheticClass::NsCharacterSet,
            Self::Scanner(_) => SyntheticClass::NsScanner,
            Self::Calendar { .. } => SyntheticClass::NsCalendar,
        }
    }
}

pub fn is_more_class(class: SyntheticClass) -> bool {
    matches!(
        class,
        SyntheticClass::NsRegularExpression
            | SyntheticClass::NsCharacterSet
            | SyntheticClass::NsScanner
            | SyntheticClass::NsCalendar
    )
}

pub fn new_instance(class: SyntheticClass) -> Option<MoreObject> {
    match class {
        SyntheticClass::NsRegularExpression => Some(MoreObject::RegularExpression {
            pattern: Vec::new(),
            options: 0,
        }),
        SyntheticClass::NsCharacterSet => Some(MoreObject::CharacterSet {
            set: CharSet::Chars(Vec::new()),
            mutable: true,
        }),
        SyntheticClass::NsScanner => Some(MoreObject::Scanner(Scanner::new(""))),
        SyntheticClass::NsCalendar => Some(MoreObject::Calendar {
            identifier: b"gregorian".to_vec(),
        }),
        _ => None,
    }
}

/// Foundation's predefined character sets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Named {
    Alphanumeric,
    DecimalDigit,
    Letter,
    LowercaseLetter,
    UppercaseLetter,
    Whitespace,
    WhitespaceAndNewline,
    Newline,
    Punctuation,
    Symbol,
    Control,
    NonBase,
    Capitalized,
    Illegal,
    UrlQueryAllowed,
    UrlPathAllowed,
    UrlHostAllowed,
    UrlFragmentAllowed,
    UrlUserAllowed,
    UrlPasswordAllowed,
}

impl Named {
    fn from_selector(selector: &[u8]) -> Option<Self> {
        Some(match selector {
            b"alphanumericCharacterSet" => Self::Alphanumeric,
            b"decimalDigitCharacterSet" => Self::DecimalDigit,
            b"letterCharacterSet" => Self::Letter,
            b"lowercaseLetterCharacterSet" => Self::LowercaseLetter,
            b"uppercaseLetterCharacterSet" => Self::UppercaseLetter,
            b"whitespaceCharacterSet" => Self::Whitespace,
            b"whitespaceAndNewlineCharacterSet" => Self::WhitespaceAndNewline,
            b"newlineCharacterSet" => Self::Newline,
            b"punctuationCharacterSet" => Self::Punctuation,
            b"symbolCharacterSet" => Self::Symbol,
            b"controlCharacterSet" => Self::Control,
            b"nonBaseCharacterSet" => Self::NonBase,
            b"capitalizedLetterCharacterSet" => Self::Capitalized,
            b"illegalCharacterSet" => Self::Illegal,
            b"URLQueryAllowedCharacterSet" => Self::UrlQueryAllowed,
            b"URLPathAllowedCharacterSet" => Self::UrlPathAllowed,
            b"URLHostAllowedCharacterSet" => Self::UrlHostAllowed,
            b"URLFragmentAllowedCharacterSet" => Self::UrlFragmentAllowed,
            b"URLUserAllowedCharacterSet" => Self::UrlUserAllowed,
            b"URLPasswordAllowedCharacterSet" => Self::UrlPasswordAllowed,
            _ => return None,
        })
    }

    /// The set as a regular expression class, for the categories.
    fn class_pattern(self) -> Option<&'static str> {
        Some(match self {
            Self::Alphanumeric => r"[\p{L}\p{M}\p{N}]",
            Self::DecimalDigit => r"\p{Nd}",
            Self::Letter => r"[\p{L}\p{M}]",
            Self::LowercaseLetter => r"\p{Ll}",
            Self::UppercaseLetter => r"[\p{Lu}\p{Lt}]",
            Self::Punctuation => r"\p{P}",
            Self::Symbol => r"\p{S}",
            Self::Control => r"[\p{Cc}\p{Cf}]",
            Self::NonBase => r"\p{M}",
            Self::Capitalized => r"\p{Lt}",
            Self::Illegal => r"\p{Cn}",
            _ => return None,
        })
    }

    fn contains(self, ch: char) -> bool {
        // RFC 3986: unreserved and sub-delimiters, plus what each part allows.
        let unreserved = ch.is_ascii_alphanumeric() || "-._~".contains(ch);
        let sub_delims = "!$&'()*+,;=".contains(ch);
        match self {
            Self::Whitespace => ch == '\t' || is_space_separator(ch),
            Self::WhitespaceAndNewline => {
                ch == '\t' || is_space_separator(ch) || Self::Newline.contains(ch)
                    || matches!(ch, '\u{2028}' | '\u{2029}')
            }
            Self::Newline => matches!(ch, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}'),
            Self::UrlQueryAllowed | Self::UrlFragmentAllowed => {
                unreserved || sub_delims || ":@/?".contains(ch)
            }
            Self::UrlPathAllowed => unreserved || sub_delims || ":@/".contains(ch),
            Self::UrlHostAllowed => unreserved || sub_delims || ":[]".contains(ch),
            Self::UrlUserAllowed | Self::UrlPasswordAllowed => unreserved || sub_delims,
            category => category_regex(category).is_some_and(|regex| {
                let mut buffer = [0; 4];
                regex.is_match(ch.encode_utf8(&mut buffer))
            }),
        }
    }
}

fn is_space_separator(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

fn category_regex(named: Named) -> Option<&'static regex::Regex> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Vec<(Named, regex::Regex)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        [
            Named::Alphanumeric,
            Named::DecimalDigit,
            Named::Letter,
            Named::LowercaseLetter,
            Named::UppercaseLetter,
            Named::Punctuation,
            Named::Symbol,
            Named::Control,
            Named::NonBase,
            Named::Capitalized,
            Named::Illegal,
        ]
        .into_iter()
        .filter_map(|named| {
            let pattern = format!("^{}$", named.class_pattern()?);
            Some((named, regex::Regex::new(&pattern).ok()?))
        })
        .collect()
    });
    cache.iter().find(|(name, _)| *name == named).map(|(_, regex)| regex)
}

/// A character set: Foundation's sets combine by union, difference, and
/// inversion, so the model keeps the expression.
#[derive(Clone, Debug, PartialEq)]
pub enum CharSet {
    Named(Named),
    /// Explicit characters (`characterSetWithCharactersInString:`).
    Chars(Vec<char>),
    /// Code points from `start` for `length` (`characterSetWithRange:`).
    Range(u32, u32),
    Union(Vec<CharSet>),
    Minus(Box<CharSet>, Box<CharSet>),
    Inverted(Box<CharSet>),
}

impl CharSet {
    pub fn contains(&self, ch: char) -> bool {
        match self {
            Self::Named(named) => named.contains(ch),
            Self::Chars(chars) => chars.contains(&ch),
            Self::Range(start, length) => {
                let code = ch as u32;
                code >= *start && code - start < *length
            }
            Self::Union(parts) => parts.iter().any(|part| part.contains(ch)),
            Self::Minus(base, removed) => base.contains(ch) && !removed.contains(ch),
            Self::Inverted(inner) => !inner.contains(ch),
        }
    }

    fn union(self, other: CharSet) -> CharSet {
        match self {
            Self::Union(mut parts) => {
                parts.push(other);
                Self::Union(parts)
            }
            Self::Chars(chars) if chars.is_empty() => other,
            base => Self::Union(vec![base, other]),
        }
    }

    /// Whether every member of `other` is in this set. Explicit characters are
    /// checked one by one, and other sets over every code point.
    pub fn is_superset(&self, other: &CharSet) -> bool {
        match other {
            Self::Chars(chars) => chars.iter().all(|&ch| self.contains(ch)),
            Self::Union(parts) => parts.iter().all(|part| self.is_superset(part)),
            _ => (0..=0x10ffff_u32)
                .filter_map(char::from_u32)
                .all(|ch| !other.contains(ch) || self.contains(ch)),
        }
    }
}

/// An `NSScanner`'s state.
#[derive(Clone, Debug, PartialEq)]
pub struct Scanner {
    text: Vec<char>,
    position: usize,
    /// `None` when the app sets `charactersToBeSkipped` to nil.
    skipped: Option<CharSet>,
    case_sensitive: bool,
}

impl Scanner {
    fn new(text: &str) -> Self {
        Self {
            text: text.chars().collect(),
            position: 0,
            skipped: Some(CharSet::Named(Named::WhitespaceAndNewline)),
            case_sensitive: false,
        }
    }

    fn skip(&mut self) {
        if let Some(skipped) = &self.skipped {
            while self.position < self.text.len() && skipped.contains(self.text[self.position]) {
                self.position += 1;
            }
        }
    }

    fn at_end(&self) -> bool {
        self.text[self.position..]
            .iter()
            .all(|&ch| self.skipped.as_ref().is_some_and(|skipped| skipped.contains(ch)))
    }

    /// `scanLocation`, in UTF-16 units.
    fn location(&self) -> u64 {
        self.text[..self.position].iter().map(|ch| ch.len_utf16() as u64).sum()
    }

    fn set_location(&mut self, units: u64) {
        let mut counted = 0;
        self.position = self.text.len();
        for (index, ch) in self.text.iter().enumerate() {
            if counted >= units {
                self.position = index;
                break;
            }
            counted += ch.len_utf16() as u64;
        }
    }

    fn chars_equal(&self, a: char, b: char) -> bool {
        if self.case_sensitive {
            a == b
        } else {
            a.to_lowercase().eq(b.to_lowercase())
        }
    }

    fn matches_at(&self, position: usize, wanted: &[char]) -> bool {
        position + wanted.len() <= self.text.len()
            && wanted
                .iter()
                .zip(&self.text[position..])
                .all(|(&a, &b)| self.chars_equal(a, b))
    }

    /// `scanString:intoString:`.
    fn scan_string(&mut self, wanted: &str) -> Option<String> {
        let start = self.position;
        self.skip();
        let wanted: Vec<char> = wanted.chars().collect();
        if wanted.is_empty() || !self.matches_at(self.position, &wanted) {
            self.position = start;
            return None;
        }
        let found: String = self.text[self.position..self.position + wanted.len()].iter().collect();
        self.position += wanted.len();
        Some(found)
    }

    /// `scanUpToString:intoString:`.
    fn scan_up_to_string(&mut self, wanted: &str) -> Option<String> {
        let start = self.position;
        self.skip();
        let wanted: Vec<char> = wanted.chars().collect();
        let from = self.position;
        while self.position < self.text.len() && !self.matches_at(self.position, &wanted) {
            self.position += 1;
        }
        if self.position == from {
            self.position = start;
            return None;
        }
        Some(self.text[from..self.position].iter().collect())
    }

    /// `scanCharactersFromSet:intoString:`, or its `UpTo` form when `up_to`.
    fn scan_set(&mut self, set: &CharSet, up_to: bool) -> Option<String> {
        let start = self.position;
        self.skip();
        let from = self.position;
        while self.position < self.text.len() && set.contains(self.text[self.position]) != up_to {
            self.position += 1;
        }
        if self.position == from {
            self.position = start;
            return None;
        }
        Some(self.text[from..self.position].iter().collect())
    }

    /// `scanInteger:` and the other decimal integer scans; overflow pins at
    /// the type's limits, as Foundation does.
    fn scan_integer(&mut self, min: i128, max: i128) -> Option<i128> {
        let start = self.position;
        self.skip();
        let mut negative = false;
        if let Some(&sign @ ('+' | '-')) = self.text.get(self.position) {
            negative = sign == '-';
            self.position += 1;
        }
        let digits_from = self.position;
        let mut value: i128 = 0;
        while let Some(digit) = self.text.get(self.position).and_then(|ch| ch.to_digit(10)) {
            value = (value * 10 + i128::from(digit)).min(i128::from(u64::MAX) * 2);
            self.position += 1;
        }
        if self.position == digits_from {
            self.position = start;
            return None;
        }
        Some(if negative { -value } else { value }.clamp(min, max))
    }

    /// `scanHexLongLong:` and `scanHexInt:`: an optional `0x`, then hex digits.
    fn scan_hex(&mut self, max: u64) -> Option<u64> {
        let start = self.position;
        self.skip();
        if self.text.get(self.position) == Some(&'0')
            && matches!(self.text.get(self.position + 1), Some('x' | 'X'))
            && self.text.get(self.position + 2).is_some_and(|ch| ch.is_ascii_hexdigit())
        {
            self.position += 2;
        }
        let digits_from = self.position;
        let mut value: u64 = 0;
        let mut overflow = false;
        while let Some(digit) = self.text.get(self.position).and_then(|ch| ch.to_digit(16)) {
            match value.checked_mul(16).and_then(|v| v.checked_add(u64::from(digit))) {
                Some(next) if next <= max => value = next,
                _ => overflow = true,
            }
            self.position += 1;
        }
        if self.position == digits_from {
            self.position = start;
            return None;
        }
        Some(if overflow { max } else { value })
    }

    /// `scanDouble:`.
    fn scan_double(&mut self) -> Option<f64> {
        let start = self.position;
        self.skip();
        let from = self.position;
        let mut end = from;
        let mut best = None;
        while end < self.text.len() && end - from < 64 {
            end += 1;
            let candidate: String = self.text[from..end].iter().collect();
            if candidate.ends_with(['e', 'E', '+', '-', '.']) && candidate.len() > 1 {
                continue;
            }
            if let Ok(value) = candidate.parse::<f64>()
                && !candidate.chars().any(|ch| ch.is_alphabetic() && !matches!(ch, 'e' | 'E'))
            {
                best = Some((end, value));
            }
        }
        match best {
            Some((end, value)) => {
                self.position = end;
                Some(value)
            }
            None => {
                self.position = start;
                None
            }
        }
    }
}

/// Reads a character set argument.
pub fn char_set(guest: &dyn ServicesGuest, object: u64) -> Option<CharSet> {
    match guest.object(object) {
        Some(ServiceObject::More(MoreObject::CharacterSet { set, .. })) => Some(set.clone()),
        _ => None,
    }
}

/// Compiles an ICU pattern with `NSRegularExpressionOptions`.
fn compile(pattern: &[u8], options: u64) -> Option<regex::Regex> {
    let text = std::str::from_utf8(pattern).ok()?;
    let source = if options & IGNORE_METACHARACTERS != 0 {
        regex::escape(text)
    } else {
        text.to_owned()
    };
    regex::RegexBuilder::new(&source)
        .case_insensitive(options & CASE_INSENSITIVE != 0)
        .ignore_whitespace(options & ALLOW_COMMENTS_AND_WHITESPACE != 0)
        .dot_matches_new_line(options & DOT_MATCHES_LINE_SEPARATORS != 0)
        .multi_line(options & ANCHORS_MATCH_LINES != 0)
        .build()
        .ok()
}

/// The part of `text` an `NSRange` of UTF-16 units covers, with the UTF-16
/// offset of each byte boundary so matches map back to `NSRange`s.
fn slice_utf16(text: &str, location: u64, length: u64) -> Option<(String, Vec<(usize, u64)>)> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let start = usize::try_from(location).ok()?;
    let end = start.checked_add(usize::try_from(length).ok()?)?;
    if end > units.len() {
        return None;
    }
    let part = String::from_utf16_lossy(&units[start..end]);
    let mut offsets = Vec::with_capacity(part.len() + 1);
    let mut unit = location;
    for (index, ch) in part.char_indices() {
        offsets.push((index, unit));
        unit += ch.len_utf16() as u64;
    }
    offsets.push((part.len(), unit));
    Some((part, offsets))
}

fn utf16_at(offsets: &[(usize, u64)], byte: usize) -> u64 {
    offsets
        .iter()
        .find(|(index, _)| *index == byte)
        .map_or(0, |(_, unit)| *unit)
}

/// Writes an invalid-pattern `NSError` through an `NSError **`, if given.
fn report_invalid(guest: &mut dyn ServicesGuest, out: u64, pattern: &[u8]) -> Result<(), String> {
    if out == 0 {
        return Ok(());
    }
    let error = guest.alloc(ServiceObject::Error {
        domain: b"NSCocoaErrorDomain".to_vec(),
        code: INVALID_PATTERN_CODE,
        description: format!(
            "The value “{}” is invalid.",
            String::from_utf8_lossy(pattern)
        )
        .into_bytes(),
    })?;
    guest.write_bytes(out, &error.to_le_bytes())
}

pub fn class_message(
    class: SyntheticClass,
    selector: &[u8],
    args: &Args,
    guest: &mut dyn ServicesGuest,
) -> Result<Option<Reply>, String> {
    let x = &args.x;
    let value = match (class, selector) {
        (SyntheticClass::NsRegularExpression, b"regularExpressionWithPattern:options:error:") => {
            let pattern = guest.string_bytes(x[2]).unwrap_or_default();
            if compile(&pattern, x[3]).is_none() {
                report_invalid(guest, x[4], &pattern)?;
                0
            } else {
                guest.alloc(ServiceObject::More(MoreObject::RegularExpression {
                    pattern,
                    options: x[3],
                }))?
            }
        }
        (SyntheticClass::NsRegularExpression, b"escapedPatternForString:") => {
            let text = guest.string_bytes(x[2]).unwrap_or_default();
            guest.string(regex::escape(&String::from_utf8_lossy(&text)).as_bytes())?
        }
        (SyntheticClass::NsCharacterSet, _) if Named::from_selector(selector).is_some() => {
            let named = Named::from_selector(selector).unwrap_or(Named::Alphanumeric);
            new_set(guest, CharSet::Named(named))?
        }
        (SyntheticClass::NsCharacterSet, b"characterSetWithCharactersInString:") => {
            let text = guest.string_bytes(x[2]).unwrap_or_default();
            new_set(guest, CharSet::Chars(String::from_utf8_lossy(&text).chars().collect()))?
        }
        (SyntheticClass::NsCharacterSet, b"characterSetWithRange:") => {
            new_set(guest, CharSet::Range(x[2] as u32, x[3] as u32))?
        }
        (SyntheticClass::NsScanner, b"scannerWithString:") => {
            let text = guest.string_bytes(x[2]).unwrap_or_default();
            guest.alloc(ServiceObject::More(MoreObject::Scanner(Scanner::new(
                &String::from_utf8_lossy(&text),
            ))))?
        }
        (
            SyntheticClass::NsCalendar,
            b"currentCalendar" | b"autoupdatingCurrentCalendar",
        ) => guest.alloc(ServiceObject::More(MoreObject::Calendar {
            identifier: b"gregorian".to_vec(),
        }))?,
        (SyntheticClass::NsCalendar, b"calendarWithIdentifier:") => {
            let identifier = guest.string_bytes(x[2]).unwrap_or_default();
            guest.alloc(ServiceObject::More(MoreObject::Calendar { identifier }))?
        }
        _ => return Ok(None),
    };
    Ok(Some(Reply::Value(value)))
}

/// A new character set; class factories return mutable sets, as
/// `NSMutableCharacterSet`'s do, which also answer as immutable ones.
fn new_set(guest: &mut dyn ServicesGuest, set: CharSet) -> Result<u64, String> {
    guest.alloc(ServiceObject::More(MoreObject::CharacterSet { set, mutable: true }))
}

fn set_object(guest: &mut dyn ServicesGuest, receiver: u64, object: MoreObject) {
    if let Some(ServiceObject::More(slot)) = guest.object_mut(receiver) {
        *slot = object;
    }
}

/// Writes a new `NSString` through an `NSString **`, if given.
fn write_string(guest: &mut dyn ServicesGuest, out: u64, text: &str) -> Result<(), String> {
    if out == 0 {
        return Ok(());
    }
    let string = guest.string(text.as_bytes())?;
    guest.write_bytes(out, &string.to_le_bytes())
}

/// The matches of an expression in the given range of a string, as UTF-16
/// `(location, length)` pairs.
fn matches(
    pattern: &[u8],
    options: u64,
    guest: &dyn ServicesGuest,
    string: u64,
    matching: u64,
    location: u64,
    length: u64,
) -> Result<Vec<(u64, u64)>, String> {
    let regex = compile(pattern, options).ok_or("NSRegularExpression lost its pattern.")?;
    let text = String::from_utf8_lossy(&guest.string_bytes(string).unwrap_or_default()).into_owned();
    let (part, offsets) = slice_utf16(&text, location, length).ok_or_else(|| {
        format!("Guest raised NSRangeException: range {{{location}, {length}}} out of bounds")
    })?;
    let mut found = Vec::new();
    for hit in regex.find_iter(&part) {
        if matching & MATCHING_ANCHORED != 0 && hit.start() != 0 {
            break;
        }
        let start = utf16_at(&offsets, hit.start());
        let end = utf16_at(&offsets, hit.end());
        found.push((start, end - start));
        if matching & MATCHING_ANCHORED != 0 {
            break;
        }
    }
    Ok(found)
}

pub fn instance_message(
    object: &MoreObject,
    receiver: u64,
    selector: &[u8],
    args: &Args,
    guest: &mut dyn ServicesGuest,
) -> Result<Option<Reply>, String> {
    let x = &args.x;
    let (pattern, options) = match object {
        MoreObject::RegularExpression { pattern, options } => (pattern, options),
        MoreObject::CharacterSet { set, mutable } => {
            return set_message(set, *mutable, receiver, selector, args, guest);
        }
        MoreObject::Scanner(scanner) => {
            return scanner_message(scanner.clone(), receiver, selector, args, guest);
        }
        MoreObject::Calendar { identifier } => {
            let value = match selector {
                b"init" | b"copy" | b"copyWithZone:" => receiver,
                b"initWithCalendarIdentifier:" => {
                    let identifier = guest.string_bytes(x[2]).unwrap_or_default();
                    set_object(guest, receiver, MoreObject::Calendar { identifier });
                    receiver
                }
                b"calendarIdentifier" => guest.string(identifier)?,
                // NSSunday, as the Gregorian calendar in en_US starts weeks.
                b"firstWeekday" => 1,
                b"minimumDaysInFirstWeek" => 1,
                _ => return Ok(None),
            };
            return Ok(Some(Reply::Value(value)));
        }
    };
    let value = match selector {
        b"initWithPattern:options:error:" => {
            let pattern = guest.string_bytes(x[2]).unwrap_or_default();
            if compile(&pattern, x[3]).is_none() {
                report_invalid(guest, x[4], &pattern)?;
                0
            } else {
                if let Some(ServiceObject::More(object)) = guest.object_mut(receiver) {
                    *object = MoreObject::RegularExpression {
                        pattern,
                        options: x[3],
                    };
                }
                receiver
            }
        }
        b"pattern" => guest.string(pattern)?,
        b"options" => *options,
        b"numberOfCaptureGroups" => compile(pattern, *options)
            .map_or(0, |regex| regex.captures_len().saturating_sub(1) as u64),
        b"numberOfMatchesInString:options:range:" => {
            matches(pattern, *options, guest, x[2], x[3], x[4], x[5])?.len() as u64
        }
        b"rangeOfFirstMatchInString:options:range:" => {
            let (location, length) = matches(pattern, *options, guest, x[2], x[3], x[4], x[5])?
                .first()
                .copied()
                .unwrap_or((NOT_FOUND, 0));
            return Ok(Some(Reply::Range(location, length)));
        }
        b"copy" | b"copyWithZone:" => receiver,
        _ => return Ok(None),
    };
    Ok(Some(Reply::Value(value)))
}

fn set_message(
    set: &CharSet,
    mutable: bool,
    receiver: u64,
    selector: &[u8],
    args: &Args,
    guest: &mut dyn ServicesGuest,
) -> Result<Option<Reply>, String> {
    let x = &args.x;
    let update = |guest: &mut dyn ServicesGuest, set: CharSet| {
        set_object(guest, receiver, MoreObject::CharacterSet { set, mutable });
    };
    let value = match selector {
        b"init" => receiver,
        b"copy" | b"copyWithZone:" | b"mutableCopy" | b"mutableCopyWithZone:" => {
            new_set(guest, set.clone())?
        }
        b"invertedSet" => new_set(guest, CharSet::Inverted(Box::new(set.clone())))?,
        b"characterIsMember:" => {
            u64::from(char::from_u32(x[2] as u16 as u32).is_some_and(|ch| set.contains(ch)))
        }
        b"longCharacterIsMember:" => {
            u64::from(char::from_u32(x[2] as u32).is_some_and(|ch| set.contains(ch)))
        }
        b"isSupersetOfSet:" => match char_set(guest, x[2]) {
            Some(other) => u64::from(set.is_superset(&other)),
            None => 0,
        },
        b"addCharactersInString:" | b"removeCharactersInString:" => {
            let text = guest.string_bytes(x[2]).unwrap_or_default();
            let chars = CharSet::Chars(String::from_utf8_lossy(&text).chars().collect());
            update(
                guest,
                if selector == b"addCharactersInString:" {
                    set.clone().union(chars)
                } else {
                    CharSet::Minus(Box::new(set.clone()), Box::new(chars))
                },
            );
            0
        }
        b"addCharactersInRange:" | b"removeCharactersInRange:" => {
            let range = CharSet::Range(x[2] as u32, x[3] as u32);
            update(
                guest,
                if selector == b"addCharactersInRange:" {
                    set.clone().union(range)
                } else {
                    CharSet::Minus(Box::new(set.clone()), Box::new(range))
                },
            );
            0
        }
        b"formUnionWithCharacterSet:" | b"formIntersectionWithCharacterSet:" => {
            let other = char_set(guest, x[2]).unwrap_or(CharSet::Chars(Vec::new()));
            update(
                guest,
                if selector == b"formUnionWithCharacterSet:" {
                    set.clone().union(other)
                } else {
                    // A ∩ B = A − ¬B.
                    CharSet::Minus(Box::new(set.clone()), Box::new(CharSet::Inverted(Box::new(other))))
                },
            );
            0
        }
        b"invert" => {
            update(guest, CharSet::Inverted(Box::new(set.clone())));
            0
        }
        _ => return Ok(None),
    };
    Ok(Some(Reply::Value(value)))
}

fn scanner_message(
    mut scanner: Scanner,
    receiver: u64,
    selector: &[u8],
    args: &Args,
    guest: &mut dyn ServicesGuest,
) -> Result<Option<Reply>, String> {
    let x = &args.x;
    let value = match selector {
        b"initWithString:" => {
            let text = guest.string_bytes(x[2]).unwrap_or_default();
            scanner = Scanner::new(&String::from_utf8_lossy(&text));
            receiver
        }
        b"string" => {
            let text: String = scanner.text.iter().collect();
            return Ok(Some(Reply::Value(guest.string(text.as_bytes())?)));
        }
        b"scanLocation" | b"currentIndex" => return Ok(Some(Reply::Value(scanner.location()))),
        b"setScanLocation:" => {
            scanner.set_location(x[2]);
            0
        }
        b"isAtEnd" => return Ok(Some(Reply::Value(u64::from(scanner.at_end())))),
        b"caseSensitive" => return Ok(Some(Reply::Value(u64::from(scanner.case_sensitive)))),
        b"setCaseSensitive:" => {
            scanner.case_sensitive = x[2] & 0xff != 0;
            0
        }
        b"charactersToBeSkipped" => {
            let set = scanner.skipped.clone();
            return Ok(Some(Reply::Value(match set {
                Some(set) => new_set(guest, set)?,
                None => 0,
            })));
        }
        b"setCharactersToBeSkipped:" => {
            scanner.skipped = char_set(guest, x[2]);
            0
        }
        b"scanString:intoString:" | b"scanUpToString:intoString:" => {
            let wanted = String::from_utf8_lossy(&guest.string_bytes(x[2]).unwrap_or_default()).into_owned();
            let found = if selector == b"scanString:intoString:" {
                scanner.scan_string(&wanted)
            } else {
                scanner.scan_up_to_string(&wanted)
            };
            if let Some(found) = &found {
                write_string(guest, x[3], found)?;
            }
            u64::from(found.is_some())
        }
        b"scanCharactersFromSet:intoString:" | b"scanUpToCharactersFromSet:intoString:" => {
            let set = char_set(guest, x[2]).unwrap_or(CharSet::Chars(Vec::new()));
            let found = scanner.scan_set(&set, selector == b"scanUpToCharactersFromSet:intoString:");
            if let Some(found) = &found {
                write_string(guest, x[3], found)?;
            }
            u64::from(found.is_some())
        }
        b"scanInteger:" | b"scanLongLong:" | b"scanInt:" | b"scanUnsignedLongLong:" => {
            let (min, max, width) = match selector {
                b"scanInt:" => (i128::from(i32::MIN), i128::from(i32::MAX), 4),
                b"scanUnsignedLongLong:" => (0, i128::from(u64::MAX), 8),
                _ => (i128::from(i64::MIN), i128::from(i64::MAX), 8),
            };
            let found = scanner.scan_integer(min, max);
            if let (Some(value), true) = (found, x[2] != 0) {
                guest.write_bytes(x[2], &(value as u64).to_le_bytes()[..width])?;
            }
            u64::from(found.is_some())
        }
        b"scanHexLongLong:" | b"scanHexInt:" => {
            let (max, width) = if selector == b"scanHexInt:" {
                (u64::from(u32::MAX), 4)
            } else {
                (u64::MAX, 8)
            };
            let found = scanner.scan_hex(max);
            if let (Some(value), true) = (found, x[2] != 0) {
                guest.write_bytes(x[2], &value.to_le_bytes()[..width])?;
            }
            u64::from(found.is_some())
        }
        b"scanDouble:" => {
            let found = scanner.scan_double();
            if let (Some(value), true) = (found, x[2] != 0) {
                guest.write_bytes(x[2], &value.to_le_bytes())?;
            }
            u64::from(found.is_some())
        }
        b"copy" | b"copyWithZone:" => return Ok(Some(Reply::Value(receiver))),
        _ => return Ok(None),
    };
    set_object(guest, receiver, MoreObject::Scanner(scanner));
    Ok(Some(Reply::Value(value)))
}

/// The UTF-16 range of the first character of `text` in `set` (or not in it),
/// searching backwards with `NSBackwardsSearch`, within a UTF-16 range.
fn range_of_character(text: &str, set: &CharSet, options: u64, within: Option<(u64, u64)>) -> (u64, u64) {
    const BACKWARDS: u64 = 4;
    let mut positions = Vec::new();
    let mut unit = 0_u64;
    for ch in text.chars() {
        let width = ch.len_utf16() as u64;
        let inside = within.is_none_or(|(location, length)| unit >= location && unit + width <= location + length);
        if inside && set.contains(ch) {
            positions.push((unit, width));
        }
        unit += width;
    }
    let found = if options & BACKWARDS != 0 { positions.last() } else { positions.first() };
    found.copied().unwrap_or((NOT_FOUND, 0))
}

/// Whether [`string_message`] answers a selector.
pub fn is_string_selector(selector: &[u8]) -> bool {
    matches!(
        selector,
        b"lowercaseString"
            | b"lowercaseStringWithLocale:"
            | b"localizedLowercaseString"
            | b"uppercaseString"
            | b"uppercaseStringWithLocale:"
            | b"localizedUppercaseString"
            | b"capitalizedString"
            | b"componentsSeparatedByString:"
            | b"componentsSeparatedByCharactersInSet:"
            | b"stringByReplacingOccurrencesOfString:withString:"
            | b"stringByTrimmingCharactersInSet:"
            | b"rangeOfCharacterFromSet:"
            | b"rangeOfCharacterFromSet:options:"
            | b"rangeOfCharacterFromSet:options:range:"
            | b"compare:"
            | b"caseInsensitiveCompare:"
            | b"localizedCaseInsensitiveCompare:"
            | b"localizedCompare:"
            | b"localizedStandardCompare:"
            | b"compare:options:"
            | b"integerValue"
            | b"longLongValue"
            | b"intValue"
            | b"doubleValue"
    )
}

/// `NSString` methods that build arrays and strings or take character sets,
/// for a receiver with `text`. `None` when the selector isn't one of them.
pub fn string_message(
    text: &[u8],
    selector: &[u8],
    args: &Args,
    guest: &mut dyn ServicesGuest,
) -> Result<Option<Reply>, String> {
    let x = &args.x;
    let text = String::from_utf8_lossy(text).into_owned();
    let argument = |guest: &dyn ServicesGuest, index: usize| {
        String::from_utf8_lossy(&guest.string_bytes(x[index]).unwrap_or_default()).into_owned()
    };
    let value = match selector {
        b"lowercaseString" | b"lowercaseStringWithLocale:" | b"localizedLowercaseString" => {
            guest.string(text.to_lowercase().as_bytes())?
        }
        b"uppercaseString" | b"uppercaseStringWithLocale:" | b"localizedUppercaseString" => {
            guest.string(text.to_uppercase().as_bytes())?
        }
        b"capitalizedString" => {
            let mut out = String::with_capacity(text.len());
            let mut start = true;
            for ch in text.chars() {
                if ch.is_alphanumeric() {
                    if start {
                        out.extend(ch.to_uppercase());
                    } else {
                        out.extend(ch.to_lowercase());
                    }
                    start = false;
                } else {
                    out.push(ch);
                    start = true;
                }
            }
            guest.string(out.as_bytes())?
        }
        b"componentsSeparatedByString:" => {
            let separator = argument(guest, 2);
            let parts: Vec<&str> = if separator.is_empty() {
                vec![text.as_str()]
            } else {
                text.split(separator.as_str()).collect()
            };
            let mut items = Vec::with_capacity(parts.len());
            for part in parts {
                items.push(guest.string(part.as_bytes())?);
            }
            guest.array(items)?
        }
        b"componentsSeparatedByCharactersInSet:" => {
            let set = char_set(guest, x[2]).unwrap_or(CharSet::Chars(Vec::new()));
            let mut items = Vec::new();
            for part in text.split(|ch| set.contains(ch)) {
                items.push(guest.string(part.as_bytes())?);
            }
            guest.array(items)?
        }
        b"stringByReplacingOccurrencesOfString:withString:" => {
            let target = argument(guest, 2);
            let replacement = argument(guest, 3);
            let out = if target.is_empty() { text.clone() } else { text.replace(&target, &replacement) };
            guest.string(out.as_bytes())?
        }
        b"stringByTrimmingCharactersInSet:" => {
            let set = char_set(guest, x[2]).unwrap_or(CharSet::Chars(Vec::new()));
            guest.string(text.trim_matches(|ch| set.contains(ch)).as_bytes())?
        }
        b"rangeOfCharacterFromSet:" | b"rangeOfCharacterFromSet:options:" | b"rangeOfCharacterFromSet:options:range:" => {
            let set = char_set(guest, x[2]).unwrap_or(CharSet::Chars(Vec::new()));
            let options = if selector == b"rangeOfCharacterFromSet:" { 0 } else { x[3] };
            let within = (selector == b"rangeOfCharacterFromSet:options:range:").then_some((x[4], x[5]));
            let (location, length) = range_of_character(&text, &set, options, within);
            return Ok(Some(Reply::Range(location, length)));
        }
        b"compare:" | b"caseInsensitiveCompare:" | b"localizedCaseInsensitiveCompare:" | b"localizedCompare:"
        | b"localizedStandardCompare:" | b"compare:options:" => {
            const CASE_INSENSITIVE_SEARCH: u64 = 1;
            let other = argument(guest, 2);
            let insensitive = matches!(selector, b"caseInsensitiveCompare:" | b"localizedCaseInsensitiveCompare:" | b"localizedStandardCompare:")
                || (selector == b"compare:options:" && x[3] & CASE_INSENSITIVE_SEARCH != 0);
            let ordering = if insensitive {
                text.to_lowercase().encode_utf16().cmp(other.to_lowercase().encode_utf16())
            } else {
                text.encode_utf16().cmp(other.encode_utf16())
            };
            // NSOrderedAscending (-1), NSOrderedSame, NSOrderedDescending.
            ordering as i64 as u64
        }
        b"integerValue" | b"longLongValue" | b"intValue" => {
            let mut scanner = Scanner::new(&text);
            let value = scanner.scan_integer(i128::from(i64::MIN), i128::from(i64::MAX)).unwrap_or(0);
            if selector == b"intValue" {
                value.clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32 as i64 as u64
            } else {
                value as i64 as u64
            }
        }
        b"doubleValue" => {
            let value = Scanner::new(&text).scan_double().unwrap_or(0.0);
            return Ok(Some(Reply::Float(value)));
        }
        _ => return Ok(None),
    };
    Ok(Some(Reply::Value(value)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_expressions_take_icu_options_and_utf16_ranges() {
        let regex = compile(b"^I-[A-Z]{3}[0-9]{6}$", 0).unwrap();
        assert!(regex.is_match("I-COR000001"));
        assert!(!regex.is_match("I-cor000001"));
        assert!(compile(b"^I-[A-Z]{3}[0-9]{6}$", CASE_INSENSITIVE).unwrap().is_match("i-cor000001"));
        assert!(compile(b"a.b", IGNORE_METACHARACTERS).unwrap().is_match("a.b"));
        assert!(!compile(b"a.b", IGNORE_METACHARACTERS).unwrap().is_match("axb"));
        assert!(compile(b"(", 0).is_none());
        // "é" is one UTF-16 unit and "😀" two.
        let (part, offsets) = slice_utf16("é😀ab", 1, 3).unwrap();
        assert_eq!(part, "😀a");
        assert_eq!(utf16_at(&offsets, 4), 3);
        assert!(slice_utf16("ab", 1, 2).is_none());
    }

    #[test]
    fn character_sets_follow_unicode_categories() {
        let alphanumeric = CharSet::Named(Named::Alphanumeric);
        assert!(alphanumeric.contains('a') && alphanumeric.contains('7') && alphanumeric.contains('é'));
        assert!(!alphanumeric.contains('-') && !alphanumeric.contains(' '));
        let allowed = alphanumeric.clone().union(CharSet::Chars(vec!['-', '_']));
        assert!(allowed.is_superset(&CharSet::Chars("my-app_2".chars().collect())));
        assert!(!allowed.is_superset(&CharSet::Chars("my app".chars().collect())));
        let disallowed = CharSet::Inverted(Box::new(allowed));
        assert!(disallowed.contains('.') && !disallowed.contains('x'));
        assert!(CharSet::Named(Named::DecimalDigit).contains('٣'));
        assert!(!CharSet::Named(Named::DecimalDigit).contains('x'));
        assert!(CharSet::Named(Named::WhitespaceAndNewline).contains('\n'));
    }

    #[test]
    fn scanners_parse_app_ids_as_foundation_does() {
        let digits = CharSet::Named(Named::DecimalDigit);
        let mut scanner = Scanner::new("1:123456789012:ios:0123456789abcdef");
        scanner.skipped = None;
        assert_eq!(scanner.scan_set(&digits, false).as_deref(), Some("1"));
        assert_eq!(scanner.scan_string(":").as_deref(), Some(":"));
        assert_eq!(scanner.scan_integer(i128::from(i64::MIN), i128::from(i64::MAX)), Some(123_456_789_012));
        assert!(scanner.scan_string(":").is_some());
        assert_eq!(scanner.scan_up_to_string(":").as_deref(), Some("ios"));
        assert!(scanner.scan_string(":").is_some());
        assert_eq!(scanner.scan_hex(u64::MAX), Some(0x0123_4567_89ab_cdef));
        assert!(scanner.at_end());
        let mut skipping = Scanner::new("  0x1fZ");
        assert_eq!(skipping.scan_hex(u64::MAX), Some(0x1f));
        assert!(!skipping.at_end());
        assert_eq!(skipping.location(), 6);
        assert!(Scanner::new("abc").scan_integer(0, 10).is_none());
        assert_eq!(Scanner::new(" -12.5e1x").scan_double(), Some(-125.0));
        assert!(Scanner::new("ABC").scan_string("abc").is_some());
    }
}
