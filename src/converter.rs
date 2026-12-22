use crate::app::{enqueue_bg_event, BgEvent};
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const FX_REFRESH_INTERVAL_SECS: i64 = 86_400;
static FX_FETCH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

struct FxFetchGuard;
impl Drop for FxFetchGuard {
    fn drop(&mut self) {
        FX_FETCH_IN_FLIGHT.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionResult {
    pub kind: &'static str,
    pub title: String,
    pub sub: String,
    pub copy_value: String,
    pub swatch: String,
}

/// Fallback EUR-base FX rates used when offline or before the first daily ECB fetch completes.
const FALLBACK_EUR_RATES: &[(&str, f64)] = &[
    ("EUR", 1.0),
    ("USD", 1.08),
    ("GBP", 0.85),
    ("SEK", 11.20),
    ("NOK", 11.60),
    ("DKK", 7.46),
    ("CHF", 0.94),
    ("JPY", 162.0),
    ("CAD", 1.49),
    ("AUD", 1.66),
    ("NZD", 1.81),
    ("CNY", 7.80),
    ("INR", 90.5),
    ("BRL", 6.15),
    ("MXN", 21.0),
    ("PLN", 4.30),
    ("CZK", 25.1),
    ("HUF", 400.0),
    ("RON", 4.97),
    ("TRY", 37.0),
    ("KRW", 1490.0),
    ("SGD", 1.45),
    ("HKD", 8.40),
    ("ZAR", 19.6),
    ("ILS", 4.00),
    ("THB", 37.2),
    ("MYR", 4.78),
    ("IDR", 17100.0),
    ("PHP", 62.5),
    ("ISK", 150.0),
];

const TIMEZONES: &[(&str, i32, &str)] = &[
    ("utc", 0, "UTC"),
    ("gmt", 0, "GMT"),
    ("wet", 0, "WET"),
    ("bst", 60, "BST"),
    ("london", 0, "London (GMT/UTC)"),
    ("cet", 60, "CET"),
    ("cest", 120, "CEST"),
    ("paris", 60, "Paris (CET)"),
    ("berlin", 60, "Berlin (CET)"),
    ("stockholm", 60, "Stockholm (CET)"),
    ("oslo", 60, "Oslo (CET)"),
    ("amsterdam", 60, "Amsterdam (CET)"),
    ("eet", 120, "EET"),
    ("eest", 180, "EEST"),
    ("est", -300, "EST"),
    ("edt", -240, "EDT"),
    ("nyc", -300, "New York (EST)"),
    ("newyork", -300, "New York (EST)"),
    ("cst", -360, "CST"),
    ("cdt", -300, "CDT"),
    ("chicago", -360, "Chicago (CST)"),
    ("mst", -420, "MST"),
    ("mdt", -360, "MDT"),
    ("pst", -480, "PST"),
    ("pdt", -420, "PDT"),
    ("la", -480, "Los Angeles (PST)"),
    ("dubai", 240, "Dubai (GST)"),
    ("ist", 330, "IST"),
    ("india", 330, "India (IST)"),
    ("sgt", 480, "SGT"),
    ("singapore", 480, "Singapore (SGT)"),
    ("hkt", 480, "HKT"),
    ("jst", 540, "JST"),
    ("tokyo", 540, "Tokyo (JST)"),
    ("aest", 600, "AEST"),
    ("aedt", 660, "AEDT"),
    ("sydney", 600, "Sydney (AEST)"),
    ("brt", -180, "BRT"),
];

pub fn evaluate_conversion(
    raw: &str,
    live_rates: Option<&HashMap<String, f64>>,
) -> Option<ConversionResult> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 96 {
        return None;
    }

    if let Some(res) = eval_color(s) {
        return Some(res);
    }
    if let Some(res) = eval_now_in_tz(s) {
        return Some(res);
    }
    if let Some(res) = eval_tz_conversion(s) {
        return Some(res);
    }
    if let Some(res) = eval_imperial_height(s) {
        return Some(res);
    }
    if let Some(res) = eval_unit_or_currency(s, live_rates) {
        return Some(res);
    }

    None
}

fn eval_color(s: &str) -> Option<ConversionResult> {
    let (r, g, b) = if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 3 && hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            (r, g, b)
        } else if hex.len() == 6 && hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            (r, g, b)
        } else {
            return None;
        }
    } else if let Some(inner) = s
        .to_ascii_lowercase()
        .strip_prefix("rgb(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(|p| p.trim()).collect();
        if parts.len() != 3 {
            return None;
        }
        (
            parts[0].parse::<u8>().ok()?,
            parts[1].parse::<u8>().ok()?,
            parts[2].parse::<u8>().ok()?,
        )
    } else {
        return None;
    };

    let hex = format!("#{r:02x}{g:02x}{b:02x}");
    let (h, sat, light) = rgb_to_hsl(r, g, b);
    let rgb_str = format!("rgb({r}, {g}, {b})");
    let hsl_str = format!("hsl({h}, {sat}%, {light}%)");

    Some(ConversionResult {
        kind: "Color",
        title: format!("{hex} · {rgb_str}"),
        sub: format!("{hsl_str} · Enter to copy {hex}"),
        copy_value: hex.clone(),
        swatch: hex,
    })
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (i32, i32, i32) {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d.abs() < 1e-9 {
        return (0, 0, (l * 100.0).round() as i32);
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if (max - rf).abs() < 1e-9 {
        ((gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }) * 60.0
    } else if (max - gf).abs() < 1e-9 {
        ((bf - rf) / d + 2.0) * 60.0
    } else {
        ((rf - gf) / d + 4.0) * 60.0
    };
    (
        h.round() as i32 % 360,
        (s * 100.0).round() as i32,
        (l * 100.0).round() as i32,
    )
}

fn lookup_tz(name: &str) -> Option<(i32, &'static str)> {
    let key = name.trim().to_ascii_lowercase().replace([' ', '-'], "");
    TIMEZONES
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, offset, label)| (*offset, *label))
}

fn format_hhmm(mut mins: i32) -> String {
    mins = mins.rem_euclid(1440);
    format!("{:02}:{:02}", mins / 60, mins % 60)
}

fn eval_now_in_tz(s: &str) -> Option<ConversionResult> {
    let lower = s.to_ascii_lowercase();
    let target_name = lower
        .strip_prefix("now in ")
        .or_else(|| lower.strip_prefix("time in "))?
        .trim();
    let (offset_min, label) = lookup_tz(target_name)?;
    let utc_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let utc_min = ((utc_secs / 60) % 1440) as i32;
    let out = format_hhmm(utc_min + offset_min);
    Some(ConversionResult {
        kind: "Conv",
        title: format!("{out} {label}"),
        sub: "Current standard time · Enter to copy".to_string(),
        copy_value: out,
        swatch: String::new(),
    })
}

fn eval_tz_conversion(s: &str) -> Option<ConversionResult> {
    let lower = s.to_ascii_lowercase();
    let (lhs, rhs) = split_connector(&lower)?;
    let (to_off, to_label) = lookup_tz(rhs)?;

    let mut tokens: Vec<&str> = lhs.split_whitespace().collect();
    if tokens.len() < 2 || tokens.len() > 3 {
        return None;
    }
    let from_tok = tokens.pop()?;
    let (from_off, from_label) = lookup_tz(from_tok)?;

    let (time_str, ampm) = if tokens.len() == 2 {
        (tokens[0], Some(tokens[1]))
    } else {
        let raw_t = tokens[0];
        if let Some(t) = raw_t.strip_suffix("am") {
            (t, Some("am"))
        } else if let Some(t) = raw_t.strip_suffix("pm") {
            (t, Some("pm"))
        } else {
            (raw_t, None)
        }
    };

    let (h_str, m_str) = time_str.split_once(':')?;
    let mut hour: i32 = h_str.parse().ok()?;
    let minute: i32 = m_str.parse().ok()?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) {
        return None;
    }
    match ampm {
        Some("am") => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            if hour == 12 {
                hour = 0;
            }
        }
        Some("pm") => {
            if !(1..=12).contains(&hour) {
                return None;
            }
            if hour < 12 {
                hour += 12;
            }
        }
        Some(_) => return None,
        None => {}
    }

    let total_from = hour * 60 + minute;
    let total_utc = total_from - from_off;
    let total_to = total_utc + to_off;
    let day_shift = if total_to >= 1440 {
        " (+1 day)"
    } else if total_to < 0 {
        " (-1 day)"
    } else {
        ""
    };
    let out = format_hhmm(total_to);
    let src_fmt = format_hhmm(total_from);
    Some(ConversionResult {
        kind: "Conv",
        title: format!("{out} {to_label}{day_shift}"),
        sub: format!("{src_fmt} {from_label} → {to_label} · Enter to copy"),
        copy_value: out,
        swatch: String::new(),
    })
}

fn eval_imperial_height(s: &str) -> Option<ConversionResult> {
    let lower = s.to_ascii_lowercase();
    let (lhs, rhs) = split_connector(&lower)?;
    let target = rhs.trim();
    if !matches!(target, "cm" | "m" | "in" | "inch" | "inches") {
        return None;
    }
    let compact = lhs.replace('"', "").replace("inches", "").replace("inch", "");
    let (ft_str, in_str) = if let Some((a, b)) = compact.split_once("ft") {
        (a.trim(), b.trim())
    } else if let Some((a, b)) = compact.split_once('\'') {
        (a.trim(), b.trim())
    } else {
        return None;
    };
    let ft: f64 = ft_str.parse().ok()?;
    let inches: f64 = if in_str.is_empty() {
        0.0
    } else {
        in_str.parse().ok()?
    };
    if !ft.is_finite() || !inches.is_finite() {
        return None;
    }
    let total_in = ft * 12.0 + inches;
    let (val, unit) = match target {
        "cm" => (total_in * 2.54, "cm"),
        "m" => (total_in * 0.0254, "m"),
        _ => (total_in, "in"),
    };
    if !val.is_finite() {
        return None;
    }
    let fmt = format_num(val);
    Some(ConversionResult {
        kind: "Conv",
        title: format!("{fmt} {unit}"),
        sub: format!("{ft} ft {inches} in → {unit} · Enter to copy"),
        copy_value: fmt,
        swatch: String::new(),
    })
}

fn split_connector(lower: &str) -> Option<(&str, &str)> {
    for sep in [" to ", " in ", " -> ", " => "] {
        if let Some((l, r)) = lower.split_once(sep) {
            let l = l.trim();
            let r = r.trim();
            if !l.is_empty() && !r.is_empty() {
                return Some((l, r));
            }
        }
    }
    None
}

fn parse_value_and_unit(lhs: &str) -> Option<(f64, String)> {
    let s = lhs.trim();
    let mut split_idx = 0usize;
    for (idx, ch) in s.char_indices() {
        if ch.is_ascii_digit() || ch == '.' || ch == ',' || (idx == 0 && (ch == '-' || ch == '+'))
        {
            split_idx = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if split_idx == 0 {
        return None;
    }
    let num_str = s[..split_idx].replace(',', "");
    let val: f64 = num_str.parse().ok()?;
    let unit = s[split_idx..].trim().to_ascii_lowercase();
    if unit.is_empty() || !val.is_finite() {
        return None;
    }
    Some((val, unit))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnitDim {
    Length,
    Weight,
    Data,
    Speed,
    Volume,
}

fn unit_factor(u: &str) -> Option<(UnitDim, f64, &'static str)> {
    match u {
        // Length -> base meters
        "mm" | "millimeter" | "millimeters" => Some((UnitDim::Length, 0.001, "mm")),
        "cm" | "centimeter" | "centimeters" => Some((UnitDim::Length, 0.01, "cm")),
        "m" | "meter" | "meters" => Some((UnitDim::Length, 1.0, "m")),
        "km" | "kilometer" | "kilometers" => Some((UnitDim::Length, 1000.0, "km")),
        "in" | "inch" | "inches" => Some((UnitDim::Length, 0.0254, "in")),
        "ft" | "foot" | "feet" => Some((UnitDim::Length, 0.3048, "ft")),
        "yd" | "yard" | "yards" => Some((UnitDim::Length, 0.9144, "yd")),
        "mi" | "mile" | "miles" => Some((UnitDim::Length, 1609.344, "mi")),
        // Weight -> base grams
        "mg" => Some((UnitDim::Weight, 0.001, "mg")),
        "g" | "gram" | "grams" => Some((UnitDim::Weight, 1.0, "g")),
        "kg" | "kilogram" | "kilograms" => Some((UnitDim::Weight, 1000.0, "kg")),
        "oz" | "ounce" | "ounces" => Some((UnitDim::Weight, 28.349523125, "oz")),
        "lb" | "lbs" | "pound" | "pounds" => Some((UnitDim::Weight, 453.59237, "lb")),
        "st" | "stone" => Some((UnitDim::Weight, 6350.29318, "st")),
        // Data -> base bytes (decimal SI + binary IEC)
        "b" | "byte" | "bytes" => Some((UnitDim::Data, 1.0, "B")),
        "kb" => Some((UnitDim::Data, 1_000.0, "KB")),
        "mb" => Some((UnitDim::Data, 1_000_000.0, "MB")),
        "gb" => Some((UnitDim::Data, 1_000_000_000.0, "GB")),
        "tb" => Some((UnitDim::Data, 1_000_000_000_000.0, "TB")),
        "kib" => Some((UnitDim::Data, 1024.0, "KiB")),
        "mib" => Some((UnitDim::Data, 1024.0 * 1024.0, "MiB")),
        "gib" => Some((UnitDim::Data, 1024.0 * 1024.0 * 1024.0, "GiB")),
        "tib" => Some((UnitDim::Data, 1024.0_f64.powi(4), "TiB")),
        // Speed -> base m/s
        "m/s" | "mps" => Some((UnitDim::Speed, 1.0, "m/s")),
        "kmh" | "kph" | "km/h" => Some((UnitDim::Speed, 1.0 / 3.6, "km/h")),
        "mph" => Some((UnitDim::Speed, 0.44704, "mph")),
        "kt" | "kts" | "knot" | "knots" => Some((UnitDim::Speed, 0.514444, "knots")),
        // Volume -> base liters
        "ml" => Some((UnitDim::Volume, 0.001, "mL")),
        "l" | "liter" | "liters" | "litre" => Some((UnitDim::Volume, 1.0, "L")),
        "floz" | "fl_oz" => Some((UnitDim::Volume, 0.0295735, "fl oz")),
        "cup" | "cups" => Some((UnitDim::Volume, 0.236588, "cups")),
        "pt" | "pint" => Some((UnitDim::Volume, 0.473176, "pt")),
        "gal" | "gallon" | "gallons" => Some((UnitDim::Volume, 3.78541, "gal")),
        _ => None,
    }
}

fn temp_unit(u: &str) -> Option<char> {
    match u {
        "c" | "°c" | "celsius" => Some('C'),
        "f" | "°f" | "fahrenheit" => Some('F'),
        "k" | "kelvin" => Some('K'),
        _ => None,
    }
}

fn fx_rate(code: &str, live_rates: Option<&HashMap<String, f64>>) -> Option<(f64, bool)> {
    let upper = code.to_ascii_uppercase();
    if upper == "EUR" {
        return Some((1.0, live_rates.is_some()));
    }
    if let Some(map) = live_rates {
        if let Some(&r) = map.get(&upper) {
            if r > 0.0 && r.is_finite() {
                return Some((r, true));
            }
        }
    }
    FALLBACK_EUR_RATES
        .iter()
        .find(|(k, _)| *k == upper)
        .map(|(_, r)| (*r, false))
}

fn eval_unit_or_currency(
    s: &str,
    live_rates: Option<&HashMap<String, f64>>,
) -> Option<ConversionResult> {
    let lower = s.to_ascii_lowercase();
    let (lhs, rhs) = split_connector(&lower)?;
    let (val, from_raw) = parse_value_and_unit(lhs)?;
    let to_raw = rhs.trim();

    // Temperature
    if let (Some(fc), Some(tc)) = (temp_unit(&from_raw), temp_unit(to_raw)) {
        let c = match fc {
            'C' => val,
            'F' => (val - 32.0) * 5.0 / 9.0,
            'K' => val - 273.15,
            _ => return None,
        };
        let out = match tc {
            'C' => c,
            'F' => c * 9.0 / 5.0 + 32.0,
            'K' => c + 273.15,
            _ => return None,
        };
        if !out.is_finite() {
            return None;
        }
        let fmt = format_num(out);
        let sym = |ch: char| if ch == 'K' { "K" } else { if ch == 'C' { "°C" } else { "°F" } };
        return Some(ConversionResult {
            kind: "Conv",
            title: format!("{fmt} {}", sym(tc)),
            sub: format!("{} {} → {} · Enter to copy", format_num(val), sym(fc), sym(tc)),
            copy_value: fmt,
            swatch: String::new(),
        });
    }

    // Physical & data units
    if let (Some((fd, ff, fl)), Some((td, tf, tl))) = (unit_factor(&from_raw), unit_factor(to_raw)) {
        if fd == td {
            let out = val * ff / tf;
            if !out.is_finite() {
                return None;
            }
            let fmt = format_num(out);
            return Some(ConversionResult {
                kind: "Conv",
                title: format!("{fmt} {tl}"),
                sub: format!("{} {fl} → {tl} · Enter to copy", format_num(val)),
                copy_value: fmt,
                swatch: String::new(),
            });
        }
    }

    // Currency conversion (3-letter codes)
    if from_raw.len() == 3 && to_raw.len() == 3 {
        if let (Some((fr, flive)), Some((tr, tlive))) =
            (fx_rate(&from_raw, live_rates), fx_rate(to_raw, live_rates))
        {
            let out = (val / fr) * tr;
            if !out.is_finite() {
                return None;
            }
            let fu = from_raw.to_ascii_uppercase();
            let tu = to_raw.to_ascii_uppercase();
            let fmt = format!("{out:.2}");
            let src = if flive && tlive {
                "cached ECB rate"
            } else {
                "offline estimate"
            };
            return Some(ConversionResult {
                kind: "Conv",
                title: format!("{fmt} {tu}"),
                sub: format!("{val:.2} {fu} → {tu} ({src}) · Enter to copy"),
                copy_value: fmt,
                swatch: String::new(),
            });
        }
    }

    None
}

fn format_num(v: f64) -> String {
    if (v.fract()).abs() < 1e-9 && v.abs() < 1e15 {
        format!("{}", v.round() as i64)
    } else if v.abs() >= 100.0 {
        format!("{v:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        format!("{v:.4}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

pub fn refresh_fx_rates_async(last_updated: i64) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if last_updated > 0 && now.saturating_sub(last_updated) < FX_REFRESH_INTERVAL_SECS {
        return;
    }

    if FX_FETCH_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let spawned = std::thread::Builder::new()
        .name("edgey-fx-refresh".to_string())
        .spawn(move || {
            let _guard = FxFetchGuard;
            let out = Command::new("curl.exe")
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "--max-time",
                    "8",
                    "-fsSL",
                    "https://api.frankfurter.dev/v1/latest?base=EUR",
                ])
                .output();
            let Ok(out) = out else { return };
            if !out.status.success() || out.stdout.is_empty() {
                return;
            }
            let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
                return;
            };
            let Some(rates_obj) = val.get("rates").and_then(|v| v.as_object()) else {
                return;
            };
            let mut map = HashMap::new();
            map.insert("EUR".to_string(), 1.0);
            for (k, v) in rates_obj {
                if let Some(num) = v.as_f64() {
                    if num > 0.0 && num.is_finite() {
                        map.insert(k.to_ascii_uppercase(), num);
                    }
                }
            }
            if map.len() > 5 {
                if let Ok(rates_json) = serde_json::to_string(&map) {
                    enqueue_bg_event(BgEvent::FxRatesUpdated {
                        rates_json,
                        fetched_at: now,
                    });
                }
            }
        });
    if spawned.is_err() {
        FX_FETCH_IN_FLIGHT.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_length_weight_temp_data_and_height() {
        let h = evaluate_conversion("6ft 2 in cm", None).unwrap();
        assert!(h.title.starts_with("187.96"));
        let d = evaluate_conversion("256 mb to gb", None).unwrap();
        assert_eq!(d.title, "0.256 GB");
        let t = evaluate_conversion("100 c to f", None).unwrap();
        assert_eq!(t.title, "212 °F");
        let w = evaluate_conversion("10 kg to lb", None).unwrap();
        assert!(w.title.starts_with("22.04"));
    }

    #[test]
    fn converts_timezones_and_colors() {
        let tz = evaluate_conversion("18:00 est to cet", None).unwrap();
        assert_eq!(tz.title, "00:00 CET (+1 day)");
        let c = evaluate_conversion("#14171e", None).unwrap();
        assert_eq!(c.kind, "Color");
        assert_eq!(c.swatch, "#14171e");
        assert!(c.title.contains("rgb(20, 23, 30)"));
        let rgb = evaluate_conversion("rgb(255, 0, 128)", None).unwrap();
        assert_eq!(rgb.copy_value, "#ff0080");
    }

    #[test]
    fn converts_currency_with_live_and_fallback_rates() {
        let fb = evaluate_conversion("100 usd to eur", None).unwrap();
        assert!(fb.sub.contains("offline estimate"));
        let mut live = HashMap::new();
        live.insert("USD".to_string(), 1.25);
        live.insert("EUR".to_string(), 1.0);
        let res = evaluate_conversion("100 usd to eur", Some(&live)).unwrap();
        assert_eq!(res.copy_value, "80.00");
        assert!(res.sub.contains("cached ECB rate"));
    }
}
