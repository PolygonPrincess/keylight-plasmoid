use crate::color::{
    clamp_brightness, clamp_temperature, mired_to_kelvin, MAX_BRIGHTNESS, MIN_TEMPERATURE_MIRED,
};
use serde::{Deserialize, Serialize};

/// Default HTTP port for Elgato Key Light devices.
pub const DEFAULT_ELGATO_PORT: u16 = 9123;

/// Classification of probe/connection failures for Elgato devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeErrorKind {
    Unreachable,
    LightRefused,
    NotALight,
    MacMismatch,
}

/// Static device metadata returned by `GET /elgato/accessory-info`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightInfo {
    pub id: String,
    pub product_name: String,
    pub display_name: String,
    pub firmware_version: Option<String>,
    pub hardware_board_type: Option<u32>,
}

/// Current operational state of a Key Light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightState {
    pub on: bool,
    pub brightness: u8,
    pub temperature: u16,
}

impl Default for LightState {
    fn default() -> Self {
        Self {
            on: false,
            brightness: MAX_BRIGHTNESS,
            temperature: MIN_TEMPERATURE_MIRED,
        }
    }
}

impl LightState {
    /// Return a copy with brightness (`1..=100`) and temperature (`143..=344`) clamped.
    pub fn clamped(self) -> Self {
        Self {
            on: self.on,
            brightness: clamp_brightness(self.brightness as i32),
            temperature: clamp_temperature(self.temperature as i32),
        }
    }

    /// Kelvin representation of the clamped mired temperature.
    pub fn kelvin(self) -> u32 {
        mired_to_kelvin(self.temperature)
    }
}

/// Partial update to a light's state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightPatch {
    pub on: Option<bool>,
    pub brightness: Option<u8>,
    pub temperature: Option<u16>,
}

impl LightPatch {
    /// Merge another patch on top of `self` (`other`'s `Some` fields win).
    pub fn merge(&mut self, other: LightPatch) {
        if other.on.is_some() {
            self.on = other.on;
        }
        if other.brightness.is_some() {
            self.brightness = other.brightness;
        }
        if other.temperature.is_some() {
            self.temperature = other.temperature;
        }
    }

    /// Returns `true` if no fields are set.
    pub fn is_empty(&self) -> bool {
        self.on.is_none() && self.brightness.is_none() && self.temperature.is_none()
    }
}

/// UI-facing snapshot of a single light.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightSnapshot {
    pub id: String,
    pub display_name: String,
    pub original_name: String,
    pub custom_label: Option<String>,
    pub ip: String,
    pub port: u16,
    pub online: bool,
    pub is_manual: bool,
    pub is_discovered: bool,
    pub dimmed: bool,
    pub on: bool,
    pub brightness: u8,
    pub temperature: u16,
    pub kelvin: u32,
    pub error_kind: Option<ProbeErrorKind>,
    pub error_message: Option<String>,
}

/// Normalize a MAC address or serial number into a canonical uppercase ID without `:` or `-`.
pub fn normalize_device_id(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| *c != ':' && *c != '-' && !c.is_whitespace())
        .collect::<String>()
        .to_uppercase();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Generate a placeholder ID from an IPv4 address when MAC/serial cannot be resolved yet.
pub fn fallback_ip_id(ip: &str) -> String {
    format!("IP_{}", ip.trim().replace('.', "_"))
}

/// Returns `true` if `id` is an `IP_*` placeholder.
pub fn is_placeholder_id(id: &str) -> bool {
    id.starts_with("IP_")
}

/// Format the default display name: use trimmed `displayName` if non-empty, else `"{productName} {id[-4:]}"`.
pub fn format_default_display_name(
    product_name: &str,
    id: &str,
    display_name: Option<&str>,
) -> String {
    if let Some(dn) = display_name.map(str::trim).filter(|s| !s.is_empty()) {
        return dn.to_string();
    }
    let suffix: String = id
        .chars()
        .rev()
        .take(4)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let prod = product_name.trim();
    if suffix.is_empty() {
        prod.to_string()
    } else {
        format!("{prod} {suffix}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_ids_and_formats_display_names() {
        assert_eq!(
            normalize_device_id("aa:bb:cc:dd:ee:ff"),
            Some("AABBCCDDEEFF".to_string())
        );
        assert_eq!(
            normalize_device_id("  el-1234-ab "),
            Some("EL1234AB".to_string())
        );
        assert_eq!(normalize_device_id(" : - "), None);

        assert_eq!(fallback_ip_id("192.168.1.50"), "IP_192_168_1_50");
        assert!(is_placeholder_id("IP_192_168_1_50"));
        assert!(!is_placeholder_id("AABBCCDDEEFF"));

        assert_eq!(
            format_default_display_name("Elgato Key Light", "AABBCCDDEEFF", Some("Desk Left")),
            "Desk Left"
        );
        assert_eq!(
            format_default_display_name("Elgato Key Light", "AABBCCDDEEFF", Some("   ")),
            "Elgato Key Light EEFF"
        );
        assert_eq!(
            format_default_display_name("Elgato Key Light Air", "AB", None),
            "Elgato Key Light Air AB"
        );
    }
}
