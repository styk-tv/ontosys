//! XSD's dates and times: their texts checked against XSD 1.1's lexical
//! patterns, compiled by `sh:pattern`'s own reader into fastwsp's automata,
//! and against the days of each month; each kind valued and ordered by
//! oxsdatatypes, oxigraph's own, as SPARQL orders them (XSD's partial order:
//! a value with a timezone and one without, within 14 hours of each other,
//! have none). A well-formed value oxsdatatypes cannot hold is not ordered,
//! never guessed.

use std::cmp::Ordering;
use std::str::FromStr;
use std::sync::OnceLock;

use fastwsp::ground::pattern::Automaton;
use oxsdatatypes::{Date, DateTime, GDay, GMonth, GMonthDay, GYear, GYearMonth, Time};

use super::regex;

const YEAR: &str = "-?([1-9][0-9]{3,}|0[0-9]{3})";
const MONTH: &str = "(0[1-9]|1[0-2])";
const DAY: &str = "(0[1-9]|[12][0-9]|3[01])";
const TIME: &str = "(([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9](\\.[0-9]+)?|24:00:00(\\.0+)?)";
const ZONE: &str = "(Z|[+-]((0[0-9]|1[0-3]):[0-5][0-9]|14:00))";

/// XSD's date and time kinds, by local name.
pub const KINDS: [&str; 9] = ["dateTime", "dateTimeStamp", "date", "time", "gYearMonth", "gYear", "gMonthDay", "gDay", "gMonth"];

/// The lexical pattern of each kind, as XSD 1.1 Part 2 gives it.
fn pattern(kind: &str) -> String {
    match kind {
        "dateTime" => format!("^{YEAR}-{MONTH}-{DAY}T{TIME}{ZONE}?$"),
        "dateTimeStamp" => format!("^{YEAR}-{MONTH}-{DAY}T{TIME}{ZONE}$"),
        "date" => format!("^{YEAR}-{MONTH}-{DAY}{ZONE}?$"),
        "time" => format!("^{TIME}{ZONE}?$"),
        "gYearMonth" => format!("^{YEAR}-{MONTH}{ZONE}?$"),
        "gYear" => format!("^{YEAR}{ZONE}?$"),
        "gMonthDay" => format!("^--{MONTH}-{DAY}{ZONE}?$"),
        "gDay" => format!("^---{DAY}{ZONE}?$"),
        _ => format!("^--{MONTH}{ZONE}?$"),
    }
}

fn automata() -> &'static [Automaton] {
    static AUTOMATA: OnceLock<Vec<Automaton>> = OnceLock::new();
    AUTOMATA.get_or_init(|| KINDS.iter().map(|k| regex::compile(&pattern(k), "").expect("XSD's lexical patterns compile")).collect())
}

/// Whether a year, given by its text, is a leap year: by its last four digits
/// (10,000 is a multiple of 400), so a year of any size is read.
fn leap(year: &str) -> bool {
    let digits = year.trim_start_matches('-');
    let last: u32 = digits[digits.len().saturating_sub(4)..].parse().unwrap_or(1);
    last % 400 == 0 || (last % 4 == 0 && last % 100 != 0)
}

/// The most days `month` has, `year` given or (for `gMonthDay`) not.
fn days(year: Option<&str>, month: &str) -> u32 {
    match month {
        "04" | "06" | "09" | "11" => 30,
        "02" if year.is_none_or(leap) => 29,
        "02" => 28,
        _ => 31,
    }
}

/// Whether `text` is a well-formed literal of the XSD date or time kind
/// `kind`; `None` when `kind` is not one.
pub fn well_formed(kind: &str, text: &str) -> Option<bool> {
    let at = KINDS.iter().position(|k| *k == kind)?;
    if !regex::matches(&automata()[at], text) {
        return Some(false);
    }
    // the pattern holds the shape; the month holds the day
    let date = match kind {
        "dateTime" | "dateTimeStamp" | "date" => {
            let body = text.strip_prefix('-').unwrap_or(text);
            let mut parts = body.splitn(3, '-');
            let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
            Some((Some(year), month, &day[..2]))
        }
        "gMonthDay" => Some((None, &text[2..4], &text[5..7])),
        _ => None,
    };
    Some(date.is_none_or(|(year, month, day)| day.parse::<u32>().is_ok_and(|d| d <= days(year, month))))
}

/// A date or time value of one of XSD's kinds. Values of two kinds have no
/// order; `xsd:dateTimeStamp` is an `xsd:dateTime` whose timezone is required.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Moment {
    DateTime(DateTime),
    Date(Date),
    Time(Time),
    GYearMonth(GYearMonth),
    GYear(GYear),
    GMonthDay(GMonthDay),
    GDay(GDay),
    GMonth(GMonth),
}

impl Moment {
    /// The family of datatypes SPARQL orders the value among: its kind's
    /// local name, `dateTime` for both kinds of date and time.
    pub fn family(&self) -> &'static str {
        match self {
            Moment::DateTime(_) => "dateTime",
            Moment::Date(_) => "date",
            Moment::Time(_) => "time",
            Moment::GYearMonth(_) => "gYearMonth",
            Moment::GYear(_) => "gYear",
            Moment::GMonthDay(_) => "gMonthDay",
            Moment::GDay(_) => "gDay",
            Moment::GMonth(_) => "gMonth",
        }
    }

    /// XSD's partial order of two values of one kind; `None` between kinds,
    /// and where XSD has no order.
    pub fn partial_cmp(&self, other: &Moment) -> Option<Ordering> {
        match (self, other) {
            (Moment::DateTime(a), Moment::DateTime(b)) => a.partial_cmp(b),
            (Moment::Date(a), Moment::Date(b)) => a.partial_cmp(b),
            (Moment::Time(a), Moment::Time(b)) => a.partial_cmp(b),
            (Moment::GYearMonth(a), Moment::GYearMonth(b)) => a.partial_cmp(b),
            (Moment::GYear(a), Moment::GYear(b)) => a.partial_cmp(b),
            (Moment::GMonthDay(a), Moment::GMonthDay(b)) => a.partial_cmp(b),
            (Moment::GDay(a), Moment::GDay(b)) => a.partial_cmp(b),
            (Moment::GMonth(a), Moment::GMonth(b)) => a.partial_cmp(b),
            _ => None,
        }
    }
}

/// The value of a well-formed literal of the date or time kind `kind` (one
/// of [`KINDS`]), or why oxsdatatypes does not hold it.
pub fn moment(kind: &str, text: &str) -> Result<Moment, String> {
    let held = |e: String| format!("oxsdatatypes does not hold the {kind} {text}: {e}");
    match kind {
        "dateTime" | "dateTimeStamp" => DateTime::from_str(text).map(Moment::DateTime).map_err(|e| held(e.to_string())),
        "date" => Date::from_str(text).map(Moment::Date).map_err(|e| held(e.to_string())),
        "time" => Time::from_str(text).map(Moment::Time).map_err(|e| held(e.to_string())),
        "gYearMonth" => GYearMonth::from_str(text).map(Moment::GYearMonth).map_err(|e| held(e.to_string())),
        "gYear" => GYear::from_str(text).map(Moment::GYear).map_err(|e| held(e.to_string())),
        "gMonthDay" => GMonthDay::from_str(text).map(Moment::GMonthDay).map_err(|e| held(e.to_string())),
        "gDay" => GDay::from_str(text).map(Moment::GDay).map_err(|e| held(e.to_string())),
        _ => GMonth::from_str(text).map(Moment::GMonth).map_err(|e| held(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_held_to_xsds_patterns_and_months() {
        let yes = |k: &str, t: &str| assert_eq!(well_formed(k, t), Some(true), "{k} {t}");
        let no = |k: &str, t: &str| assert_eq!(well_formed(k, t), Some(false), "{k} {t}");
        yes("dateTime", "2002-10-10T12:00:00-05:00");
        yes("dateTime", "2002-10-10T12:00:00.123456789012345678901234Z");
        yes("dateTime", "-0044-03-15T24:00:00");
        yes("dateTime", "123456789-01-31T00:00:00+14:00");
        no("dateTime", "2002-10-10 12:00:00");
        no("dateTime", "2002-10-10T12:00:00+14:01");
        no("dateTime", "02002-10-10T12:00:00");
        no("dateTime", "2002-04-31T00:00:00");
        no("dateTime", "2002-10-10T24:00:01");
        yes("dateTimeStamp", "2002-10-10T12:00:00Z");
        no("dateTimeStamp", "2002-10-10T12:00:00");
        yes("date", "2000-02-29");
        yes("date", "2400-02-29");
        yes("date", "-0004-02-29Z");
        no("date", "1900-02-29");
        no("date", "2001-02-29");
        yes("date", "2001-02-28");
        yes("time", "23:59:59.5");
        no("time", "23:60:00");
        yes("gYearMonth", "2002-10");
        no("gYearMonth", "2002-13");
        yes("gYear", "0000");
        no("gYear", "200");
        yes("gMonthDay", "--02-29");
        no("gMonthDay", "--02-30");
        no("gMonthDay", "--06-31");
        yes("gDay", "---31Z");
        no("gDay", "---32");
        yes("gMonth", "--12");
        no("gMonth", "--13");
        assert_eq!(well_formed("duration", "P1D"), None);
    }

    #[test]
    fn dates_and_times_are_ordered_as_xsd_orders_them() {
        let at = |k: &str, s: &str| moment(k, s).unwrap();
        let cmp = |a: Moment, b: Moment| a.partial_cmp(&b);
        let t = |s: &str| at("dateTime", s);
        assert_eq!(cmp(t("2002-10-10T12:00:00-05:00"), t("2002-10-10T12:00:01-05:00")), Some(Ordering::Less));
        assert_eq!(cmp(t("2002-10-10T17:00:00Z"), t("2002-10-10T12:00:00-05:00")), Some(Ordering::Equal));
        assert_eq!(cmp(t("2002-10-10T12:00:00"), t("2002-10-10T12:00:00-05:00")), None, "within 14 hours, no order");
        assert_eq!(cmp(t("2002-10-09T12:00:00-05:00"), t("2002-10-10T12:00:00")), Some(Ordering::Less), "a day before is before, timezone or not");
        let err = moment("dateTime", "2002-10-10T12:00:00.123456789012345678901234Z").unwrap_err();
        assert!(err.starts_with("oxsdatatypes does not hold the dateTime 2002-10-10T12:00:00.123456789012345678901234Z: "), "past oxsdatatypes' fractions: {err}");
        assert_eq!(at("dateTimeStamp", "2002-10-10T12:00:00Z").family(), "dateTime");
        // each other kind, in its own family
        for (kind, low, high) in [
            ("date", "2023-12-31", "2024-01-01"),
            ("time", "09:00:00", "17:30:00"),
            ("gYearMonth", "2023-12", "2024-01"),
            ("gYear", "1999", "2000"),
            ("gMonthDay", "--02-28", "--02-29"),
            ("gDay", "---01", "---31"),
            ("gMonth", "--01", "--12"),
        ] {
            let (a, b) = (at(kind, low), at(kind, high));
            assert_eq!((a.family(), cmp(a, b), cmp(b, a)), (kind, Some(Ordering::Less), Some(Ordering::Greater)), "{kind}");
            assert_eq!(cmp(a, t("2002-10-10T12:00:00Z")), None, "{kind} has no order with a dateTime");
            assert!(moment(kind, &format!("{low}+15:00")).unwrap_err().starts_with(&format!("oxsdatatypes does not hold the {kind} ")), "{kind}");
        }
    }
}
