//! USB OTG port role policy.
//!
//! The ESP32-S3 has a single OTG controller: each boot runs it either as a
//! USB-MIDI host (keyboards/controllers plug into the synth) or as a
//! class-compliant USB-MIDI device (the synth plugs into a computer). The
//! persisted choice is applied once at boot; changing it requires a reboot.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UsbRole {
    #[default]
    Host,
    Device,
}

impl UsbRole {
    /// Stable persisted encoding. Unknown values fall back to `Host`.
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Host => 0,
            Self::Device => 1,
        }
    }

    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Device,
            _ => Self::Host,
        }
    }

    pub const fn toggled(self) -> Self {
        match self {
            Self::Host => Self::Device,
            Self::Device => Self::Host,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Host => "HOST",
            Self::Device => "DEVICE",
        }
    }

    /// Web/command key encoding (`host` / `device`).
    pub const fn key(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Device => "device",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "host" | "0" => Some(Self::Host),
            "device" | "1" => Some(Self::Device),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_encoding_round_trips_and_defaults_to_host() {
        for role in [UsbRole::Host, UsbRole::Device] {
            assert_eq!(UsbRole::from_u8(role.to_u8()), role);
            assert_eq!(UsbRole::parse(role.key()), Some(role));
            assert_eq!(role.toggled().toggled(), role);
        }
        assert_eq!(UsbRole::from_u8(0xFF), UsbRole::Host);
        assert_eq!(UsbRole::default(), UsbRole::Host);
        assert_eq!(UsbRole::parse("bogus"), None);
    }
}
