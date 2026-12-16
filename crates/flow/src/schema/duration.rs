//! Durations written the way people write them in YAML: `30s`, `90m`, `2h`, `1d`, `1h30m`.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A length of time, kept as the text it was written as and as whole seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Duration {
    text: String,
    secs: u64,
}

impl Duration {
    /// Parses `1h30m`-style text: one or more `<number><unit>` parts, unit `d`, `h`, `m` or `s`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad = || format!("`{text}` is not a duration: write it like 30s, 90m, 2h, 1d or 1h30m");
        let mut secs: u64 = 0;
        let mut digits = String::new();
        for c in text.chars() {
            if c.is_ascii_digit() {
                digits.push(c);
                continue;
            }
            let unit = match c {
                'd' => 86_400,
                'h' => 3_600,
                'm' => 60,
                's' => 1,
                _ => return Err(bad()),
            };
            let n: u64 = digits.parse().map_err(|_| bad())?;
            secs = n
                .checked_mul(unit)
                .and_then(|part| secs.checked_add(part))
                .ok_or_else(bad)?;
            digits.clear();
        }
        if !digits.is_empty() || secs == 0 {
            return Err(bad());
        }
        Ok(Self {
            text: text.to_owned(),
            secs,
        })
    }

    /// The length in whole seconds.
    pub fn as_secs(&self) -> u64 {
        self.secs
    }

    /// `secs` written the way a flow file would (`1h30m`, `45s`); `None` for 0.
    pub fn from_secs(secs: u64) -> Option<Self> {
        if secs == 0 {
            return None;
        }
        let mut text = String::new();
        let mut left = secs;
        for (unit, size) in [('d', 86_400), ('h', 3_600), ('m', 60), ('s', 1)] {
            if left >= size {
                text.push_str(&format!("{}{unit}", left / size));
                left %= size;
            }
        }
        Some(Self { text, secs })
    }
}

impl fmt::Display for Duration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl Serialize for Duration {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.text)
    }
}

impl<'de> Deserialize<'de> for Duration {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        Duration::parse(&text).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for Duration {
    fn schema_name() -> Cow<'static, str> {
        "Duration".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "pattern": "^([0-9]+[dhms])+$",
            "description": "A length of time such as 30s, 90m, 2h, 1d or 1h30m."
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Duration;

    #[test]
    fn parses_units_and_combinations() {
        assert_eq!(Duration::parse("30s").unwrap().as_secs(), 30);
        assert_eq!(Duration::parse("2h").unwrap().as_secs(), 7_200);
        assert_eq!(Duration::parse("1h30m").unwrap().as_secs(), 5_400);
        assert_eq!(Duration::parse("1d").unwrap().as_secs(), 86_400);
        for bad in [
            "",
            "2",
            "h",
            "0s",
            "2x",
            "1.5h",
            "-1h",
            "99999999999999999999d",
        ] {
            assert!(Duration::parse(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn writes_seconds_back_as_text() {
        assert_eq!(Duration::from_secs(5_400).unwrap().to_string(), "1h30m");
        assert_eq!(Duration::from_secs(90_061).unwrap().to_string(), "1d1h1m1s");
        assert_eq!(Duration::from_secs(45).unwrap().to_string(), "45s");
        assert!(Duration::from_secs(0).is_none());
        let back = Duration::parse(&Duration::from_secs(3_725).unwrap().to_string()).unwrap();
        assert_eq!(back.as_secs(), 3_725);
    }
}
