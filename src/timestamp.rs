//! Timestamp rendering.
//!
//! Ground rules from the reference implementation, pinned by
//! `fixtures/timestamp-golden.json`:
//!
//! * Time is milliseconds. The precision used for tenths and below is a
//!   property of the style (`Precision`), not of the clock.
//! * Formatting reproduces the reference decision tree exactly, including the
//!   subtleties: `hmformat` 0 omits the time component entirely (prefix +
//!   suffix only); `hmformat` 5/6 (SubRip/WebVTT subtitles) always render
//!   milliseconds and ignore `Precision`; `hmformat` 7 renders total seconds
//!   with a style-dependent field width; the collapse-to-minutes rule keys off
//!   `hours > 0`, not "100 minutes". Values 1-7 correspond to the legacy 0-6
//!   formats shifted by one.
//! * Python's `%#` alternate form is a zero-padded fixed-precision `f64` whose
//!   decimal point is always present; the integer conversions accept integral
//!   floats and truncate.
//!
//! The formatter is pure: it takes a position in [`Millis`] and a resolved
//! [`StampStyle`], never a clock or a database.

use crate::time::Millis;

/// A timestamp style, mirroring the legacy `TimeStampStyles` columns.
///
/// Field names follow the legacy schema (`Stamp_*`) deliberately.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct StampStyle {
    pub prefix: String,
    pub suffix: String,
    pub delimiter: String,
    pub weight: String,
    pub slant: String,
    pub underline: String,
    pub font: String,
    pub fontsize: i64,
    pub textcolour: String,
    pub bgcolour: String,
    /// `Stamp_format` 0-3: 0 default (collapse to minutes), 1 full hh:mm:ss,
    /// 2 hours digit unshortened, 3 collapse-to-minutes with unshortened hours.
    pub format: u8,
    /// `Stamp_hmformat` 0-7 (0 omits the time component; 1-7 are the legacy
    /// 0-6 formats shifted by one).
    pub hmformat: u8,
    /// `Precision` 0-3: decimals of a second when `hmformat > 2`.
    pub precision: u8,
}

/// Everything the insertion path needs from the reference's
/// `macro_calc_Timestamp` return tuple, plus the style fields that are baked
/// into the rendered timestamp (`prefix`, `suffix`, `delimiter`) so callers can
/// pass the resolved style through to later insertion paths without a second
/// lookup.
#[derive(Debug, Clone, PartialEq)]
pub struct Stamp {
    pub timestamp: String,
    pub prefix: String,
    pub suffix: String,
    pub delimiter: String,
    pub weight: String,
    pub slant: String,
    pub underline: String,
    pub font: String,
    pub fontsize: i64,
    pub textcolour: String,
    pub bgcolour: String,
    pub stamp_string: String,
}

/// Round half to even at `precision` decimals, like Python's `round(x, n)`.
fn py_round(x: f64, precision: u8) -> f64 {
    let rounded = format!("{:.prec$}", x, prec = precision as usize);
    rounded.parse().unwrap_or(x)
}

/// Python's `divmod` for non-negative floats (floor semantics).
fn divmod(x: f64, y: f64) -> (f64, f64) {
    let q = (x / y).floor();
    (q, x - q * y)
}

/// Integral float to integer. The reference never sees negative positions on
/// the macro path; truncation matches Python's `int()` there.
fn whole(x: f64) -> i64 {
    x as i64
}

/// `%#0width.prec f`: alternate form (decimal point always present),
/// zero padding to `width`, correctly rounded half to even — as Python does it.
/// Values wider than `width` are not truncated, matching Python.
fn format_fixed(x: f64, width: usize, precision: u8) -> String {
    format!(
        "{:0width$.prec$}",
        x,
        width = width,
        prec = precision as usize
    )
}

/// Format (position, style) the way the reference does.
///
/// `position` is milliseconds, as passed on the macro path.
/// Negative positions are not supported (the reference never sees them on
/// this path).
pub fn format_timestamp(position: Millis, style: &StampStyle) -> Stamp {
    let ctime = position.as_secs().as_f64();
    let hm = style.hmformat;
    let fmt = style.format;
    let precision = style.precision;

    // `hmformat` 0 omits the time component entirely; 1-7 map to the legacy
    // 0-6 formats (shifted by one) so migrated rows render byte-for-byte.
    if hm == 0 {
        let time_stamp = format!("{}{}", style.prefix, style.suffix);
        let stamp_string = if style.font.is_empty() {
            format!(
                "{ts}\n{weight}\n{slant}\n{underline}\nTextColour\n{fc}\nTextBgColour\n{bgc}\n",
                ts = time_stamp,
                weight = style.weight,
                slant = style.slant,
                underline = style.underline,
                fc = style.textcolour,
                bgc = style.bgcolour,
            )
        } else {
            format!(
                "{ts}\n{weight}\n{slant}\n{underline}\nFont\n{font}\nSize\n{size}\nTextColour\n{fc}\nTextBgColour\n{bgc}\n",
                ts = time_stamp,
                weight = style.weight,
                slant = style.slant,
                underline = style.underline,
                font = style.font,
                size = style.fontsize,
                fc = style.textcolour,
                bgc = style.bgcolour,
            )
        };
        return Stamp {
            timestamp: time_stamp,
            prefix: style.prefix.clone(),
            suffix: style.suffix.clone(),
            delimiter: style.delimiter.clone(),
            weight: style.weight.clone(),
            slant: style.slant.clone(),
            underline: style.underline.clone(),
            font: style.font.clone(),
            fontsize: style.fontsize,
            textcolour: style.textcolour.clone(),
            bgcolour: style.bgcolour.clone(),
            stamp_string,
        };
    }

    let subtitle_format = matches!(hm, 5 | 6);
    let inc_tenths = hm >= 3;

    let sec = if !inc_tenths {
        ctime.trunc()
    } else if subtitle_format {
        py_round(ctime, 3)
    } else {
        py_round(ctime, precision)
    };

    let (m0, s) = divmod(sec, 60.0);
    let (h, m) = divmod(m0, 60.0);

    // !inc_tenths: "%02d" (integer seconds, no fraction, precision ignored).
    // inc_tenths at precision 0: "%#02d" (alternate form adds no digits).
    // Both collapse to (width 2, 0 decimals).
    let (width, prec) = if subtitle_format {
        (6, 3)
    } else if !inc_tenths || precision == 0 {
        (2, 0)
    } else if precision == 1 {
        (4, 1) // "%#04.1f"
    } else if precision == 2 {
        (5, 2) // "%#05.2f"
    } else {
        (6, 3) // "%#06.3f"
    };
    let sec_str = |value: f64| {
        // prec == 0 only ever sees whole values here: !inc_tenths paths were
        // truncated above, and inc_tenths precision==0 was rounded with
        // py_round(.., 0).
        if precision == 0 && prec == 0 {
            format!("{:02}", whole(value))
        } else {
            format_fixed(value, width, prec)
        }
    };

    let hours_minutes_seconds = matches!(hm, 1 | 3 | 5 | 6 | 7);
    let mut time_stamp = String::new();

    // Full "hh:mm:ss" rendering shared by the collapse-with-hours and the
    // always-full cases (matches the reference's StampFormat 0/1 branches).
    let full_hms = |h: f64, m: f64, s: f64| {
        format!(
            "{p}{h:02}{d}{m:02}{d}{s}{sf}",
            p = style.prefix,
            h = whole(h),
            d = style.delimiter,
            m = whole(m),
            s = sec_str(s),
            sf = style.suffix,
        )
    };

    if hours_minutes_seconds {
        time_stamp = match fmt {
            0 => {
                if h > 0.0 {
                    full_hms(h, m, s)
                } else {
                    format!(
                        "{p}{m:02}{d}{s}{sf}",
                        p = style.prefix,
                        m = whole(m),
                        d = style.delimiter,
                        s = sec_str(s),
                        sf = style.suffix,
                    )
                }
            }
            1 => full_hms(h, m, s),
            2 => format!(
                "{p}{h}{d}{m:02}{d}{s}{sf}",
                p = style.prefix,
                h = whole(h),
                d = style.delimiter,
                m = whole(m),
                s = sec_str(s),
                sf = style.suffix,
            ),
            _ => {
                if h > 0.0 {
                    format!(
                        "{p}{h}{d}{m:02}{d}{s}{sf}",
                        p = style.prefix,
                        h = whole(h),
                        d = style.delimiter,
                        m = whole(m),
                        s = sec_str(s),
                        sf = style.suffix,
                    )
                } else {
                    format!(
                        "{p}{m}{d}{s}{sf}",
                        p = style.prefix,
                        m = whole(m),
                        d = style.delimiter,
                        s = sec_str(s),
                        sf = style.suffix,
                    )
                }
            }
        };
    }

    if hm == 2 || hm == 4 {
        let mm = h * 60.0 + m;
        time_stamp = match fmt {
            0 => format!(
                "{p}{mm:02}{d}{s}{sf}",
                p = style.prefix,
                mm = whole(mm),
                d = style.delimiter,
                s = sec_str(s),
                sf = style.suffix,
            ),
            1 => format!(
                "{p}{mm:03}{d}{s}{sf}",
                p = style.prefix,
                mm = whole(mm),
                d = style.delimiter,
                s = sec_str(s),
                sf = style.suffix,
            ),
            _ => format!(
                "{p}{mm}{d}{s}{sf}",
                p = style.prefix,
                mm = whole(mm),
                d = style.delimiter,
                s = sec_str(s),
                sf = style.suffix,
            ),
        };
    }

    if hm == 7 {
        // Seconds-only total; overrides the hours/minutes rendering above.
        let (hwidth, hprec) = match precision {
            0 => (2, 0), // "%#02d"
            1 => (6, 1), // "%#06.1f"
            2 => (7, 2), // "%#07.2f"
            _ => (8, 3), // "%#08.3f"
        };
        let s = if hprec == 0 {
            format!("{:02}", whole(sec))
        } else {
            format_fixed(sec, hwidth, hprec)
        };
        time_stamp = format!("{p}{s}{sf}", p = style.prefix, sf = style.suffix);
    }

    if hm == 5 {
        if let Some(idx) = time_stamp.rfind('.') {
            time_stamp = format!("{},{}", &time_stamp[..idx], &time_stamp[idx + 1..]);
        }
    }

    let stamp_string = if style.font.is_empty() {
        format!(
            "{ts}\n{weight}\n{slant}\n{underline}\nTextColour\n{fc}\nTextBgColour\n{bgc}\n",
            ts = time_stamp,
            weight = style.weight,
            slant = style.slant,
            underline = style.underline,
            fc = style.textcolour,
            bgc = style.bgcolour,
        )
    } else {
        format!(
            "{ts}\n{weight}\n{slant}\n{underline}\nFont\n{font}\nSize\n{size}\nTextColour\n{fc}\nTextBgColour\n{bgc}\n",
            ts = time_stamp,
            weight = style.weight,
            slant = style.slant,
            underline = style.underline,
            font = style.font,
            size = style.fontsize,
            fc = style.textcolour,
            bgc = style.bgcolour,
        )
    };

    Stamp {
        timestamp: time_stamp,
        prefix: style.prefix.clone(),
        suffix: style.suffix.clone(),
        delimiter: style.delimiter.clone(),
        weight: style.weight.clone(),
        slant: style.slant.clone(),
        underline: style.underline.clone(),
        font: style.font.clone(),
        fontsize: style.fontsize,
        textcolour: style.textcolour.clone(),
        bgcolour: style.bgcolour.clone(),
        stamp_string,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Millis;

    fn style(hmformat: u8, format: u8, precision: u8) -> StampStyle {
        StampStyle {
            prefix: "(".into(),
            suffix: ")".into(),
            delimiter: ":".into(),
            weight: "Normal".into(),
            slant: "Normal".into(),
            underline: "Normal".into(),
            font: String::new(),
            fontsize: 0,
            textcolour: String::new(),
            bgcolour: String::new(),
            format,
            hmformat,
            precision,
        }
    }

    #[test]
    fn zero_position_minutes_collapse() {
        // Legacy hmformat 0-6 are now 1-7.
        assert_eq!(
            format_timestamp(Millis::ZERO, &style(1, 0, 1)).timestamp,
            "(00:00)"
        );
        assert_eq!(
            format_timestamp(Millis::ZERO, &style(2, 0, 1)).timestamp,
            "(00:00)"
        );
        assert_eq!(
            format_timestamp(Millis::ZERO, &style(3, 0, 1)).timestamp,
            "(00:00.0)"
        );
        assert_eq!(
            format_timestamp(Millis::ZERO, &style(7, 0, 3)).timestamp,
            "(0000.000)"
        );
    }

    #[test]
    fn exact_minute_boundary() {
        // 2:00 exactly, hours>format rules apply at the boundary.
        assert_eq!(
            format_timestamp(Millis::new(120_000.0), &style(1, 0, 1)).timestamp,
            "(02:00)"
        );
        assert_eq!(
            format_timestamp(Millis::new(120_000.0), &style(1, 1, 1)).timestamp,
            "(00:02:00)"
        );
    }

    #[test]
    fn subrip_uses_comma_webvtt_keeps_period() {
        // Legacy subtitle hmformat 4/5 are now 5/6.
        assert_eq!(
            format_timestamp(Millis::new(1_234.0), &style(5, 0, 0)).timestamp,
            "(00:01,234)"
        );
        assert_eq!(
            format_timestamp(Millis::new(1_234.0), &style(6, 0, 0)).timestamp,
            "(00:01.234)"
        );
    }

    #[test]
    fn style_fields_are_carried_through() {
        let stamp = format_timestamp(Millis::new(120_000.0), &style(0, 0, 1));
        assert_eq!(stamp.prefix, "(");
        assert_eq!(stamp.suffix, ")");
        assert_eq!(stamp.delimiter, ":");
        assert_eq!(stamp.weight, "Normal");
        assert_eq!(stamp.slant, "Normal");
        assert_eq!(stamp.underline, "Normal");
        assert_eq!(stamp.font, "");
        assert_eq!(stamp.fontsize, 0);
        assert_eq!(stamp.textcolour, "");
        assert_eq!(stamp.bgcolour, "");
    }

    #[test]
    fn hmformat_none_omits_the_time_component() {
        let mut s = style(0, 0, 1);
        s.prefix = "[?".into();
        s.suffix = "]".into();
        assert_eq!(format_timestamp(Millis::ZERO, &s).timestamp, "[?]");
        assert_eq!(
            format_timestamp(Millis::new(3_723_456.0), &s).timestamp,
            "[?]"
        );
        let mut empty_time = style(0, 0, 1);
        empty_time.prefix = "[".into();
        empty_time.suffix = "]".into();
        assert_eq!(
            format_timestamp(Millis::new(120_000.0), &empty_time).timestamp,
            "[]"
        );
    }
}
