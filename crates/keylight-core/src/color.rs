/// Minimum Elgato Key Light brightness percentage.
pub const MIN_BRIGHTNESS: u8 = 1;
/// Maximum Elgato Key Light brightness percentage.
pub const MAX_BRIGHTNESS: u8 = 100;
/// Minimum Elgato Key Light color temperature in mireds (~7000K).
pub const MIN_TEMPERATURE_MIRED: u16 = 143;
/// Maximum Elgato Key Light color temperature in mireds (~2900K).
pub const MAX_TEMPERATURE_MIRED: u16 = 344;

/// Clamp a brightness integer to the valid Elgato range `1..=100`.
pub fn clamp_brightness(value: i32) -> u8 {
    value.clamp(MIN_BRIGHTNESS as i32, MAX_BRIGHTNESS as i32) as u8
}

/// Clamp a mired temperature integer to the valid Elgato range `143..=344`.
pub fn clamp_temperature(value: i32) -> u16 {
    value.clamp(MIN_TEMPERATURE_MIRED as i32, MAX_TEMPERATURE_MIRED as i32) as u16
}

/// Convert mireds (`143..=344`) to Kelvin (`~7000K..2900K`).
pub fn mired_to_kelvin(mired: u16) -> u32 {
    let clamped = clamp_temperature(mired as i32) as f64;
    ((-4100.0 * clamped) / 201.0 + 1_993_300.0 / 201.0).round() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_brightness_and_temperature() {
        assert_eq!(clamp_brightness(-10), 1);
        assert_eq!(clamp_brightness(0), 1);
        assert_eq!(clamp_brightness(42), 42);
        assert_eq!(clamp_brightness(101), 100);

        assert_eq!(clamp_temperature(0), 143);
        assert_eq!(clamp_temperature(143), 143);
        assert_eq!(clamp_temperature(240), 240);
        assert_eq!(clamp_temperature(999), 344);
    }

    #[test]
    fn converts_mired_to_kelvin_accurately() {
        assert_eq!(mired_to_kelvin(143), 7000);
        assert_eq!(mired_to_kelvin(344), 2900);
        // Out-of-range inputs are clamped before conversion.
        assert_eq!(mired_to_kelvin(100), 7000);
        assert_eq!(mired_to_kelvin(500), 2900);
        assert_eq!(mired_to_kelvin(200), 5837);
    }
}
