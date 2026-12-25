//! Numbers in literals, read exactly by fastwsp (WIDE-INTEGER, WIDE-RATIONAL):
//! `xsd:integer`, the integer types derived from it and `xsd:decimal`, at any
//! size a budget of limbs holds. `xsd:double` and `xsd:float` texts are read
//! exactly too, then rounded to their nearest double by fastwsp, as XSD 1.1
//! maps them; numbers of two types are compared as XPath promotes them.
//! Terms are ordered as SPARQL's `<` orders them, dates and times by
//! [`super::time`], and as `ORDER BY` sorts them ([`sort_order`]); integers
//! and decimals are summed exactly, as `SUM` adds them ([`sum`]).

use std::cmp::Ordering;

use fastwsp::ground::wide::{WideInteger, WideRational};
use oxigraph::model::{Literal, NamedNode, Term};

use super::time::{self, Moment};

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// Limbs of 64 bits a number may take: 4,096 bits, past 1,200 digits.
const BUDGET: u32 = 64;

/// The integer types, each with the least and the greatest value it allows.
const INTEGERS: [(&str, Option<i128>, Option<i128>); 13] = [
    ("integer", None, None),
    ("nonPositiveInteger", None, Some(0)),
    ("negativeInteger", None, Some(-1)),
    ("nonNegativeInteger", Some(0), None),
    ("positiveInteger", Some(1), None),
    ("long", Some(i64::MIN as i128), Some(i64::MAX as i128)),
    ("int", Some(i32::MIN as i128), Some(i32::MAX as i128)),
    ("short", Some(i16::MIN as i128), Some(i16::MAX as i128)),
    ("byte", Some(i8::MIN as i128), Some(i8::MAX as i128)),
    ("unsignedLong", Some(0), Some(u64::MAX as i128)),
    ("unsignedInt", Some(0), Some(u32::MAX as i128)),
    ("unsignedShort", Some(0), Some(u16::MAX as i128)),
    ("unsignedByte", Some(0), Some(u8::MAX as i128)),
];

/// What a term is as a number.
#[derive(Debug, Clone, PartialEq)]
pub enum Number {
    /// Its exact value.
    Exact(WideRational),
    /// The value of an `xsd:double`.
    Double(f64),
    /// The value of an `xsd:float`.
    Float(f32),
    /// A number past the budget, or whose value is not known here: why.
    Unread(String),
    /// A literal of a numeric type whose text is not of that type.
    IllFormed,
    /// Not a numeric literal.
    NotNumeric,
}

/// The local name of an XSD datatype IRI.
fn xsd_local(datatype: &str) -> Option<&str> {
    datatype.strip_prefix(XSD)
}

/// The text of an integer, `[+-]?[0-9]+`, as fastwsp reads it (`-?[0-9]+`).
fn integer_text(text: &str) -> Option<&str> {
    let body = text.strip_prefix('+').unwrap_or(text);
    let digits = body.strip_prefix('-').unwrap_or(body);
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(body)
}

fn integer(text: &str) -> Result<Option<WideInteger>, String> {
    let Some(body) = integer_text(text) else { return Ok(None) };
    WideInteger::parse(body, BUDGET).map(Some).map_err(|e| format!("fastwsp refused the integer: {e}"))
}

/// `[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)`, exactly, read by fastwsp's own decimal
/// reader (`-?[0-9]+(\.[0-9]+)?`) once XSD's other forms (`+1`, `1.`, `.5`)
/// are written as it reads them.
fn decimal(text: &str) -> Result<Option<WideRational>, String> {
    let (sign, body) = match text.as_bytes().first() {
        Some(b'-') => ("-", &text[1..]),
        Some(b'+') => ("", &text[1..]),
        _ => ("", text),
    };
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !digits(whole) || !digits(fraction) {
        return Ok(None);
    }
    let whole = if whole.is_empty() { "0" } else { whole };
    let text = if fraction.is_empty() { format!("{sign}{whole}") } else { format!("{sign}{whole}.{fraction}") };
    WideRational::parse(&text, BUDGET).map(Some).map_err(|e| format!("fastwsp refused the decimal: {e}"))
}

/// A double or float text, read exactly.
#[derive(Debug, Clone, PartialEq)]
enum Floating {
    /// Its exact value (a negative zero is zero).
    Exact(WideRational),
    /// `INF`, `-INF` or `NaN`.
    Special(f64),
}

/// How far from the point a double or float text's first digit may be before
/// its value is past every float (at least 10^400) or nearer zero than any
/// (below 10^-400).
const FAR: i128 = 400;

/// `(\+|-)?([0-9]+(\.[0-9]*)?|\.[0-9]+)([Ee](\+|-)?[0-9]+)?|(\+|-)?INF|NaN`,
/// XSD 1.1's lexical space of `xsd:double` and `xsd:float`, read exactly by
/// fastwsp; `Ok(None)` where the text is not of it.
fn floating(text: &str) -> Result<Option<Floating>, String> {
    match text {
        "NaN" => return Ok(Some(Floating::Special(f64::NAN))),
        "INF" | "+INF" => return Ok(Some(Floating::Special(f64::INFINITY))),
        "-INF" => return Ok(Some(Floating::Special(f64::NEG_INFINITY))),
        _ => {}
    }
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let exponent = match exponent.map(integer_text) {
        None => 0,
        // an exponent past an i64 is past every float, or nearer zero than any: its sign says which
        Some(Some(e)) => e.parse::<i64>().map_or(if e.starts_with('-') { -i128::from(i64::MAX) } else { i128::from(i64::MAX) }, i128::from),
        Some(None) => return Ok(None),
    };
    let (sign, body) = match mantissa.as_bytes().first() {
        Some(b'-') => ("-", &mantissa[1..]),
        Some(b'+') => ("", &mantissa[1..]),
        _ => ("", mantissa),
    };
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !digits(whole) || !digits(fraction) {
        return Ok(None);
    }
    // the value is 0.d × 10^point, d the digits without their leading and trailing zeros
    let all = format!("{whole}{fraction}");
    let d = all.trim_matches('0');
    let point = whole.len() as i128 - (all.len() - all.trim_start_matches('0').len()) as i128 + exponent;
    let text = if d.is_empty() || point < -FAR {
        "0".to_string()
    } else if point > FAR {
        let infinity = if sign == "-" { f64::NEG_INFINITY } else { f64::INFINITY };
        return Ok(Some(Floating::Special(infinity)));
    } else if point <= 0 {
        format!("{sign}0.{}{d}", "0".repeat(point.unsigned_abs() as usize))
    } else if point as usize >= d.len() {
        format!("{sign}{d}{}", "0".repeat(point as usize - d.len()))
    } else {
        let (a, b) = d.split_at(point as usize);
        format!("{sign}{a}.{b}")
    };
    WideRational::parse(&text, BUDGET).map(|r| Some(Floating::Exact(r))).map_err(|e| format!("fastwsp refused the number: {e}"))
}

/// The double nearest `r`, ties to even, by fastwsp; past the greatest
/// double, an infinity, as IEEE 754 rounds (fastwsp refuses exactly those).
fn nearest_double(r: &WideRational) -> f64 {
    r.nearest_f64().unwrap_or(if r.numerator().signum() < 0 { f64::NEG_INFINITY } else { f64::INFINITY })
}

/// The float nearest `r`, ties to even; past the greatest float, an
/// infinity. It is the double nearest `r` rounded again to a float, unless
/// that double lies halfway between two floats: `r` may then lie on either
/// side of it, and the float is not known here.
fn nearest_float(r: &WideRational) -> Result<f32, String> {
    let d = nearest_double(r);
    let m = d.abs();
    if m.is_infinite() {
        return Ok(d as f32);
    }
    // the float nearest m, and (where m is not one) the float on m's other side; past the greatest float, 2^128
    let g = m as f32;
    let back = if g.is_infinite() { 2f64.powi(128) } else { f64::from(g) };
    if back != m {
        let other = f64::from(f32::from_bits(if back < m { g.to_bits() + 1 } else { g.to_bits() - 1 }));
        if (other - m).abs() == (back - m).abs() {
            return Err(format!("the value {r} is nearest a double halfway between two floats, so its float is not known here"));
        }
    }
    Ok(if d.is_sign_negative() { -g } else { g })
}

/// The value of a literal of a numeric XSD type.
pub fn literal(l: &Literal) -> Number {
    let datatype = l.datatype();
    let Some(local) = xsd_local(datatype.as_str()) else { return Number::NotNumeric };
    if let Some(&(_, least, greatest)) = INTEGERS.iter().find(|(name, ..)| *name == local) {
        return match integer(l.value()) {
            Ok(Some(n)) => {
                let within = |bound: Option<i128>, ok: Ordering| match bound {
                    None => true,
                    Some(b) => WideInteger::new(b, BUDGET).map(|b| n.cmp(&b) != ok).unwrap_or(false),
                };
                if within(least, Ordering::Less) && within(greatest, Ordering::Greater) {
                    Number::Exact(WideRational::integer(&n))
                } else {
                    Number::IllFormed
                }
            }
            Ok(None) => Number::IllFormed,
            Err(why) => Number::Unread(why),
        };
    }
    match local {
        "decimal" => match decimal(l.value()) {
            Ok(Some(r)) => Number::Exact(r),
            Ok(None) => Number::IllFormed,
            Err(why) => Number::Unread(why),
        },
        "double" | "float" => match (floating(l.value()), local == "double") {
            (Ok(None), _) => Number::IllFormed,
            (Err(why), _) => Number::Unread(why),
            (Ok(Some(Floating::Special(v))), true) => Number::Double(v),
            (Ok(Some(Floating::Special(v))), false) => Number::Float(v as f32),
            (Ok(Some(Floating::Exact(r))), true) => Number::Double(nearest_double(&r)),
            (Ok(Some(Floating::Exact(r))), false) => nearest_float(&r).map_or_else(Number::Unread, Number::Float),
        },
        _ => Number::NotNumeric,
    }
}

/// How a value compares with a bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Compared {
    /// The value's order against the bound.
    Ordered(Ordering),
    /// The two cannot be compared: the value is not a number of the bound's
    /// kind, or is ill-formed. A fault of the data.
    Incomparable,
    /// Not compared here: why.
    Unread(String),
}

/// `value` against `bound`, as `sh:minInclusive` and its siblings compare:
/// by SPARQL's `<`, as [`order`] compares; a bound not ordered here, or one
/// SPARQL has no order for, leaves the comparison unread.
pub fn compare(value: &Term, bound: &Term) -> Compared {
    let b = match kind(bound) {
        Some(Kind::Unread(_, why)) => return Compared::Unread(format!("the bound: {why}")),
        Some(b) => b,
        None => return Compared::Unread(format!("the bound {bound} is ill-formed or not a literal")),
    };
    kind(value).map_or(Compared::Incomparable, |v| ordered(&v, &b))
}

/// The family of the numeric types, each promoted to the other's to compare.
const NUMERIC: &str = "numeric";

/// A number as XPath's promotion compares it.
enum Numeric {
    Exact(WideRational),
    /// A double's value, or a float's held exactly as a double: the value and
    /// whether it is a double.
    Rounded(f64, bool),
}

impl Numeric {
    /// The value, rounded to a double (`double`) or to a float.
    fn at(&self, double: bool) -> Result<f64, String> {
        match self {
            Numeric::Rounded(v, _) => Ok(*v),
            Numeric::Exact(r) if double => Ok(nearest_double(r)),
            Numeric::Exact(r) => nearest_float(r).map(f64::from),
        }
    }
}

/// Two numbers as XPath compares them: exactly where both are integers or
/// decimals; else promoted to doubles where either is a double, to floats
/// where not. `NaN` has no order.
fn numbers(a: &Numeric, b: &Numeric) -> Compared {
    if let (Numeric::Exact(x), Numeric::Exact(y)) = (a, b) {
        return Compared::Ordered(x.cmp(y));
    }
    let double = [a, b].iter().any(|n| matches!(n, Numeric::Rounded(_, true)));
    match (a.at(double), b.at(double)) {
        (Ok(x), Ok(y)) => x.partial_cmp(&y).map_or(Compared::Incomparable, Compared::Ordered),
        (Err(why), _) | (_, Err(why)) => Compared::Unread(why),
    }
}

/// What SPARQL's `<` orders a term as.
enum Kind {
    Number(Numeric),
    Text(String),
    Boolean(bool),
    Moment(Moment),
    /// A literal not ordered here: the family of datatypes SPARQL orders it
    /// among (its datatype's IRI, or [`NUMERIC`]), and why.
    Unread(String, String),
}

impl Kind {
    /// The family of datatypes SPARQL orders this kind among; no kind of
    /// one family has an order with a kind of another.
    fn family(&self) -> &str {
        match self {
            Kind::Number(_) => NUMERIC,
            Kind::Text(_) => "string",
            Kind::Boolean(_) => "boolean",
            Kind::Moment(m) => m.family(),
            Kind::Unread(family, _) => family,
        }
    }
}

/// The kind a term is ordered as: `None` where SPARQL has no order for it (an
/// IRI, a blank node, an ill-formed literal).
fn kind(t: &Term) -> Option<Kind> {
    let Term::Literal(l) = t else { return None };
    match literal(l) {
        Number::Exact(v) => return Some(Kind::Number(Numeric::Exact(v))),
        Number::Double(v) => return Some(Kind::Number(Numeric::Rounded(v, true))),
        Number::Float(v) => return Some(Kind::Number(Numeric::Rounded(f64::from(v), false))),
        Number::Unread(why) => return Some(Kind::Unread(NUMERIC.to_string(), why)),
        Number::IllFormed => return None,
        Number::NotNumeric => {}
    }
    let datatype = l.datatype().as_str();
    if l.language().is_some() {
        return Some(Kind::Unread(datatype.to_string(), format!("language-tagged strings are not ordered here: {t}")));
    }
    match xsd_local(datatype) {
        Some("string") => Some(Kind::Text(l.value().to_string())),
        Some("boolean") => match l.value() {
            "true" | "1" => Some(Kind::Boolean(true)),
            "false" | "0" => Some(Kind::Boolean(false)),
            _ => None,
        },
        // xsd:dateTimeStamp is xsd:dateTime with its timezone required
        Some(local) if time::KINDS.contains(&local) => match time::well_formed(local, l.value()) {
            Some(true) => Some(time::moment(local, l.value()).map_or_else(|why| Kind::Unread(if local == "dateTimeStamp" { "dateTime" } else { local }.to_string(), why), Kind::Moment)),
            _ => None,
        },
        _ => Some(Kind::Unread(datatype.to_string(), format!("values of {} are not ordered here", l.datatype()))),
    }
}

/// Two kinds by SPARQL's `<`.
fn ordered(a: &Kind, b: &Kind) -> Compared {
    match (a, b) {
        (Kind::Unread(family, why), other) | (other, Kind::Unread(family, why)) => {
            if *family == other.family() {
                Compared::Unread(why.clone())
            } else {
                Compared::Incomparable
            }
        }
        (Kind::Number(x), Kind::Number(y)) => numbers(x, y),
        // UTF-8's byte order is code point order
        (Kind::Text(x), Kind::Text(y)) => Compared::Ordered(x.cmp(y)),
        (Kind::Boolean(x), Kind::Boolean(y)) => Compared::Ordered(x.cmp(y)),
        // XSD's partial order within a kind: none within 14 hours where one has a timezone and the other none
        (Kind::Moment(x), Kind::Moment(y)) => x.partial_cmp(y).map_or(Compared::Incomparable, Compared::Ordered),
        _ => Compared::Incomparable,
    }
}

/// `a` against `b` by SPARQL's `<`, as `sh:lessThan` compares a value node
/// with another node: numbers exactly, strings by code point, `false` before
/// `true`, dates and times of one kind by XSD's partial order. A pair SPARQL
/// has no order for (an IRI, a blank node, an ill-formed literal, kinds of
/// two families, or two dates and times of which one has a timezone and is
/// within 14 hours of the other) cannot be compared; a pair of one family not
/// ordered here, such as two durations, is unread.
pub fn order(a: &Term, b: &Term) -> Compared {
    match (kind(a), kind(b)) {
        (Some(x), Some(y)) => ordered(&x, &y),
        _ => Compared::Incomparable,
    }
}

/// Two terms, or no term (`None`, unbound), as SPARQL's `ORDER BY` sorts
/// them: unbound first, then blank nodes, IRIs and literals; IRIs by their
/// text; literals by [`order`] where it orders them. Where SPARQL leaves the
/// order to the implementation it is a fixed one here: two blank nodes by
/// label, two literals `<` has no order for by datatype, language tag and
/// text. A pair `<` orders that is not ordered here is unread: why.
pub fn sort_order(a: Option<&Term>, b: Option<&Term>) -> Result<Ordering, String> {
    let rank = |t: Option<&Term>| match t {
        None => 0,
        Some(Term::BlankNode(_)) => 1,
        Some(Term::NamedNode(_)) => 2,
        Some(_) => 3,
    };
    match (a, b) {
        (Some(Term::BlankNode(x)), Some(Term::BlankNode(y))) => Ok(x.as_str().cmp(y.as_str())),
        (Some(Term::NamedNode(x)), Some(Term::NamedNode(y))) => Ok(x.as_str().cmp(y.as_str())),
        (Some(x @ Term::Literal(l)), Some(y @ Term::Literal(m))) => match order(x, y) {
            Compared::Ordered(o) => Ok(o),
            Compared::Unread(why) => Err(why),
            Compared::Incomparable => Ok((l.datatype().as_str(), l.language(), l.value()).cmp(&(m.datatype().as_str(), m.language(), m.value()))),
        },
        _ => Ok(rank(a).cmp(&rank(b))),
    }
}

/// What SPARQL's `SUM` gives for some terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sum {
    /// The sum, in XSD's canonical text.
    Value(Literal),
    /// A term that is not a number: SPARQL's error, with why.
    Error(String),
    /// Not summed here: why.
    Unread(String),
}

/// `terms` added as SPARQL's `SUM` adds them, by XPath's `op:numeric-add`
/// from 0: exactly, by fastwsp, where each is an integer or a decimal; an
/// `xsd:integer` where every term is of an integer type, else an
/// `xsd:decimal`. A sum with a double or a float is not taken here.
pub fn sum(terms: &[Term]) -> Sum {
    let mut total = WideRational::integer(&WideInteger::new(0, BUDGET).expect("0 is within any budget"));
    let mut integer = true;
    for t in terms {
        let Term::Literal(l) = t else { return Sum::Error(format!("{t} is not a number")) };
        match literal(l) {
            Number::Exact(r) => {
                integer &= xsd_local(l.datatype().as_str()).is_some_and(|local| INTEGERS.iter().any(|(name, ..)| *name == local));
                match total.checked_add(&r) {
                    Ok(x) => total = x,
                    Err(e) => return Sum::Unread(format!("fastwsp refused the sum: {e}")),
                }
            }
            Number::Double(_) | Number::Float(_) => return Sum::Unread(format!("a sum with a double or a float is not taken here: {t}")),
            Number::Unread(why) => return Sum::Unread(why),
            Number::IllFormed | Number::NotNumeric => return Sum::Error(format!("{t} is not a number")),
        }
    }
    let xsd = |local: &str| NamedNode::new_unchecked(format!("{XSD}{local}"));
    if integer {
        return Sum::Value(Literal::new_typed_literal(total.numerator().to_string(), xsd("integer")));
    }
    // a total of readable decimals has a text within the budget; kept fallible all the same
    decimal_text(&total).map_or_else(Sum::Unread, |text| Sum::Value(Literal::new_typed_literal(text, xsd("decimal"))))
}

/// XSD 1.1's canonical text of a decimal value: its digits with a point and
/// at least one digit after it, no other leading or trailing zero. The value
/// is scaled by ten until it is whole: one with no finite decimal text grows
/// past fastwsp's budget instead, an `Err`.
fn decimal_text(r: &WideRational) -> Result<String, String> {
    let ten = WideRational::integer(&WideInteger::new(10, BUDGET).expect("10 is within any budget"));
    let (mut scaled, mut places) = (r.clone(), 0usize);
    while scaled.denominator().to_string() != "1" {
        scaled = scaled.checked_mul(&ten).map_err(|e| format!("fastwsp refused the decimal text of {r}: {e}"))?;
        places += 1;
    }
    let n = scaled.numerator().to_string();
    let (sign, digits) = n.strip_prefix('-').map_or(("", n.as_str()), |d| ("-", d));
    if places == 0 {
        return Ok(format!("{sign}{digits}.0"));
    }
    let digits = format!("{digits:0>width$}", width = places + 1);
    let (whole, fraction) = digits.split_at(digits.len() - places);
    Ok(format!("{sign}{whole}.{fraction}"))
}

/// Whether a literal's text is of the datatype it names, for the datatypes
/// whose texts are checked here; another datatype is an `Err` with why.
pub fn well_formed(l: &Literal) -> Result<bool, String> {
    let datatype = l.datatype().as_str();
    match datatype {
        "http://www.w3.org/2001/XMLSchema#string" => return Ok(l.language().is_none()),
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString" => return Ok(l.language().is_some()),
        "http://www.w3.org/2001/XMLSchema#boolean" => return Ok(matches!(l.value(), "true" | "false" | "1" | "0")),
        // its lexical space is every string
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#HTML" => return Ok(true),
        _ => {}
    }
    if let Some(ok) = xsd_local(datatype).and_then(|local| time::well_formed(local, l.value())) {
        return Ok(ok);
    }
    if let Some("double" | "float") = xsd_local(datatype) {
        return Ok(!matches!(floating(l.value()), Ok(None)));
    }
    match literal(l) {
        Number::Exact(_) | Number::Double(_) | Number::Float(_) => Ok(true),
        Number::IllFormed => Ok(false),
        Number::Unread(why) => Err(why),
        Number::NotNumeric => Err(format!("the text of a <{datatype}> literal is not checked")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxigraph::model::NamedNode;

    fn lit(text: &str, local: &str) -> Literal {
        Literal::new_typed_literal(text, NamedNode::new_unchecked(format!("{XSD}{local}")))
    }

    fn typed(text: &str, local: &str) -> Term {
        Term::Literal(lit(text, local))
    }

    #[test]
    fn integers_and_decimals_compare_exactly_at_any_size() {
        let big = format!("1{}", "0".repeat(400));
        let bigger = format!("1{}1", "0".repeat(399));
        assert_eq!(compare(&typed(&bigger, "integer"), &typed(&big, "integer")), Compared::Ordered(Ordering::Greater));
        assert_eq!(compare(&typed("+0002", "integer"), &typed("2", "int")), Compared::Ordered(Ordering::Equal));
        assert_eq!(compare(&typed("1.50", "decimal"), &typed("3", "integer")), Compared::Ordered(Ordering::Less));
        assert_eq!(compare(&typed("-.5", "decimal"), &typed("-0.50", "decimal")), Compared::Ordered(Ordering::Equal));
        assert_eq!(compare(&typed("7.", "decimal"), &typed("7", "integer")), Compared::Ordered(Ordering::Equal));
        assert_eq!(compare(&typed("0.30000000000000000000000000001", "decimal"), &typed("0.3", "decimal")), Compared::Ordered(Ordering::Greater));
    }

    #[test]
    fn what_is_not_a_number_of_the_bound_is_incomparable() {
        let two = typed("2", "integer");
        assert_eq!(compare(&typed("two", "integer"), &two), Compared::Incomparable, "ill-formed");
        assert_eq!(compare(&Term::Literal(Literal::new_simple_literal("3")), &two), Compared::Incomparable, "a string");
        assert_eq!(compare(&Term::NamedNode(NamedNode::new_unchecked("http://e/x")), &two), Compared::Incomparable, "an IRI");
        assert_eq!(compare(&typed("300", "byte"), &two), Compared::Incomparable, "out of the type's range");
        assert_eq!(compare(&typed("0", "positiveInteger"), &two), Compared::Incomparable);
        assert_eq!(compare(&typed("-1", "unsignedByte"), &two), Compared::Incomparable);
        for bad in ["", "+", "-", ".", "1.2.3", "1e3", " 1"] {
            assert_eq!(literal(&lit(bad, "decimal")), Number::IllFormed, "{bad:?}");
        }
    }

    #[test]
    fn bounds_not_read_and_numbers_past_the_budget_are_unread_never_guessed() {
        let two = typed("2", "integer");
        assert!(matches!(compare(&two, &typed("1.000000059604644775390625", "float")), Compared::Unread(w) if w.starts_with("the bound: the value")));
        assert!(matches!(compare(&two, &typed("P1D", "duration")), Compared::Unread(w) if w.starts_with("the bound: values of <http://www.w3.org/2001/XMLSchema#duration>")));
        assert!(matches!(compare(&two, &typed("x", "integer")), Compared::Unread(w) if w.contains("ill-formed")));
        assert!(matches!(compare(&two, &Term::NamedNode(NamedNode::new_unchecked("http://e/x"))), Compared::Unread(w) if w.contains("not a literal")));
        let huge = "9".repeat(2000);
        assert!(matches!(compare(&typed(&huge, "integer"), &two), Compared::Unread(w) if w.starts_with("fastwsp refused the integer")));
        assert!(matches!(compare(&typed(&format!("0.{huge}"), "decimal"), &two), Compared::Unread(w) if w.starts_with("fastwsp refused the decimal")));
    }

    #[test]
    fn date_times_are_ordered_by_xsds_partial_order_and_families_never_mix() {
        let at = |s: &str| typed(s, "dateTime");
        let bound = at("2002-10-10T12:00:00-05:00");
        assert_eq!(compare(&at("2002-10-10T12:00:01-05:00"), &bound), Compared::Ordered(Ordering::Greater));
        assert_eq!(compare(&at("2002-10-10T17:00:00Z"), &bound), Compared::Ordered(Ordering::Equal));
        assert_eq!(compare(&typed("2002-10-10T17:00:00Z", "dateTimeStamp"), &bound), Compared::Ordered(Ordering::Equal), "a stamp is a dateTime");
        assert_eq!(compare(&at("2002-10-10T12:00:00"), &bound), Compared::Incomparable, "no timezone, within 14 hours");
        assert_eq!(compare(&at("2002-10-11T12:00:00"), &bound), Compared::Ordered(Ordering::Greater), "a day after");
        assert_eq!(compare(&at("2002-10-10T25:00:00"), &bound), Compared::Incomparable, "ill-formed");
        assert_eq!(compare(&typed("2002-10-10T12:00:00", "dateTimeStamp"), &bound), Compared::Incomparable, "a stamp without its timezone is ill-formed");
        assert_eq!(compare(&typed("2", "integer"), &bound), Compared::Incomparable, "a number is no date");
        assert!(matches!(compare(&typed("2", "integer"), &at("2002-10-10")), Compared::Unread(w) if w.contains("is ill-formed")));
        let past = at("2002-10-10T12:00:00.123456789012345678901234Z");
        assert!(matches!(compare(&past, &bound), Compared::Unread(w) if w.contains("oxsdatatypes does not hold")));
        assert!(matches!(compare(&typed("2", "integer"), &past), Compared::Unread(w) if w.starts_with("the bound: oxsdatatypes does not hold")));
        assert_eq!(order(&typed("2", "integer"), &past), Compared::Incomparable, "families never mix, held or not");
        let past_stamp = typed("2002-10-10T12:00:00.123456789012345678901234Z", "dateTimeStamp");
        assert!(matches!(order(&past_stamp, &bound), Compared::Unread(w) if w.contains("oxsdatatypes does not hold the dateTimeStamp")), "a stamp's family is dateTime");
        // each kind of date or time in its own family
        let date = typed("2002-10-10", "date");
        assert_eq!(order(&date, &typed("2003-01-01", "date")), Compared::Ordered(Ordering::Less));
        assert_eq!(order(&typed("2002-10-10Z", "date"), &typed("2002-10-10-05:00", "date")), Compared::Ordered(Ordering::Less));
        assert_eq!(order(&typed("12:00:00", "time"), &typed("09:30:00", "time")), Compared::Ordered(Ordering::Greater));
        assert_eq!(order(&typed("2002", "gYear"), &date), Compared::Incomparable, "a year is no date");
        assert!(matches!(order(&typed("P1D", "duration"), &typed("P2D", "duration")), Compared::Unread(w) if w.contains("XMLSchema#duration> are not ordered here")));
        assert_eq!(order(&date, &typed("1", "integer")), Compared::Incomparable);
        assert_eq!(order(&date, &at("2002-10-10T00:00:00Z")), Compared::Incomparable, "a date is no dateTime");
        assert_eq!(order(&typed("2002-02-30", "date"), &date), Compared::Incomparable, "an ill-formed date");
        assert_eq!(order(&typed("2.5", "double"), &date), Compared::Incomparable, "a double is a number");
        assert_eq!(order(&typed("true", "boolean"), &typed("2.5", "double")), Compared::Incomparable, "a boolean is no number");
        assert!(matches!(order(&typed(&"9".repeat(2000), "integer"), &typed("1", "double")), Compared::Unread(w) if w.contains("fastwsp refused")));
        let other = Term::Literal(Literal::new_typed_literal("1", NamedNode::new_unchecked("http://e/t")));
        assert_eq!(order(&other, &typed("1", "integer")), Compared::Incomparable, "no operator orders a datatype with another");
        assert!(matches!(order(&other, &other), Compared::Unread(w) if w.contains("<http://e/t> are not ordered here")));
        let en = Term::Literal(Literal::new_language_tagged_literal_unchecked("a", "en"));
        assert!(matches!(order(&en, &en), Compared::Unread(w) if w.contains("language-tagged")));
        assert_eq!(order(&typed("P1D", "duration"), &typed("true", "boolean")), Compared::Incomparable, "a duration is no boolean");
        assert_eq!(order(&en, &Term::Literal(Literal::new_simple_literal("a"))), Compared::Incomparable);
    }

    fn double(text: &str) -> Number {
        literal(&lit(text, "double"))
    }

    fn float(text: &str) -> Number {
        literal(&lit(text, "float"))
    }

    #[test]
    fn doubles_and_floats_are_read_exactly_then_rounded_by_fastwsp() {
        let d = |text: &str, v: f64| assert_eq!(double(text), Number::Double(v), "{text}");
        d("0.1", 0.1);
        d("+1.5E+2", 150.0);
        d(".5e1", 5.0);
        d("1.", 1.0);
        d("00012.3400e-1", 1.234);
        d("-0.0", 0.0);
        d("0e99999999999999999999", 0.0);
        d("4.9e-324", f64::from_bits(1));
        d("1e-400", 0.0);
        d("1e-500", 0.0);
        d("-1e-99999999999999999999", 0.0);
        d("1e309", f64::INFINITY);
        d("-1e309", f64::NEG_INFINITY);
        d("1e500", f64::INFINITY);
        d("-1e500", f64::NEG_INFINITY);
        d("1e99999999999999999999", f64::INFINITY);
        d("INF", f64::INFINITY);
        d("+INF", f64::INFINITY);
        d("-INF", f64::NEG_INFINITY);
        assert!(matches!(double("NaN"), Number::Double(v) if v.is_nan()));
        for bad in ["inf", "nan", "Infinity", "+NaN", "1e", "e5", "1.5e+", "", "+", "1 ", "0x10", ".", "1e5.0", "1e5e3", "--1"] {
            assert_eq!(double(bad), Number::IllFormed, "{bad:?}");
        }
        assert!(matches!(double(&format!("1.{}1", "0".repeat(2000))), Number::Unread(w) if w.starts_with("fastwsp refused the number")));
        // a float is the float nearest the text, never the double rounded again across a midpoint
        let f = |text: &str, v: f32| assert_eq!(float(text), Number::Float(v), "{text}");
        f("0.1", 0.1);
        f("-0.1", -0.1);
        f("1e-46", 0.0);
        f("1e39", f32::INFINITY);
        f("340282350000000000000000000000000000000", f32::MAX);
        f("-INF", f32::NEG_INFINITY);
        f("1e400", f32::INFINITY);
        for midpoint in [
            "1.000000059604644775390625",
            "-1.000000059604644775390625",
            "1.0000000596046448",
            "340282356779733661637539395458142568448",
            "7.00649232162408535461864791644958065640130970938257885878534141944895541342930300743319094181060791015625E-46",
        ] {
            assert!(matches!(float(midpoint), Number::Unread(w) if w.contains("halfway between two floats")), "{midpoint}");
        }
    }

    #[test]
    fn numbers_of_two_types_compare_as_xpath_promotes_them() {
        let two = typed("2", "integer");
        let big = format!("1{}", "0".repeat(400));
        assert_eq!(compare(&typed("2.5", "double"), &two), Compared::Ordered(Ordering::Greater));
        assert_eq!(compare(&two, &typed("2.5", "float")), Compared::Ordered(Ordering::Less));
        assert_eq!(compare(&typed("0.1", "float"), &typed("0.1", "decimal")), Compared::Ordered(Ordering::Equal), "the decimal promoted to a float");
        assert_eq!(compare(&typed("0.1", "float"), &typed("0.1", "double")), Compared::Ordered(Ordering::Greater), "the float promoted to a double exactly");
        assert_eq!(compare(&typed("-0.1", "float"), &typed("-0.1", "decimal")), Compared::Ordered(Ordering::Equal));
        assert_eq!(compare(&typed(&big, "integer"), &typed("INF", "double")), Compared::Ordered(Ordering::Equal), "past every double is infinite");
        assert_eq!(compare(&typed(&format!("-{big}"), "integer"), &typed("-INF", "double")), Compared::Ordered(Ordering::Equal));
        assert_eq!(compare(&typed(&big, "integer"), &typed("INF", "float")), Compared::Ordered(Ordering::Equal));
        assert_eq!(compare(&typed("1e39", "float"), &typed("INF", "float")), Compared::Ordered(Ordering::Equal));
        assert_eq!(compare(&typed("-0.0", "double"), &typed("0", "integer")), Compared::Ordered(Ordering::Equal));
        assert_eq!(compare(&typed("NaN", "double"), &two), Compared::Incomparable, "NaN has no order");
        assert_eq!(order(&typed("NaN", "float"), &typed("NaN", "float")), Compared::Incomparable);
        assert_eq!(compare(&typed("1e", "double"), &two), Compared::Incomparable, "ill-formed");
        assert!(matches!(compare(&typed("1.000000059604644775390625", "decimal"), &typed("1", "float")), Compared::Unread(w) if w.contains("halfway")));
        assert_eq!(compare(&typed("1.000000059604644775390625", "decimal"), &typed("1", "double")), Compared::Ordered(Ordering::Greater), "as a double it is exact");
    }

    #[test]
    fn terms_are_sorted_as_sparqls_order_by_sorts_them() {
        let iri = |l: &str| Term::NamedNode(NamedNode::new_unchecked(format!("http://e/{l}")));
        let blank = |l: &str| Term::BlankNode(oxigraph::model::BlankNode::new_unchecked(l));
        let s = |l: &str| Term::Literal(Literal::new_simple_literal(l));
        let o = |a: Option<&Term>, b: Option<&Term>| sort_order(a, b).unwrap();
        assert_eq!(o(None, Some(&blank("z"))), Ordering::Less, "unbound first");
        assert_eq!(o(Some(&blank("z")), Some(&iri("a"))), Ordering::Less, "then blank nodes");
        assert_eq!(o(Some(&iri("z")), Some(&s("a"))), Ordering::Less, "then IRIs, then literals");
        assert_eq!(o(Some(&s("a")), None), Ordering::Greater);
        assert_eq!(o(None, None), Ordering::Equal);
        assert_eq!(o(Some(&blank("a")), Some(&blank("b"))), Ordering::Less, "blank nodes by label");
        assert_eq!(o(Some(&iri("B")), Some(&iri("a"))), Ordering::Less, "IRIs by text");
        assert_eq!(o(Some(&typed("2.5", "decimal")), Some(&typed("3", "integer"))), Ordering::Less, "numbers by value");
        assert_eq!(o(Some(&typed("10", "integer")), Some(&typed("9", "integer"))), Ordering::Greater);
        assert_eq!(o(Some(&typed("2", "integer")), Some(&s("1"))), Ordering::Less, "no order by <: by datatype");
        assert_eq!(o(Some(&typed("NaN", "double")), Some(&typed("1", "double"))), Ordering::Greater, "NaN by its text");
        assert!(sort_order(Some(&typed("1.000000059604644775390625", "decimal")), Some(&typed("1", "float"))).unwrap_err().contains("halfway"));
    }

    #[test]
    fn sums_are_exact_and_written_as_xsd_writes_them() {
        let total = |ts: &[Term]| {
            let Sum::Value(l) = sum(ts) else { panic!("{ts:?} has no sum") };
            (l.value().to_string(), l.datatype().as_str().trim_start_matches(XSD).to_string())
        };
        let pair = |v: &str, d: &str| (v.to_string(), d.to_string());
        assert_eq!(total(&[]), pair("0", "integer"));
        assert_eq!(total(&[typed("4", "integer"), typed("5", "int"), typed("3", "byte")]), pair("12", "integer"));
        assert_eq!(total(&[typed("4", "integer"), typed("5.1", "decimal"), typed("3", "integer")]), pair("12.1", "decimal"));
        assert_eq!(total(&[typed("2.1", "decimal"), typed("37.8", "decimal"), typed("2.1", "decimal")]), pair("42.0", "decimal"));
        assert_eq!(total(&[typed("-0.05", "decimal"), typed("0.04", "decimal")]), pair("-0.01", "decimal"));
        assert_eq!(total(&[typed("0.5", "decimal"), typed("-0.5", "decimal")]), pair("0.0", "decimal"));
        let big = format!("1{}", "0".repeat(300));
        assert_eq!(total(&[typed(&big, "integer"), typed("1", "integer")]), pair(&format!("1{}1", "0".repeat(299)), "integer"), "past every machine integer");
        assert!(matches!(sum(&[typed("1", "integer"), Term::Literal(Literal::new_simple_literal("1"))]), Sum::Error(w) if w.contains("is not a number")));
        assert!(matches!(sum(&[typed("x", "integer")]), Sum::Error(_)), "an ill-formed number");
        assert!(matches!(sum(&[Term::NamedNode(NamedNode::new_unchecked("http://e/x"))]), Sum::Error(_)));
        assert!(matches!(sum(&[typed("1", "double")]), Sum::Unread(w) if w.contains("double or a float")));
        assert!(matches!(sum(&[typed(&"9".repeat(2000), "integer")]), Sum::Unread(w) if w.starts_with("fastwsp refused the integer")));
        let huge = typed(&"9".repeat(1233), "integer");
        assert!(matches!(sum(&[huge.clone(), huge]), Sum::Unread(w) if w.starts_with("fastwsp refused the sum")), "a sum past the budget");
        let third = WideRational::new(&WideInteger::new(1, BUDGET).unwrap(), &WideInteger::new(3, BUDGET).unwrap()).unwrap();
        assert!(decimal_text(&third).unwrap_err().starts_with("fastwsp refused the decimal text of 1/3"), "a third has no finite decimal");
    }

    #[test]
    fn texts_are_checked_for_the_datatypes_known_here() {
        assert_eq!(well_formed(&lit("12", "integer")), Ok(true));
        assert_eq!(well_formed(&lit("1x", "integer")), Ok(false));
        assert_eq!(well_formed(&lit("2.5", "decimal")), Ok(true));
        assert_eq!(well_formed(&lit("true", "boolean")), Ok(true));
        assert_eq!(well_formed(&lit("yes", "boolean")), Ok(false));
        assert_eq!(well_formed(&Literal::new_simple_literal("any")), Ok(true));
        assert_eq!(well_formed(&Literal::new_language_tagged_literal_unchecked("hi", "en")), Ok(true));
        assert_eq!(well_formed(&lit("2026-01-01", "date")), Ok(true));
        assert_eq!(well_formed(&lit("2026-02-29", "date")), Ok(false));
        assert_eq!(well_formed(&lit("2026-01-01T00:00:00", "dateTimeStamp")), Ok(false), "no timezone");
        assert_eq!(well_formed(&lit("--02-29", "gMonthDay")), Ok(true));
        let html = Literal::new_typed_literal("<p>unclosed", NamedNode::new_unchecked("http://www.w3.org/1999/02/22-rdf-syntax-ns#HTML"));
        assert_eq!(well_formed(&html), Ok(true), "rdf:HTML's lexical space is every string");
        assert!(matches!(well_formed(&lit("P1D", "duration")), Err(w) if w.contains("is not checked")));
        assert_eq!(well_formed(&lit("1.0e3", "double")), Ok(true));
        assert_eq!(well_formed(&lit("1,0", "float")), Ok(false));
        assert_eq!(well_formed(&lit(&format!("1.{}1", "0".repeat(2000)), "double")), Ok(true), "well-formed, though past the budget");
        assert!(matches!(well_formed(&lit(&"9".repeat(2000), "integer")), Err(w) if w.starts_with("fastwsp refused the integer")), "an integer's range needs its value");
        assert_eq!(literal(&Literal::new_typed_literal("1", NamedNode::new_unchecked("http://e/t"))), Number::NotNumeric);
    }
}
