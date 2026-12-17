//! Number formatting and rounding the way Java does it, so messages and results read the same on both runtimes.

/// `Double.toString( value )`: the shortest digits that read back as the same number, in plain notation from 0.001 up to 10 million
/// and in computerized scientific notation (`1.0E7`) outside that.
pub fn d(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    let exp_form = format!("{:e}", value.abs());
    let (mantissa, exponent) = exp_form.split_once('e').unwrap_or((&exp_form, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if value < 0.0 { "-" } else { "" };
    let magnitude = value.abs();
    if (1e-3..1e7).contains(&magnitude) {
        // plain notation
        let point = exponent + 1; // digits before the decimal point
        let s = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if (point as usize) >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
        } else {
            format!(
                "{}.{}",
                &digits[..point as usize],
                &digits[point as usize..]
            )
        };
        format!("{sign}{s}")
    } else {
        let rest = if digits.len() > 1 { &digits[1..] } else { "0" };
        format!("{sign}{}.{}E{}", &digits[..1], rest, exponent)
    }
}

/// `Float.toString( value )`
pub fn f(value: f32) -> String {
    if value.is_nan() || value.is_infinite() || value == 0.0 {
        return d(value as f64);
    }
    // the shortest digits of the float, read as a double
    let shortest: f64 = format!("{:e}", value).parse().unwrap_or(value as f64);
    d(shortest)
}

/// `Math.round( double )`: the closest whole number, halves rounded up
pub fn round(x: f64) -> i64 {
    if x.is_nan() {
        return 0;
    }
    let floor = x.floor();
    let r = if x - floor >= 0.5 { floor + 1.0 } else { floor };
    r as i64
}

/// `Math.round( float )`
pub fn roundf(x: f32) -> i32 {
    if x.is_nan() {
        return 0;
    }
    let floor = x.floor();
    let r = if x - floor >= 0.5 { floor + 1.0 } else { floor };
    r as i32
}

/// `Math.rint`: the closest whole number, halves to even
pub fn rint(x: f64) -> f64 {
    x.round_ties_even()
}

/// A list the way Java's `List.toString` writes it: `[a, b, c]`
pub fn list<S: AsRef<str>>(items: impl IntoIterator<Item = S>) -> String {
    format!(
        "[{}]",
        items
            .into_iter()
            .map(|s| s.as_ref().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// `String.format( Locale.ROOT, "%.<places>f", value )`: Java rounds the shortest decimal digits of the double half up, so
/// 0.125 is 0.13 and 1.005 is 1.01, where Rust would round the exact binary value
pub fn fixed(value: f64, places: usize) -> String {
    if !value.is_finite() {
        return if value.is_nan() {
            "NaN".into()
        } else if value > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    let negative = value.is_sign_negative();
    // Display never uses an exponent and gives the shortest digits that read back as the same double
    let text = format!("{}", value.abs());
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let mut digits: Vec<u8> = whole.bytes().chain(fraction.bytes()).map(|b| b - b'0').collect();
    let point = whole.len();
    let keep = point + places;
    let round_up = digits.len() > keep && digits[keep] >= 5;
    digits.resize(keep, 0);
    let mut point = point;
    if round_up {
        let mut i = keep;
        loop {
            if i == 0 {
                digits.insert(0, 1);
                point += 1;
                break;
            }
            i -= 1;
            if digits[i] == 9 {
                digits[i] = 0;
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let text: String = digits.iter().map(|d| (d + b'0') as char).collect();
    let (w, f) = text.split_at(point);
    let w = if w.is_empty() { "0" } else { w };
    // Java keeps the sign of a negative value that rounds to zero, and of -0.0
    let sign = if negative { "-" } else { "" };
    if places == 0 {
        format!("{sign}{w}")
    } else {
        format!("{sign}{w}.{f}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_read_like_java() {
        assert_eq!(d(440.0), "440.0");
        assert_eq!(d(0.5), "0.5");
        assert_eq!(d(22050.0), "22050.0");
        assert_eq!(d(1e7), "1.0E7");
        assert_eq!(d(0.0001), "1.0E-4");
        assert_eq!(d(-3.25), "-3.25");
        assert_eq!(d(0.001), "0.001");
        assert_eq!(d(123456.789), "123456.789");
        assert_eq!(d(1.0 / 3.0), "0.3333333333333333");
        assert_eq!(d(f64::NAN), "NaN");
        assert_eq!(d(1.5e-12), "1.5E-12");
    }

    #[test]
    fn rounding_matches_java() {
        assert_eq!(round(2.5), 3);
        assert_eq!(round(-2.5), -2);
        assert_eq!(round(0.49999999999999994), 0);
        assert_eq!(rint(2.5), 2.0);
    }

    #[test]
    fn fixed_matches_string_format() {
        let cases = [
            (-0.001, "-0.00", "-0.0"),
            (-0.0, "-0.00", "-0.0"),
            (0.125, "0.13", "0.1"),
            (1.005, "1.01", "1.0"),
            (2.675, "2.68", "2.7"),
            (0.995, "1.00", "1.0"),
            (99.995, "100.00", "100.0"),
            (1e-7, "0.00", "0.0"),
            (123456.785, "123456.79", "123456.8"),
            (0.5, "0.50", "0.5"),
            (80.25, "80.25", "80.3"),
        ];
        for (v, two, one) in cases {
            assert_eq!(fixed(v, 2), two, "{v}");
            assert_eq!(fixed(v, 1), one, "{v}");
        }
    }
}
