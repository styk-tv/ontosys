//! `sh:pattern`: an XPath regular expression read into fastwsp's patterns
//! (PATTERN-DERIVATIVE) over Unicode scalar values, compiled to an automaton
//! under fastwsp's budget of states, and matched exactly.
//!
//! What is read: characters, `.`, classes with ranges, `^` and subtraction
//! (`[a-z-[aeiou]]`, by fastwsp's `both` and `complement`), the escapes of one
//! character, `\s`/`\S`, `\d`/`\D` (Unicode's `Nd`, from data), groups (also
//! `(?:`), `|`, `?`, `*`, `+`, `{n}`, `{n,}`, `{n,m}` (a reluctant `?` after one
//! matches the same texts), and `^`/`$` at the ends of a top-level branch. As
//! `fn:matches` has it, a pattern matches a text when it matches some part of
//! it, unless anchored. The flags `s`, `x`, `q` and `i` are read as XPath's
//! `fn:matches` has them; `m` only where the pattern has no anchor. Anything
//! else is refused with why, and the constraint goes unevaluated: `\w`,
//! `\p{..}`, `\i`, `\c`, back-references, an anchor inside, an anchor under
//! `m`, and any other flag.

use std::collections::HashMap;
use std::sync::OnceLock;

use fastwsp::ground::pattern::{Automaton, Pattern, MAX_STATES};

use super::unicode::DIGITS;

/// The greatest Unicode scalar value.
const TOP: u32 = 0x10FFFF;

/// The most times a counted repetition may repeat.
const MAX_REPEAT: u32 = 256;

/// How the flags read a pattern.
#[derive(Debug, Clone, Copy, Default)]
struct Flags {
    /// `s`: `.` matches every character.
    dot_all: bool,
    /// `m`: `^` and `$` at line ends.
    multiline: bool,
    /// `i`: a character or range also matches its case variants.
    fold: bool,
    /// `x`: whitespace outside classes is removed first.
    spaced: bool,
    /// `q`: every character stands for itself.
    literal: bool,
}

/// The automaton of `source` with `flags`, or why it is not read.
pub fn compile(source: &str, flags: &str) -> Result<Automaton, String> {
    let mut f = Flags::default();
    for c in flags.chars() {
        match c {
            's' => f.dot_all = true,
            'm' => f.multiline = true,
            'i' => f.fold = true,
            'x' => f.spaced = true,
            'q' => f.literal = true,
            c => return Err(format!("sh:flags \"{flags}\" holds {c:?}, which is not a flag")),
        }
    }
    let pattern = read_with(source, f)?;
    Automaton::compile(&pattern, MAX_STATES).map_err(|e| format!("fastwsp refused the automaton of {source:?}: {e}"))
}

/// Whether the automaton matches `text`.
pub fn matches(automaton: &Automaton, text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    automaton.matches(&chars)
}

fn refused(e: fastwsp::Error) -> String {
    format!("fastwsp refused the pattern: {e}")
}

/// The pattern `source` reads as under `flags`, its unanchored ends opened to
/// any text.
fn read_with(source: &str, flags: Flags) -> Result<Pattern, String> {
    let mut chars: Vec<char> = source.chars().collect();
    if flags.literal {
        // `q`: the text itself, anywhere; `m`, `s` and `x` have no effect
        let mut parts = vec![any()?];
        for c in chars {
            parts.push(class(&fold(vec![(c as u32, c as u32)], flags.fold))?);
        }
        parts.push(any()?);
        return Pattern::seq(&parts).map_err(refused);
    }
    if flags.spaced {
        chars = unspaced(&chars);
    }
    let mut r = Reader { c: &chars, i: 0, flags };
    let branches = r.alternatives(true)?;
    if r.i < chars.len() {
        return Err(format!("unexpected {:?} at {}", chars[r.i], r.i));
    }
    Pattern::alt(&branches).map_err(refused)
}

/// `x`: the pattern without tab, line feed, carriage return and space,
/// except inside a class.
fn unspaced(chars: &[char]) -> Vec<char> {
    let mut out = Vec::with_capacity(chars.len());
    let mut depth = 0usize;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                out.extend(&chars[i..(i + 2).min(chars.len())]);
                i += 2;
                continue;
            }
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            '\t' | '\n' | '\r' | ' ' if depth == 0 => {
                i += 1;
                continue;
            }
            _ => {}
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Each set of characters that are case variants of each other: the same
/// `fn:lower-case`, or the same `fn:upper-case`, by Unicode's full case
/// mappings as Rust's standard library has them (`char::UNICODE_VERSION`).
fn case_groups() -> &'static [Vec<u32>] {
    static GROUPS: OnceLock<Vec<Vec<u32>>> = OnceLock::new();
    GROUPS.get_or_init(|| {
        let (mut by_lower, mut by_upper): (HashMap<String, Vec<u32>>, HashMap<String, Vec<u32>>) = (HashMap::new(), HashMap::new());
        for c in (0..=TOP).filter_map(char::from_u32) {
            let (lower, upper) = (c.to_lowercase(), c.to_uppercase());
            let itself = |m: &mut dyn ExactSizeIterator<Item = char>| m.len() == 1 && m.next() == Some(c);
            if itself(&mut lower.clone()) && itself(&mut upper.clone()) {
                continue;
            }
            by_lower.entry(lower.collect()).or_default().push(c as u32);
            by_upper.entry(upper.collect()).or_default().push(c as u32);
        }
        // a character that is another's lower or upper case has a case of its
        // own, so it is in these groups already (held by a test)
        by_lower.into_values().chain(by_upper.into_values()).filter(|g| g.len() > 1).collect()
    })
}

/// `ranges` and, under `i`, the case variants of every character in them.
fn fold(ranges: Vec<(u32, u32)>, on: bool) -> Vec<(u32, u32)> {
    if !on {
        return ranges;
    }
    let ranges = merged(ranges);
    let holds = |c: u32| ranges.binary_search_by(|&(lo, hi)| if hi < c { std::cmp::Ordering::Less } else if lo > c { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Equal }).is_ok();
    let mut out = ranges.clone();
    for group in case_groups() {
        if group.iter().any(|&c| holds(c)) {
            out.extend(group.iter().map(|&c| (c, c)));
        }
    }
    merged(out)
}

struct Reader<'a> {
    c: &'a [char],
    i: usize,
    flags: Flags,
}

fn any() -> Result<Pattern, String> {
    Pattern::symbols(&[(0, TOP)]).and_then(|p| p.star()).map_err(refused)
}

fn class(ranges: &[(u32, u32)]) -> Result<Pattern, String> {
    if ranges.is_empty() {
        return Ok(Pattern::nothing());
    }
    Pattern::symbols(ranges).map_err(refused)
}

/// The ranges not in `ranges`, which are sorted and merged.
fn complement(ranges: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut next = 0u32;
    for &(lo, hi) in ranges {
        if lo > next {
            out.push((next, lo - 1));
        }
        next = hi.saturating_add(1);
    }
    if next <= TOP {
        out.push((next, TOP));
    }
    out
}

fn merged(mut ranges: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    ranges.sort_unstable();
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (lo, hi) in ranges {
        match out.last_mut() {
            Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
            _ => out.push((lo, hi)),
        }
    }
    out
}

/// `\s`: space, tab, line feed, carriage return.
const SPACE: [(u32, u32); 3] = [(9, 10), (13, 13), (32, 32)];

impl Reader<'_> {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }

    fn alternatives(&mut self, top: bool) -> Result<Vec<Pattern>, String> {
        let mut out = vec![self.branch(top)?];
        while self.peek() == Some('|') {
            self.i += 1;
            out.push(self.branch(top)?);
        }
        Ok(out)
    }

    fn branch(&mut self, top: bool) -> Result<Pattern, String> {
        let mut parts = Vec::new();
        let start = top && self.peek() == Some('^');
        if start && self.flags.multiline {
            return Err("an anchor under the flag m (multi-line) is not evaluated".into());
        }
        if start {
            self.i += 1;
        } else if top {
            parts.push(any()?);
        }
        let mut end = false;
        while let Some(c) = self.peek() {
            match c {
                '|' | ')' => break,
                '$' if top && matches!(self.c.get(self.i + 1), None | Some('|')) => {
                    if self.flags.multiline {
                        return Err("an anchor under the flag m (multi-line) is not evaluated".into());
                    }
                    self.i += 1;
                    end = true;
                    break;
                }
                '^' | '$' => return Err(format!("an anchor {c:?} inside a pattern is not evaluated")),
                _ => parts.push(self.piece()?),
            }
        }
        if top && !end {
            parts.push(any()?);
        }
        Pattern::seq(&parts).map_err(refused)
    }

    fn piece(&mut self) -> Result<Pattern, String> {
        let atom = self.atom()?;
        let (least, most) = match self.peek() {
            Some('{') => self.count()?,
            Some(q @ ('?' | '*' | '+')) => {
                self.i += 1;
                match q {
                    '?' => (0, Some(1)),
                    '*' => (0, None),
                    _ => (1, None),
                }
            }
            _ => return Ok(atom),
        };
        if self.peek() == Some('?') {
            self.i += 1;
        }
        if matches!(self.peek(), Some('?' | '*' | '+' | '{')) {
            return Err(format!("a second quantifier at {}", self.i));
        }
        repeat(&atom, least, most)
    }

    /// `{n}`, `{n,}` or `{n,m}`, read to its `}`.
    fn count(&mut self) -> Result<(u32, Option<u32>), String> {
        let close = self.c[self.i..].iter().position(|&c| c == '}').ok_or("a { with no }")?;
        let body: String = self.c[self.i + 1..self.i + close].iter().collect();
        let number = |s: &str| -> Result<u32, String> {
            let n: u32 = s.parse().map_err(|_| format!("{{{body}}} is not a count"))?;
            if n > MAX_REPEAT {
                return Err(format!("{{{body}}} repeats more than {MAX_REPEAT} times"));
            }
            Ok(n)
        };
        let out = match body.split_once(',') {
            None => {
                let n = number(&body)?;
                (n, Some(n))
            }
            Some((n, "")) => (number(n)?, None),
            Some((n, m)) => {
                let (n, m) = (number(n)?, number(m)?);
                if m < n {
                    return Err(format!("{{{body}}} has its most below its least"));
                }
                (n, Some(m))
            }
        };
        self.i += close + 1;
        Ok(out)
    }

    fn atom(&mut self) -> Result<Pattern, String> {
        let c = self.peek().ok_or("a pattern that ends where an atom is due")?;
        self.i += 1;
        match c {
            '(' => {
                if self.c.get(self.i..self.i + 2) == Some(&['?', ':']) {
                    self.i += 2;
                }
                let inner = self.alternatives(false)?;
                if self.peek() != Some(')') {
                    return Err("a ( with no )".into());
                }
                self.i += 1;
                Pattern::alt(&inner).map_err(refused)
            }
            '[' => self.class(),
            '.' if self.flags.dot_all => class(&[(0, TOP)]),
            '.' => class(&[(0, 9), (11, 12), (14, TOP)]),
            '\\' => {
                let r = self.escape()?;
                // one character is folded under `i`; \s, \d and their kin are not
                let one = r.len() == 1 && r[0].0 == r[0].1;
                class(&fold(r, one && self.flags.fold))
            }
            '?' | '*' | '+' | '{' => Err(format!("{c:?} with nothing to repeat")),
            ')' | ']' | '}' => Err(format!("an unescaped {c:?}")),
            c => class(&fold(vec![(c as u32, c as u32)], self.flags.fold)),
        }
    }

    /// The ranges of the escape after a `\`.
    fn escape(&mut self) -> Result<Vec<(u32, u32)>, String> {
        let c = self.peek().ok_or("a pattern that ends in \\")?;
        self.i += 1;
        let one = |c: char| Ok(vec![(c as u32, c as u32)]);
        match c {
            'n' => one('\n'),
            'r' => one('\r'),
            't' => one('\t'),
            '\\' | '|' | '.' | '?' | '*' | '+' | '(' | ')' | '{' | '}' | '[' | ']' | '^' | '$' | '-' => one(c),
            's' => Ok(SPACE.to_vec()),
            'S' => Ok(complement(&SPACE)),
            'd' => Ok(DIGITS.to_vec()),
            'D' => Ok(complement(&DIGITS)),
            'w' | 'W' | 'i' | 'I' | 'c' | 'C' | 'p' | 'P' => Err(format!("\\{c} is a Unicode category: not evaluated")),
            '1'..='9' => Err(format!("the back-reference \\{c} is not evaluated")),
            _ => Err(format!("\\{c} is not an escape read here")),
        }
    }

    /// A class, after its `[`: its characters and ranges (with their case
    /// variants under `i`) and its multi-character escapes, negated by `^`,
    /// less a class after `-[` by fastwsp's `both` and `complement`.
    fn class(&mut self) -> Result<Pattern, String> {
        let negated = self.peek() == Some('^');
        if negated {
            self.i += 1;
        }
        let (mut chars, mut escapes) = (Vec::new(), Vec::new());
        let mut less = None;
        loop {
            let c = self.peek().ok_or("a [ with no ]")?;
            if c == ']' {
                self.i += 1;
                if chars.is_empty() && escapes.is_empty() {
                    return Err("an empty class".into());
                }
                break;
            }
            if c == '-' && self.c.get(self.i + 1) == Some(&'[') {
                if chars.is_empty() && escapes.is_empty() {
                    return Err("a class subtraction with nothing to subtract from".into());
                }
                self.i += 2;
                less = Some(self.class()?);
                if self.peek() != Some(']') {
                    return Err("a class subtraction that is not the last part of its class".into());
                }
                self.i += 1;
                break;
            }
            self.i += 1;
            let lo = if c == '\\' {
                let r = self.escape()?;
                if r.len() != 1 || r[0].0 != r[0].1 {
                    escapes.extend(r);
                    continue;
                }
                r[0].0
            } else {
                c as u32
            };
            if self.peek() == Some('-') && !matches!(self.c.get(self.i + 1), Some(']' | '[') | None) {
                self.i += 1;
                let h = self.peek().ok_or("a [ with no ]")?;
                self.i += 1;
                let hi = if h == '\\' {
                    let r = self.escape()?;
                    if r.len() != 1 || r[0].0 != r[0].1 {
                        return Err("a range that ends in a class".into());
                    }
                    r[0].0
                } else {
                    h as u32
                };
                if hi < lo {
                    return Err(format!("the range {:?}-{:?} runs backwards", char::from_u32(lo).unwrap_or('?'), h));
                }
                chars.push((lo, hi));
            } else {
                chars.push((lo, lo));
            }
        }
        let mut ranges = fold(chars, self.flags.fold);
        ranges.extend(escapes);
        let ranges = merged(ranges);
        let base = class(&if negated { complement(&ranges) } else { ranges })?;
        match less {
            None => Ok(base),
            Some(less) => Pattern::both(&[base, less.complement().map_err(refused)?]).map_err(refused),
        }
    }
}

/// `atom` at least `least` and at most `most` times (no most: any number).
fn repeat(atom: &Pattern, least: u32, most: Option<u32>) -> Result<Pattern, String> {
    let mut parts: Vec<Pattern> = (0..least).map(|_| atom.clone()).collect();
    match most {
        None => parts.push(atom.star().map_err(refused)?),
        Some(m) => {
            let optional = Pattern::alt(&[Pattern::empty(), atom.clone()]).map_err(refused)?;
            parts.extend((least..m).map(|_| optional.clone()));
        }
    }
    Pattern::seq(&parts).map_err(refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pattern: &str, text: &str) -> bool {
        matches(&compile(pattern, "").unwrap(), text)
    }

    fn refusal(pattern: &str) -> String {
        compile(pattern, "").unwrap_err()
    }

    #[test]
    fn a_pattern_matches_part_of_a_text_unless_anchored() {
        assert!(m("ab", "xaby") && !m("ab", "a b"));
        assert!(m("^ab", "abx") && !m("^ab", "xab"));
        assert!(m("ab$", "xab") && !m("ab$", "abx"));
        assert!(m("^ab$", "ab") && !m("^ab$", "abab"));
        assert!(m("", "anything") && m("^$", "") && !m("^$", "x"));
        assert!(m("^a|b$", "ax") && m("^a|b$", "xb") && !m("^a|b$", "xa"));
    }

    #[test]
    fn the_shipped_digest_pattern_holds_exactly_64_lowercase_hex_digits() {
        let digest = "0123456789abcdef".repeat(4);
        assert!(m("^[0-9a-f]{64}$", &digest));
        assert!(!m("^[0-9a-f]{64}$", &digest[1..]), "63 digits");
        assert!(!m("^[0-9a-f]{64}$", &format!("{digest}0")), "65 digits");
        assert!(!m("^[0-9a-f]{64}$", &digest.to_uppercase()));
    }

    #[test]
    fn quantifiers_groups_and_classes() {
        assert!(m("^a?b*c+$", "c") && m("^a?b*c+$", "abbcc") && !m("^a?b*c+$", "ab"));
        assert!(m("^(ab){2}$", "abab") && !m("^(ab){2}$", "ab"));
        assert!(m("^(?:ab){1,}$", "ababab") && !m("^(?:ab){1,}$", ""));
        assert!(m("^a{1,3}$", "aaa") && !m("^a{1,3}$", "aaaa") && m("^a{0}$", ""));
        assert!(m("^a+?$", "aa"), "a reluctant quantifier matches the same texts");
        assert!(m("^[^a-c]$", "d") && !m("^[^a-c]$", "b"));
        assert!(m("^[-a]$", "-") && m("^[a-]$", "-") && m("^a{2}b$", "aab"));
        assert!(m("^[a\\-z]$", "-") && !m("^[a\\-z]$", "b"));
        assert!(m("^[\\s]$", "\t") && m("^\\S$", "x") && !m("^\\S$", " "));
        assert!(m("^[a-c\\]]$", "]") && m("^[\\[-\\]]$", "\\"));
        assert!(m("^.$", "é") && !m("^.$", "\n") && m("^\\.$", ".") && !m("^\\.$", "x"));
        assert!(m("^\\n\\r\\t$", "\n\r\t"));
        assert!(m("^[ab][cd]|x$", "bc"));
    }

    #[test]
    fn a_class_can_hold_no_character() {
        // the complement of everything: a class that matches no character
        let all = format!("[^{}-{}]", '\u{0}', '\u{10FFFF}');
        assert!(!m(&format!("^{all}$"), "a") && m(&format!("^{all}?$"), ""));
    }

    #[test]
    fn what_is_not_read_is_refused_with_why() {
        assert_eq!(compile("a", "iz").unwrap_err(), "sh:flags \"iz\" holds 'z', which is not a flag");
        assert!(compile("^a", "m").unwrap_err().contains("under the flag m"));
        assert!(compile("a$", "m").unwrap_err().contains("under the flag m"));
        assert!(refusal("\\w").contains("Unicode category"));
        assert!(refusal("\\p{L}").contains("Unicode category"));
        assert!(refusal("(a)\\1").contains("back-reference"));
        assert!(refusal("\\q").contains("not an escape"));
        assert!(refusal("[-[b]]").contains("nothing to subtract from"));
        assert!(refusal("[a-[b]c]").contains("not the last part of its class"));
        assert!(refusal("a^b").contains("anchor"));
        assert!(refusal("a$b").contains("anchor"));
        assert!(refusal("(^a)").contains("anchor"));
        assert!(refusal("*a").contains("nothing to repeat"));
        assert!(refusal("a**").contains("second quantifier"));
        assert!(refusal("a)").contains("unexpected ')'"));
        assert!(refusal("]").contains("unescaped"));
        assert!(refusal("(a").contains("no )"));
        assert!(refusal("[ab").contains("no ]"));
        assert!(refusal("[a-").contains("no ]"));
        assert!(refusal("a{2").contains("no }"));
        assert!(refusal("a{x}").contains("is not a count"));
        assert!(refusal("a{3,2}").contains("most below its least"));
        assert!(refusal("a{300}").contains("more than 256"));
        assert!(refusal("[z-a]").contains("runs backwards"));
        assert!(refusal("[a-\\s]").contains("ends in a class"));
        assert!(refusal("\\").contains("ends in \\"));
        assert!(refusal("[]").contains("an empty class"));
        assert!(refusal("[]a]").contains("an empty class"));
    }

    fn f(pattern: &str, flags: &str, text: &str) -> bool {
        matches(&compile(pattern, flags).unwrap(), text)
    }

    #[test]
    fn digits_are_unicodes_decimal_digits() {
        assert!(m("^\\d+$", "0123456789") && m("^\\d$", "\u{661}") && m("^\\d$", "\u{1D7CE}"));
        assert!(!m("^\\d$", "\u{b2}") && !m("^\\d$", "\u{2167}") && !m("^\\d$", "a"), "No and Nl are not Nd");
        assert!(m("^\\D$", "a") && !m("^\\D$", "7") && m("^[\\d.]+$", "3.14") && m("^[^\\d]$", "x") && !m("^[^\\d]$", "5"));
        assert!(m("^[\\S]$", "x") && !m("^[\\S]$", " ") && m("^[^\\S]$", "\t"));
        // the table, checked against Rust's own Unicode tables: every Nd is numeric, and the ASCII ones are digits
        let count: u32 = DIGITS.iter().map(|&(lo, hi)| hi - lo + 1).sum();
        assert_eq!((DIGITS.len(), count), (72, 770));
        for &(lo, hi) in &DIGITS {
            assert_eq!((hi - lo + 1) % 10, 0, "decimal digits come in tens: {lo:X}");
            assert!((lo..=hi).all(|c| char::from_u32(c).is_some_and(char::is_numeric)), "{lo:X}-{hi:X}");
        }
        assert!(DIGITS.windows(2).all(|w| w[0].1 + 1 < w[1].0), "sorted and merged");
    }

    #[test]
    fn a_character_another_maps_to_has_a_case_of_its_own() {
        let uncased = |c: char| c.to_lowercase().eq([c]) && c.to_uppercase().eq([c]);
        for c in (0..=TOP).filter_map(char::from_u32).filter(|&c| !uncased(c)) {
            for image in [c.to_lowercase().collect::<Vec<_>>(), c.to_uppercase().collect()] {
                if let [one] = image[..] {
                    assert!(!uncased(one), "{:X} maps to {:X}, which has no case", c as u32, one as u32);
                }
            }
        }
    }

    #[test]
    fn a_class_less_another_by_fastwsp() {
        assert!(m("^[a-z-[aeiou]]+$", "bcd") && !m("^[a-z-[aeiou]]$", "a") && !m("^[a-z-[aeiou]]$", "B"));
        assert!(m("^[a-z-[b-y-[c]]]+$", "acz") && !m("^[a-z-[b-y-[c]]]$", "b"), "nested");
        assert!(m("^[^a-[b]]$", "c") && !m("^[^a-[b]]$", "a") && !m("^[^a-[b]]$", "b"), "a negated class less another");
        assert!(m("^[\\d-[0-4]]$", "7") && !m("^[\\d-[0-4]]$", "3"));
        assert!(!m("^[a-[a]]?$", "a") && m("^[a-[a]]?$", ""), "a class less itself holds nothing");
    }

    #[test]
    fn flags_as_xpath_reads_them() {
        // s: the dot matches line ends
        assert!(f("^a.b$", "s", "a\nb") && !f("^a.b$", "", "a\nb") && f("^a.b$", "s", "a\rb"));
        // x: whitespace is removed, but not inside a class
        assert!(f("^a b\tc$", "x", "abc") && f("^[ ]$", "x", " ") && !f("^[ ]$", "x", "") && f("^a{1, 2}$", "x", "aa"));
        assert!(compile("^a\\ b$", "x").unwrap_err().contains("is not an escape read here"), "an escaped space is no escape, with or without x");
        // q: every character stands for itself, anywhere; m, s and x have no effect
        assert!(f("a.b", "q", "xa.by") && !f("a.b", "q", "axb") && f("^a", "qm", "x^ay") && f("a b", "qx", "a b") && !f("a b", "qx", "ab"));
        assert!(f("A.B", "qi", "a.b"));
        // i: a character or a range matches its case variants, by fn:lower-case and fn:upper-case
        assert!(f("^x$", "i", "X") && f("^[a-c]+$", "i", "AbC") && !f("^[a-c]$", "i", "d"));
        assert!(f("^[A-Z]$", "i", "z") && f("^[A-Z]$", "i", "\u{212A}"), "the Kelvin sign's lower case is k");
        assert!(f("^k$", "i", "\u{212A}") && f("^\u{212A}$", "i", "K"));
        assert!(!f("^[^Q]$", "i", "q") && !f("^[^Q]$", "i", "Q") && f("^[^Q]$", "i", "r"), "a negated group excludes the variants too");
        assert!(!f("^[A-Z-[IO]]$", "i", "i") && !f("^[A-Z-[IO]]$", "i", "o") && f("^[A-Z-[IO]]$", "i", "b"));
        assert!(f("^\u{df}$", "i", "\u{1E9E}") && f("^\u{1E9E}$", "i", "\u{df}"), "sharp s and capital sharp s share a lower case");
        assert!(f("^\\.$", "i", ".") && f("^\\d$", "i", "4") && !f("^\\s$", "i", "S"), "escapes of more than one character are unaffected");
        // m: a pattern with no anchor is the same pattern
        assert!(f("ab", "m", "xaby") && f("ab", "ms", "ab"));
    }

    #[test]
    fn fastwsp_refuses_what_passes_its_limits() {
        // 300 different letters in a row: past fastwsp's 256 nodes
        let long: String = (0..300).map(|i| char::from_u32(0x4E00 + i).unwrap()).collect();
        assert!(refusal(&long).starts_with("fastwsp refused the pattern"), "{}", refusal(&long));
        // a pattern whose automaton needs more states than the budget
        let states = "^(a|b)*a(a|b){12}$";
        assert!(refusal(states).starts_with("fastwsp refused the automaton"), "{}", refusal(states));
    }
}
