//! Numbers in literals, read exactly by fastwsp (WIDE-INTEGER, WIDE-RATIONAL):
//! `xsd:integer`, the integer types derived from it and `xsd:decimal`, at any
//! size a budget of limbs holds. `xsd:double` and `xsd:float` are never
//! compared: their values are rounded, and a rounded comparison is no answer.
//! Terms are ordered as SPARQL's `<` orders them, dates and times by
//! [`super::time`].

use std::cmp::Ordering;

use fastwsp::ground::wide::{WideInteger, WideRational};
use oxigraph::model::{Literal, Term};
use oxsdatatypes::DateTime;

use super::time;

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Number {
    /// Its exact value.
    Exact(WideRational),
    /// A number of a type whose values are not compared, or past the budget:
    /// why.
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
        "double" | "float" => Number::Unread(format!("xsd:{local} values are rounded and are not compared")),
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

/// What SPARQL's `<` orders a term as.
enum Kind {
    Number(WideRational),
    Text(String),
    Boolean(bool),
    DateTime(DateTime),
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
            Kind::DateTime(_) => "dateTime",
            Kind::Unread(family, _) => family,
        }
    }
}

/// The kind a term is ordered as: `None` where SPARQL has no order for it (an
/// IRI, a blank node, an ill-formed literal).
fn kind(t: &Term) -> Option<Kind> {
    let Term::Literal(l) = t else { return None };
    match literal(l) {
        Number::Exact(v) => return Some(Kind::Number(v)),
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
        Some(local @ ("dateTime" | "dateTimeStamp")) => match time::well_formed(local, l.value()) {
            Some(true) => Some(time::date_time(l.value()).map_or_else(|why| Kind::Unread("dateTime".to_string(), why), Kind::DateTime)),
            _ => None,
        },
        Some(local) if time::well_formed(local, l.value()) == Some(false) => None,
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
        (Kind::Number(x), Kind::Number(y)) => Compared::Ordered(x.cmp(y)),
        // UTF-8's byte order is code point order
        (Kind::Text(x), Kind::Text(y)) => Compared::Ordered(x.cmp(y)),
        (Kind::Boolean(x), Kind::Boolean(y)) => Compared::Ordered(x.cmp(y)),
        // XSD's partial order: none within 14 hours where one has a timezone and the other none
        (Kind::DateTime(x), Kind::DateTime(y)) => x.partial_cmp(y).map_or(Compared::Incomparable, Compared::Ordered),
        _ => Compared::Incomparable,
    }
}

/// `a` against `b` by SPARQL's `<`, as `sh:lessThan` compares a value node
/// with another node: numbers exactly, strings by code point, `false` before
/// `true`, dates and times by XSD's partial order. A pair SPARQL has no order
/// for (an IRI, a blank node, an ill-formed literal, kinds of two families,
/// or two dates and times of which one has a timezone and is within 14
/// hours of the other) cannot be compared; a pair of one family not ordered
/// here, such as two dates, is unread.
pub fn order(a: &Term, b: &Term) -> Compared {
    match (kind(a), kind(b)) {
        (Some(x), Some(y)) => ordered(&x, &y),
        _ => Compared::Incomparable,
    }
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
    match literal(l) {
        Number::Exact(_) => Ok(true),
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
    fn rounded_types_and_other_bounds_are_unread_never_guessed() {
        let two = typed("2", "integer");
        assert!(matches!(compare(&typed("2.5", "double"), &two), Compared::Unread(w) if w.contains("xsd:double")));
        assert!(matches!(compare(&two, &typed("2.5", "float")), Compared::Unread(w) if w.starts_with("the bound: xsd:float")));
        assert!(matches!(compare(&two, &typed("2026-01-01", "date")), Compared::Unread(w) if w.starts_with("the bound: values of <http://www.w3.org/2001/XMLSchema#date>")));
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
        // the families of kinds not ordered here
        let date = typed("2002-10-10", "date");
        assert!(matches!(order(&date, &typed("2003-01-01", "date")), Compared::Unread(w) if w.contains("XMLSchema#date> are not ordered here")));
        assert_eq!(order(&date, &typed("1", "integer")), Compared::Incomparable);
        assert_eq!(order(&date, &at("2002-10-10T00:00:00Z")), Compared::Incomparable, "a date is no dateTime");
        assert_eq!(order(&typed("2002-02-30", "date"), &date), Compared::Incomparable, "an ill-formed date");
        assert_eq!(order(&typed("2.5", "double"), &date), Compared::Incomparable, "a double is a number");
        assert_eq!(order(&typed("true", "boolean"), &typed("2.5", "double")), Compared::Incomparable, "a boolean is no number");
        assert!(matches!(order(&typed("2.5", "double"), &typed("1", "integer")), Compared::Unread(w) if w.contains("rounded")));
        let other = Term::Literal(Literal::new_typed_literal("1", NamedNode::new_unchecked("http://e/t")));
        assert_eq!(order(&other, &typed("1", "integer")), Compared::Incomparable, "no operator orders a datatype with another");
        assert!(matches!(order(&other, &other), Compared::Unread(w) if w.contains("<http://e/t> are not ordered here")));
        let en = Term::Literal(Literal::new_language_tagged_literal_unchecked("a", "en"));
        assert!(matches!(order(&en, &en), Compared::Unread(w) if w.contains("language-tagged")));
        assert_eq!(order(&en, &Term::Literal(Literal::new_simple_literal("a"))), Compared::Incomparable);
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
        assert!(matches!(well_formed(&lit("1.0", "double")), Err(w) if w.contains("rounded")));
        assert_eq!(literal(&Literal::new_typed_literal("1", NamedNode::new_unchecked("http://e/t"))), Number::NotNumeric);
    }
}
