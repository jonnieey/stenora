//! Command-line duration parsing.
//!
//! Positions and offsets use the familiar `[[HH:]MM:]SS[.fff]` form. A plain
//! number is seconds. Offsets (and positions) may also use an explicit `ms` or
//! `s` suffix; `ms` is only valid on a plain number, because `1:02ms` has no
//! sensible reading.
//!
//! Percentages (`50%`, `+25%`, `-12.5%`) are parsed separately as a fraction
//! of the loaded file's duration.
//!
//! A leading decimal point (`.5`) is rejected: the documented shape always has
//! a whole-second field, so callers write `0.5`.

use std::fmt;

use crate::time::Millis;

/// A duration that cannot be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurationError {
    message: String,
}

impl DurationError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for DurationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DurationError {}

/// Parse a non-negative position.
pub fn parse_position(input: &str) -> Result<Millis, DurationError> {
    parse(input, false)
}

/// Parse a signed timecode offset.
pub fn parse_offset(input: &str) -> Result<Millis, DurationError> {
    parse(input, true)
}

/// A percentage, either absolute or relative to the current position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Percent {
    /// `50%` — an absolute fraction of the file duration.
    Absolute(f64),
    /// `+25%` / `-25%` — a signed fraction of the file duration.
    Relative(f64),
}

/// Parse a percentage value.
///
/// Accepts `50%`, `12.5%`, `0%`, `100%`, `+25%` and `-25%`. The grammar is
/// strict: a leading decimal point, colons, suffixes other than `%`, and
/// scientific notation are rejected.
pub fn parse_percent(input: &str) -> Result<Percent, DurationError> {
    let raw = input.trim();
    let body = raw
        .strip_suffix('%')
        .ok_or_else(|| DurationError::new("percentage must end with `%`"))?;
    if body.is_empty() {
        return Err(DurationError::new("percentage must contain a number"));
    }

    let (relative, sign, number) = match body.as_bytes()[0] {
        b'+' => (true, 1.0, &body[1..]),
        b'-' => (true, -1.0, &body[1..]),
        _ => (false, 1.0, body),
    };
    if number.is_empty() {
        return Err(DurationError::new("percentage must contain a number"));
    }
    if number.contains(':') {
        return Err(DurationError::new(
            "percentage cannot be combined with an hh:mm:ss duration",
        ));
    }

    let (whole, fraction) = split_fraction(number)?;
    let value = whole as f64
        + if fraction.is_empty() {
            0.0
        } else {
            format!("0.{fraction}")
                .parse::<f64>()
                .map_err(|_| DurationError::new("invalid percentage"))?
        };
    if !value.is_finite() {
        return Err(DurationError::new("percentage is too large"));
    }
    let value = sign * value;

    if relative {
        Ok(Percent::Relative(value))
    } else {
        Ok(Percent::Absolute(value))
    }
}

fn parse(input: &str, allow_sign: bool) -> Result<Millis, DurationError> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(DurationError::new("duration must not be empty"));
    }

    let (negative, body) = match raw.as_bytes()[0] {
        b'-' => (true, &raw[1..]),
        b'+' => (false, &raw[1..]),
        _ => (false, raw),
    };
    if negative && !allow_sign {
        return Err(DurationError::new("position must not be negative"));
    }
    if raw.starts_with('+') && !allow_sign {
        return Err(DurationError::new("position must not be signed"));
    }
    if body.is_empty() {
        return Err(DurationError::new("duration must contain a number"));
    }

    let lower = body.to_ascii_lowercase();
    let (number, unit_ms) = if let Some(number) = body.get(..body.len().saturating_sub(2)) {
        if lower.ends_with("ms") {
            (number, Some(true))
        } else if lower.ends_with('s') {
            (&body[..body.len() - 1], Some(false))
        } else {
            (body, None)
        }
    } else {
        (body, None)
    };

    if number.is_empty() {
        return Err(DurationError::new("duration must contain a number"));
    }

    let has_colons = number.contains(':');
    if unit_ms == Some(true) && has_colons {
        return Err(DurationError::new(
            "the `ms` suffix cannot be combined with an hh:mm:ss duration",
        ));
    }

    let millis = if has_colons {
        parse_clock(number)?
    } else if unit_ms == Some(true) {
        parse_decimal_millis(number)?
    } else {
        parse_seconds(number)?
    };

    if !millis.is_finite() {
        return Err(DurationError::new("duration is too large"));
    }

    let millis = if negative { -millis } else { millis };

    Ok(Millis::new(millis))
}

/// `[[HH:]MM:]SS[.fff]`, returning milliseconds.
fn parse_clock(value: &str) -> Result<f64, DurationError> {
    let parts: Vec<&str> = value.split(':').collect();
    match parts.as_slice() {
        [minutes, seconds] => {
            let minutes = parse_u64(minutes, "minutes")?;
            let (secs, millis) = parse_seconds_parts(seconds)?;
            if secs >= 60 {
                return Err(DurationError::new(
                    "seconds must be below 60 in an mm:ss duration",
                ));
            }
            Ok(minutes as f64 * 60_000.0 + secs as f64 * 1000.0 + millis)
        }
        [hours, minutes, seconds] => {
            let hours = parse_u64(hours, "hours")?;
            let minutes = parse_u64(minutes, "minutes")?;
            if minutes >= 60 {
                return Err(DurationError::new(
                    "minutes must be below 60 in an hh:mm:ss duration",
                ));
            }
            let (secs, millis) = parse_seconds_parts(seconds)?;
            if secs >= 60 {
                return Err(DurationError::new(
                    "seconds must be below 60 in an hh:mm:ss duration",
                ));
            }
            Ok(hours as f64 * 3_600_000.0
                + minutes as f64 * 60_000.0
                + secs as f64 * 1000.0
                + millis)
        }
        _ => Err(DurationError::new("duration must be `hh:mm:ss` or `mm:ss`")),
    }
}

/// A plain number of seconds, returning milliseconds.
fn parse_seconds(value: &str) -> Result<f64, DurationError> {
    let (secs, millis) = parse_seconds_parts(value)?;
    Ok(secs as f64 * 1000.0 + millis)
}

/// A plain number of milliseconds.
fn parse_decimal_millis(value: &str) -> Result<f64, DurationError> {
    let (whole, fraction) = split_fraction(value)?;
    let fraction = if fraction.is_empty() {
        0.0
    } else {
        format!("0.{fraction}")
            .parse::<f64>()
            .map_err(|_| DurationError::new("invalid milliseconds"))?
    };
    Ok(whole as f64 + fraction)
}

fn parse_seconds_parts(value: &str) -> Result<(u64, f64), DurationError> {
    let (secs, fraction) = split_fraction(value)?;
    let millis = if fraction.is_empty() {
        0.0
    } else if fraction.len() <= 3 {
        let mut padded = fraction.to_string();
        while padded.len() < 3 {
            padded.push('0');
        }
        padded
            .parse::<u64>()
            .map_err(|_| DurationError::new("invalid sub-second fraction"))? as f64
    } else {
        // More precision than a millisecond is meaningless for formatting, but
        // accept it rather than surprising the caller.
        format!("0.{fraction}")
            .parse::<f64>()
            .map_err(|_| DurationError::new("invalid sub-second fraction"))?
            * 1000.0
    };
    Ok((secs, millis))
}

/// Split `12` or `12.345` into the whole part and the fraction digits.
fn split_fraction(value: &str) -> Result<(u64, &str), DurationError> {
    let mut pieces = value.split('.');
    let whole = pieces.next().unwrap_or_default();
    let fraction = pieces.next();
    if pieces.next().is_some() {
        return Err(DurationError::new(
            "duration must contain at most one decimal point",
        ));
    }
    let whole = parse_u64(whole, "seconds")?;
    let fraction = match fraction {
        Some("") => {
            return Err(DurationError::new(
                "decimal point must be followed by digits",
            ))
        }
        Some(fraction) => {
            if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(DurationError::new("sub-second fraction must be numeric"));
            }
            fraction
        }
        None => "",
    };
    Ok((whole, fraction))
}

fn parse_u64(value: &str, field: &str) -> Result<u64, DurationError> {
    if value.is_empty() {
        return Err(DurationError::new(format!(
            "{field} field must not be empty"
        )));
    }
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(DurationError::new(format!(
            "{field} must be a whole number"
        )));
    }
    value
        .parse::<u64>()
        .map_err(|_| DurationError::new(format!("{field} is too large")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(input: &str) -> f64 {
        parse_position(input).expect("valid position").as_f64()
    }

    fn offset(input: &str) -> f64 {
        parse_offset(input).expect("valid offset").as_f64()
    }

    #[test]
    fn parses_seconds_minutes_and_hours() {
        assert_eq!(ms("0"), 0.0);
        assert_eq!(ms("3"), 3_000.0);
        assert_eq!(ms("2:00"), 120_000.0);
        assert_eq!(ms("62:03"), 3_723_000.0);
        assert_eq!(ms("1:02:03"), 3_723_000.0);
        assert_eq!(ms("100:00:00"), 360_000_000.0);
    }

    #[test]
    fn parses_sub_second_precision() {
        assert_eq!(ms("0.001"), 1.0);
        assert_eq!(ms("0.5"), 500.0);
        assert_eq!(ms("0:00.5"), 500.0);
        assert_eq!(ms("1:02:03.456"), 3_723_456.0);
        assert_eq!(ms("59:59.999"), 3_599_999.0);
        assert_eq!(ms("0.0001"), 0.1);
        assert_eq!(ms("1.2300"), 1_230.0);
    }

    #[test]
    fn accepts_unit_suffixes() {
        assert_eq!(ms("500ms"), 500.0);
        assert_eq!(ms("1.5s"), 1_500.0);
        assert_eq!(ms("0:01.5s"), 1_500.0);
    }

    #[test]
    fn parses_signed_offsets() {
        assert_eq!(offset("-1.5"), -1_500.0);
        assert_eq!(offset("+0:01.5"), 1_500.0);
        assert_eq!(offset("500ms"), 500.0);
        assert_eq!(offset("-500ms"), -500.0);
        assert_eq!(offset("1:02:03.456"), 3_723_456.0);
    }

    #[test]
    fn rejects_bad_positions() {
        for input in [
            "", " ", "-1", "+1", "1:", ":1", "1:2:3:4", "1:60:00", "1:00:60", "1:2:60", "1:90",
            "1..2", "1.", ".5", "abc", "1:xx", "1:02ms",
        ] {
            assert!(
                parse_position(input).is_err(),
                "expected {input:?} to be rejected"
            );
        }
    }

    #[test]
    fn minutes_above_59_are_only_allowed_without_an_hour_field() {
        assert_eq!(ms("90:00"), 5_400_000.0);
        assert!(parse_position("1:90:00").is_err());
    }

    #[test]
    fn parses_percentages() {
        assert_eq!(parse_percent("50%"), Ok(Percent::Absolute(50.0)));
        assert_eq!(parse_percent("12.5%"), Ok(Percent::Absolute(12.5)));
        assert_eq!(parse_percent("0%"), Ok(Percent::Absolute(0.0)));
        assert_eq!(parse_percent("100%"), Ok(Percent::Absolute(100.0)));
        assert_eq!(parse_percent("+25%"), Ok(Percent::Relative(25.0)));
        assert_eq!(parse_percent("-25%"), Ok(Percent::Relative(-25.0)));
        assert_eq!(parse_percent("-12.5%"), Ok(Percent::Relative(-12.5)));
    }

    #[test]
    fn rejects_invalid_percentages() {
        for input in ["", "%", "+%", "-%", ".5%", "50 %", "1e2%", "1:02%", "50"] {
            assert!(
                parse_percent(input).is_err(),
                "expected {input:?} to be rejected"
            );
        }
    }
}
