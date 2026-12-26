//! Typed opaque identifiers and validated editable display names.

use serde::{Deserialize, Deserializer, Serialize};
use std::error::Error;
use std::fmt;

/// Maximum byte length allowed for an opaque identifier.
pub const MAX_ID_LEN: usize = 128;

/// Maximum Unicode scalar value count allowed for a display name.
pub const MAX_DISPLAY_NAME_CHARS: usize = 128;

/// Validation failure returned when constructing an identifier or display name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationError {
    /// The input was empty (or whitespace-only for display names).
    Empty { field: &'static str },
    /// The input exceeded the configured maximum length.
    TooLong { field: &'static str, max: usize },
    /// An identifier contained characters outside ASCII `[A-Za-z0-9_-]`.
    InvalidIdentifierChar { field: &'static str, ch: char },
    /// A display name contained a control character.
    ControlChar { field: &'static str },
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty { field } => write!(f, "{field} must not be empty"),
            Self::TooLong { field, max } => write!(f, "{field} exceeds maximum length of {max}"),
            Self::InvalidIdentifierChar { field, ch } => {
                write!(f, "{field} contains invalid character {ch:?}")
            }
            Self::ControlChar { field } => write!(f, "{field} must not contain control characters"),
        }
    }
}

impl Error for ValidationError {}

fn validate_id(field: &'static str, value: &str) -> Result<(), ValidationError> {
    if value.is_empty() {
        return Err(ValidationError::Empty { field });
    }
    if value.len() > MAX_ID_LEN {
        return Err(ValidationError::TooLong {
            field,
            max: MAX_ID_LEN,
        });
    }
    for ch in value.chars() {
        if !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-') {
            return Err(ValidationError::InvalidIdentifierChar { field, ch });
        }
    }
    Ok(())
}

macro_rules! define_id {
    ($doc:literal, $name:ident, $field:literal) => {
        #[doc = $doc]
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Validate and construct a new immutable identifier.
            ///
            /// Identifiers must be non-empty ASCII strings containing only
            /// letters, digits, `_`, or `-`, with length at most [`MAX_ID_LEN`].
            pub fn new(raw: impl Into<String>) -> Result<Self, ValidationError> {
                let value = raw.into();
                validate_id($field, &value)?;
                Ok(Self(value))
            }

            /// Return the identifier as a string slice.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl TryFrom<&str> for $name {
            type Error = ValidationError;

            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let raw = String::deserialize(deserializer)?;
                Self::new(raw).map_err(serde::de::Error::custom)
            }
        }
    };
}

define_id!("Opaque immutable home identifier.", HomeId, "home_id");
define_id!(
    "Opaque immutable physical device identifier.",
    DeviceId,
    "device_id"
);
define_id!(
    "Opaque immutable channel identifier.",
    ChannelId,
    "channel_id"
);
define_id!("Opaque immutable user identifier.", UserId, "user_id");
define_id!(
    "Opaque immutable command request identifier.",
    RequestId,
    "request_id"
);

/// Human-facing editable label kept separate from immutable IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct DisplayName(String);

impl DisplayName {
    /// Trim outer whitespace and validate a display name.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, ValidationError> {
        let trimmed = raw.as_ref().trim();
        if trimmed.is_empty() {
            return Err(ValidationError::Empty {
                field: "display_name",
            });
        }
        if trimmed.chars().count() > MAX_DISPLAY_NAME_CHARS {
            return Err(ValidationError::TooLong {
                field: "display_name",
                max: MAX_DISPLAY_NAME_CHARS,
            });
        }
        if trimmed.chars().any(char::is_control) {
            return Err(ValidationError::ControlChar {
                field: "display_name",
            });
        }
        Ok(Self(trimmed.to_owned()))
    }

    /// Return the validated display name as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for DisplayName {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for DisplayName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for DisplayName {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_ids_and_rejects_invalid_ones() {
        let id = HomeId::new("h_syn-01").expect("valid home id");
        assert_eq!(id.as_str(), "h_syn-01");

        let too_long = "a".repeat(MAX_ID_LEN + 1);
        let cases = [
            ("", ValidationError::Empty { field: "device_id" }),
            (
                "dev/hall",
                ValidationError::InvalidIdentifierChar {
                    field: "device_id",
                    ch: '/',
                },
            ),
            (
                "dev hall",
                ValidationError::InvalidIdentifierChar {
                    field: "device_id",
                    ch: ' ',
                },
            ),
            (
                too_long.as_str(),
                ValidationError::TooLong {
                    field: "device_id",
                    max: MAX_ID_LEN,
                },
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(DeviceId::new(input), Err(expected));
        }
    }

    #[test]
    fn trims_and_validates_display_names() {
        let name = DisplayName::new("  Porch Light  ").expect("valid name");
        assert_eq!(name.as_str(), "Porch Light");

        assert_eq!(
            DisplayName::new("   "),
            Err(ValidationError::Empty {
                field: "display_name"
            })
        );
        assert_eq!(
            DisplayName::new("bad\nname"),
            Err(ValidationError::ControlChar {
                field: "display_name"
            })
        );
    }
}
