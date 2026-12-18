//! Theme colours (docs/ux/standard.md §4, §11.5): the CSS colour forms a theme may use, read into
//! sRGB, and the WCAG 2 contrast ratio between two of them.
//!
//! Forms: `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb()`/`rgba()`, `hsl()`/`hsla()` and `oklch()`, with
//! comma or space separated arguments and an optional alpha (`/ a` or a fourth argument).
//! Anything else (named colours, `lab()`, `var()`, `none`) is not read.

/// A colour in gamma-encoded sRGB, each channel and alpha in `0..=1`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgba {
    pub const WHITE: Rgba = Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    pub const BLACK: Rgba = Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };

    /// This colour drawn over `below` (which is taken as opaque), as browsers blend: in sRGB.
    pub fn over(self, below: Rgba) -> Rgba {
        let mix = |top: f64, bottom: f64| self.a * top + (1.0 - self.a) * bottom;
        Rgba {
            r: mix(self.r, below.r),
            g: mix(self.g, below.g),
            b: mix(self.b, below.b),
            a: 1.0,
        }
    }

    /// WCAG 2 relative luminance (of the colour as if opaque).
    pub fn luminance(self) -> f64 {
        let linear = |c: f64| {
            if c <= 0.040_45 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.r) + 0.7152 * linear(self.g) + 0.0722 * linear(self.b)
    }

    /// `#rrggbb` (or `#rrggbbaa` when not opaque), for messages.
    pub fn hex(self) -> String {
        let byte = |c: f64| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        let mut out = format!(
            "#{:02x}{:02x}{:02x}",
            byte(self.r),
            byte(self.g),
            byte(self.b)
        );
        if self.a < 1.0 {
            out.push_str(&format!("{:02x}", byte(self.a)));
        }
        out
    }
}

/// The WCAG 2 contrast ratio of two opaque colours, `1..=21`.
pub fn contrast(a: Rgba, b: Rgba) -> f64 {
    let (la, lb) = (a.luminance(), b.luminance());
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Reads one colour, or says why it cannot.
pub fn parse(text: &str) -> Result<Rgba, String> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        return parse_hex(hex).ok_or_else(|| {
            format!("{text:?} is not a colour: use #rgb, #rrggbb or #rrggbbaa hex digits")
        });
    }
    let lower = text.to_ascii_lowercase();
    let Some((name, rest)) = lower.split_once('(') else {
        return Err(format!(
            "{text:?} is not a colour this theme format reads: use hex (#rrggbb), rgb(), hsl() or oklch()"
        ));
    };
    let Some(inner) = rest.strip_suffix(')') else {
        return Err(format!("{text:?} is missing its closing parenthesis"));
    };
    let args = arguments(inner).ok_or_else(|| {
        format!("{text:?}: expected three values and an optional alpha, e.g. {name}(… … … / 0.5)")
    })?;
    let colour = match name.trim() {
        "rgb" | "rgba" => rgb(&args),
        "hsl" | "hsla" => hsl(&args),
        "oklch" => oklch(&args),
        other => {
            return Err(format!(
                "{other}() is not a colour function this theme format reads: use rgb(), hsl() or oklch()"
            ));
        }
    };
    colour.ok_or_else(|| format!("{text:?} has a value out of range or unreadable"))
}

fn parse_hex(hex: &str) -> Option<Rgba> {
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let nibble = |i: usize| u8::from_str_radix(&hex[i..=i], 16).ok().map(|n| n * 17);
    let pair = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    let (r, g, b, a) = match hex.len() {
        3 => (nibble(0)?, nibble(1)?, nibble(2)?, 255),
        6 => (pair(0)?, pair(2)?, pair(4)?, 255),
        8 => (pair(0)?, pair(2)?, pair(4)?, pair(6)?),
        _ => return None,
    };
    let unit = |v: u8| f64::from(v) / 255.0;
    Some(Rgba {
        r: unit(r),
        g: unit(g),
        b: unit(b),
        a: unit(a),
    })
}

/// The three components and the alpha (`None` when absent) of a colour function.
struct Args<'a> {
    values: [&'a str; 3],
    alpha: Option<&'a str>,
}

fn arguments(inner: &str) -> Option<Args<'_>> {
    let parts: Vec<&str> = if inner.contains(',') {
        inner.split(',').map(str::trim).collect()
    } else {
        let (main, alpha) = match inner.split_once('/') {
            Some((main, alpha)) => (main, Some(alpha.trim())),
            None => (inner, None),
        };
        let mut parts: Vec<&str> = main.split_whitespace().collect();
        if let Some(alpha) = alpha {
            parts.push(alpha);
        }
        parts
    };
    match parts.as_slice() {
        [a, b, c] => Some(Args {
            values: [a, b, c],
            alpha: None,
        }),
        [a, b, c, alpha] => Some(Args {
            values: [a, b, c],
            alpha: Some(alpha),
        }),
        _ => None,
    }
}

/// A number, or a percentage as a fraction of `percent_of`.
fn number(text: &str, percent_of: f64) -> Option<f64> {
    match text.strip_suffix('%') {
        Some(percent) => Some(decimal(percent.trim())? / 100.0 * percent_of),
        None => decimal(text.trim()),
    }
}

/// `[+-]digits[.digits]` (or `.digits`), read by hand: `str::parse::<f64>` would bring core's
/// float parser and its tables into the Worker (about 15 KB), for colour values that need none of
/// its precision.
fn decimal(text: &str) -> Option<f64> {
    let (negative, digits) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if (whole.is_empty() && fraction.is_empty())
        || whole.len() > 12
        || fraction.len() > 12
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
        || (digits.contains('.') && fraction.is_empty())
    {
        return None;
    }
    let mut value = 0.0;
    for b in whole.bytes() {
        value = value * 10.0 + f64::from(b - b'0');
    }
    let mut scale = 1.0;
    for b in fraction.bytes() {
        scale /= 10.0;
        value += f64::from(b - b'0') * scale;
    }
    Some(if negative { -value } else { value })
}

/// `x - m * floor(x / m)`: `rem_euclid` would pull in libm's `fmod`.
fn wrap(x: f64, m: f64) -> f64 {
    x - m * (x / m).floor()
}

/// Sine and cosine of `x` radians (Taylor series after reducing to [-π, π]; error below 1e-7),
/// so the Worker carries no libm trigonometry for one oklch() conversion.
fn sin_cos(x: f64) -> (f64, f64) {
    let x = wrap(x + std::f64::consts::PI, std::f64::consts::TAU) - std::f64::consts::PI;
    let (mut sin, mut cos) = (0.0, 0.0);
    let (mut sin_term, mut cos_term) = (x, 1.0);
    for n in 1..=12 {
        sin += sin_term;
        cos += cos_term;
        let k = f64::from(2 * n);
        sin_term *= -x * x / (k * (k + 1.0));
        cos_term *= -x * x / ((k - 1.0) * k);
    }
    (sin, cos)
}

fn alpha(text: Option<&str>) -> Option<f64> {
    match text {
        None => Some(1.0),
        Some(text) => number(text, 1.0).filter(|a| (0.0..=1.0).contains(a)),
    }
}

fn hue(text: &str) -> Option<f64> {
    let text = text.strip_suffix("deg").unwrap_or(text);
    let value = decimal(text.trim())?;
    (value.abs() <= 1.0e6).then_some(value)
}

fn rgb(args: &Args) -> Option<Rgba> {
    let channel = |text: &str| {
        number(text, 255.0)
            .filter(|v| (0.0..=255.0).contains(v))
            .map(|v| v / 255.0)
    };
    Some(Rgba {
        r: channel(args.values[0])?,
        g: channel(args.values[1])?,
        b: channel(args.values[2])?,
        a: alpha(args.alpha)?,
    })
}

fn hsl(args: &Args) -> Option<Rgba> {
    let h = wrap(hue(args.values[0])?, 360.0);
    let fraction = |text: &str| {
        number(text, 100.0)
            .filter(|v| (0.0..=100.0).contains(v))
            .map(|v| v / 100.0)
    };
    let s = fraction(args.values[1])?;
    let l = fraction(args.values[2])?;
    let chroma = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = chroma * (1.0 - (wrap(h / 60.0, 2.0) - 1.0).abs());
    let m = l - chroma / 2.0;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    Some(Rgba {
        r: r + m,
        g: g + m,
        b: b + m,
        a: alpha(args.alpha)?,
    })
}

/// OKLCH to sRGB (Björn Ottosson's OKLab matrices), clipped into the sRGB gamut.
fn oklch(args: &Args) -> Option<Rgba> {
    let l = number(args.values[0], 1.0).filter(|v| (0.0..=1.0).contains(v))?;
    let c = number(args.values[1], 0.4).filter(|v| *v >= 0.0 && *v <= 0.5)?;
    let (sin, cos) = sin_cos(hue(args.values[2])?.to_radians());
    let (a, b) = (c * cos, c * sin);
    let l_ = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let m_ = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let s_ = (l - 0.089_484_177_5 * a - 1.291_485_548 * b).powi(3);
    let red = 4.076_741_662_1 * l_ - 3.307_711_591_3 * m_ + 0.230_969_929_2 * s_;
    let green = -1.268_438_004_6 * l_ + 2.609_757_401_1 * m_ - 0.341_319_396_5 * s_;
    let blue = -0.004_196_086_3 * l_ - 0.703_418_614_7 * m_ + 1.707_614_701 * s_;
    let encode = |linear: f64| {
        let linear = linear.clamp(0.0, 1.0);
        if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        }
    };
    Some(Rgba {
        r: encode(red),
        g: encode(green),
        b: encode(blue),
        a: alpha(args.alpha)?,
    })
}
