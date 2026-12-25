//! XSD's dates and times: their texts checked against XSD 1.1's lexical
//! patterns, compiled by `sh:pattern`'s own reader into fastwsp's automata,
//! and against the days of each month; `xsd:dateTime` and
//! `xsd:dateTimeStamp` valued and ordered by oxsdatatypes, oxigraph's own,
//! as SPARQL orders them (XSD's partial order: a time with a timezone and
//! one without, within 14 hours of each other, have none). A well-formed
//! value oxsdatatypes cannot hold is not ordered, never guessed.

use std::str::FromStr;
use std::sync::OnceLock;

use fastwsp::ground::pattern::Automaton;
use oxsdatatypes::DateTime;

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

/// The value of a well-formed `xsd:dateTime` or `xsd:dateTimeStamp`, or why
/// it is not held.
pub fn date_time(text: &str) -> Result<DateTime, String> {
    DateTime::from_str(text).map_err(|e| format!("oxsdatatypes does not hold the date and time {text}: {e}"))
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
    fn date_times_are_ordered_as_xsd_orders_them() {
        let t = |s: &str| date_time(s).unwrap();
        assert!(t("2002-10-10T12:00:00-05:00") < t("2002-10-10T12:00:01-05:00"));
        assert_eq!(t("2002-10-10T17:00:00Z").partial_cmp(&t("2002-10-10T12:00:00-05:00")), Some(std::cmp::Ordering::Equal));
        assert_eq!(t("2002-10-10T12:00:00").partial_cmp(&t("2002-10-10T12:00:00-05:00")), None, "within 14 hours, no order");
        assert!(t("2002-10-09T12:00:00-05:00") < t("2002-10-10T12:00:00"), "a day before is before, timezone or not");
        assert!(date_time("2002-10-10T12:00:00.123456789012345678901234Z").is_err(), "past oxsdatatypes' fractions");
    }
}
