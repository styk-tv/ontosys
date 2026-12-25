//! `sh:pattern`: an XPath regular expression read into fastwsp's patterns
//! (PATTERN-DERIVATIVE) over Unicode scalar values, compiled to an automaton
//! under fastwsp's budget of states, and matched exactly.
//!
//! What is read: characters, `.`, classes with ranges and `^`, the escapes of
//! one character and `\s`/`\S`, groups (also `(?:`), `|`, `?`, `*`, `+`,
//! `{n}`, `{n,}`, `{n,m}` (a reluctant `?` after one matches the same texts),
//! and `^`/`$` at the ends of a top-level branch. As `fn:matches` has it, a
//! pattern matches a text when it matches some part of it, unless anchored.
//! Anything else is refused with why, and the constraint goes unevaluated:
//! the Unicode categories (`\d`, `\w`, `\p{..}`, `\i`, `\c`), back-references,
//! class subtraction, an anchor inside, and any flag.

use fastwsp::ground::pattern::{Automaton, Pattern, MAX_STATES};

/// The greatest Unicode scalar value.
const TOP: u32 = 0x10FFFF;

/// The most times a counted repetition may repeat.
const MAX_REPEAT: u32 = 256;

/// The automaton of `source` with `flags`, or why it is not read.
pub fn compile(source: &str, flags: &str) -> Result<Automaton, String> {
    if !flags.is_empty() {
        return Err(format!("sh:flags \"{flags}\" are not evaluated"));
    }
    let pattern = read(source)?;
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

/// The pattern `source` reads as, its unanchored ends opened to any text.
pub fn read(source: &str) -> Result<Pattern, String> {
    let chars: Vec<char> = source.chars().collect();
    let mut r = Reader { c: &chars, i: 0 };
    let branches = r.alternatives(true)?;
    if r.i < chars.len() {
        return Err(format!("unexpected {:?} at {}", chars[r.i], r.i));
    }
    Pattern::alt(&branches).map_err(refused)
}

struct Reader<'a> {
    c: &'a [char],
    i: usize,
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
            '.' => class(&[(0, 9), (11, 12), (14, TOP)]),
            '\\' => class(&self.escape(false)?),
            '?' | '*' | '+' | '{' => Err(format!("{c:?} with nothing to repeat")),
            ')' | ']' | '}' => Err(format!("an unescaped {c:?}")),
            c => class(&[(c as u32, c as u32)]),
        }
    }

    /// The ranges of the escape after a `\`.
    fn escape(&mut self, in_class: bool) -> Result<Vec<(u32, u32)>, String> {
        let c = self.peek().ok_or("a pattern that ends in \\")?;
        self.i += 1;
        let one = |c: char| Ok(vec![(c as u32, c as u32)]);
        match c {
            'n' => one('\n'),
            'r' => one('\r'),
            't' => one('\t'),
            '\\' | '|' | '.' | '?' | '*' | '+' | '(' | ')' | '{' | '}' | '[' | ']' | '^' | '$' | '-' => one(c),
            's' => Ok(SPACE.to_vec()),
            'S' if !in_class => Ok(complement(&SPACE)),
            'd' | 'D' | 'w' | 'W' | 'i' | 'I' | 'c' | 'C' | 'p' | 'P' => Err(format!("\\{c} is a Unicode category: not evaluated")),
            '1'..='9' => Err(format!("the back-reference \\{c} is not evaluated")),
            _ => Err(format!("\\{c} is not an escape read here")),
        }
    }

    /// A class, after its `[`.
    fn class(&mut self) -> Result<Pattern, String> {
        let negated = self.peek() == Some('^');
        if negated {
            self.i += 1;
        }
        let mut ranges = Vec::new();
        loop {
            let c = self.peek().ok_or("a [ with no ]")?;
            if c == ']' {
                self.i += 1;
                if ranges.is_empty() {
                    return Err("an empty class".into());
                }
                break;
            }
            if c == '-' && self.c.get(self.i + 1) == Some(&'[') {
                return Err("class subtraction is not evaluated".into());
            }
            self.i += 1;
            let lo = if c == '\\' {
                let r = self.escape(true)?;
                if r.len() != 1 || r[0].0 != r[0].1 {
                    ranges.extend(r);
                    continue;
                }
                r[0].0
            } else {
                c as u32
            };
            if self.peek() == Some('-') && self.c.get(self.i + 1) == Some(&'[') {
                return Err("class subtraction is not evaluated".into());
            }
            if self.peek() == Some('-') && !matches!(self.c.get(self.i + 1), Some(']') | None) {
                self.i += 1;
                let h = self.peek().ok_or("a [ with no ]")?;
                self.i += 1;
                let hi = if h == '\\' {
                    let r = self.escape(true)?;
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
                ranges.push((lo, hi));
            } else {
                ranges.push((lo, lo));
            }
        }
        let ranges = merged(ranges);
        class(&if negated { complement(&ranges) } else { ranges })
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
        assert_eq!(compile("a", "i").unwrap_err(), "sh:flags \"i\" are not evaluated");
        assert!(refusal("\\d").contains("Unicode category"));
        assert!(refusal("[\\S]").contains("is not an escape read here"));
        assert!(refusal("(a)\\1").contains("back-reference"));
        assert!(refusal("\\q").contains("not an escape"));
        assert!(refusal("[a-[b]]").contains("subtraction"));
        assert!(refusal("[-[b]]").contains("subtraction"));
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
