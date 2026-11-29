//! A popup's width or height: cells (`90`), or a share of the space it
//! opens in (`"80%"`), as config files, the command line and API requests
//! give it.
//!
//! Adapted from Herdr's `src/popup_size.rs` (Copyright Herdr contributors,
//! Apache-2.0; see NOTICE). Changed: no drawing types, renamed methods, and
//! a share that cannot overflow.

use std::borrow::Cow;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A popup's width or height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupSize {
    /// This many cells.
    Cells(u16),
    /// This percent, 1 to 100.
    Percent(u8),
}

impl PopupSize {
    /// The cells it comes to out of `available`.
    pub fn of(self, available: u16) -> u16 {
        match self {
            Self::Cells(cells) => cells,
            Self::Percent(p) => {
                u16::try_from(u32::from(available) * u32::from(p) / 100).unwrap_or(available)
            }
        }
    }

    /// Reads `90` or `80%`.
    pub fn parse(value: &str) -> Result<Self, String> {
        if let Some(percent) = value.strip_suffix('%') {
            let percent = percent
                .parse::<u8>()
                .map_err(|_| "must be a number of cells or a percentage like 80%".to_owned())?;
            if !(1..=100).contains(&percent) {
                return Err("percentage must be between 1% and 100%".to_owned());
            }
            return Ok(Self::Percent(percent));
        }
        value
            .parse::<u16>()
            .map(Self::Cells)
            .map_err(|_| "must be a number of cells or a percentage like 80%".to_owned())
    }
}

impl Serialize for PopupSize {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Cells(cells) => serializer.serialize_u16(*cells),
            Self::Percent(percent) => serializer.serialize_str(&format!("{percent}%")),
        }
    }
}

impl<'de> Deserialize<'de> for PopupSize {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl serde::de::Visitor<'_> for Visitor {
            type Value = PopupSize;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a cell count or percentage string like 80%")
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<PopupSize, E> {
                u16::try_from(value)
                    .map(PopupSize::Cells)
                    .map_err(|_| E::custom("cell count must fit in u16"))
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<PopupSize, E> {
                u16::try_from(value)
                    .map(PopupSize::Cells)
                    .map_err(|_| E::custom("cell count must be between 0 and 65535"))
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<PopupSize, E> {
                if !value.ends_with('%') {
                    return Err(E::custom(
                        "string sizes must be percentages like 80%; use a number for cells",
                    ));
                }
                PopupSize::parse(value).map_err(E::custom)
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

impl schemars::JsonSchema for PopupSize {
    fn schema_name() -> Cow<'static, str> {
        "PopupSize".into()
    }

    fn json_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "oneOf": [
                {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": 65535,
                    "description": "Outer popup size in terminal cells, including the border."
                },
                {
                    "type": "string",
                    "pattern": "^(100|[1-9][0-9]?)%$",
                    "description": "Outer popup size as a percentage of the space it opens in, for example 80%."
                }
            ]
        })
    }
}
