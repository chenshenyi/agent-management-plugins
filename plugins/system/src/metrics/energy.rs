use std::ffi::CStr;

use crate::performance::{BatteryLevel, BatteryState, EnergyStatus};

use super::registry::RegistryEntry;

const BATTERY_SERVICE: &CStr = c"AppleSmartBattery";
const CURRENT_CAPACITY: &str = "CurrentCapacity";
const MAX_CAPACITY: &str = "MaxCapacity";
const IS_CHARGING: &str = "IsCharging";
const IS_FULLY_CHARGED: &str = "FullyCharged";
const IS_EXTERNAL_CONNECTED: &str = "ExternalConnected";
const POWER_TELEMETRY: &str = "PowerTelemetryData";
const SYSTEM_LOAD_MILLIWATTS: &str = "SystemLoad";
const MILLIWATTS_PER_WATT: f64 = 1000.0;

pub fn energy_status() -> Option<EnergyStatus> {
    let Some(battery) = RegistryEntry::matching(BATTERY_SERVICE) else {
        return Some(EnergyStatus { battery: None, system_power_watts: None });
    };
    let properties = battery.properties()?;
    let flag = |key| properties.boolean(key).unwrap_or_default();
    let state = BatteryState::new(flag(IS_CHARGING), flag(IS_FULLY_CHARGED), flag(IS_EXTERNAL_CONNECTED));
    let capacity = |key| properties.integer(key).and_then(|value| i32::try_from(value).ok());
    let level = capacity(CURRENT_CAPACITY)
        .zip(capacity(MAX_CAPACITY))
        .and_then(|(current, max)| BatteryLevel::from_capacity(current, max, state));
    let watts = properties
        .dictionary(POWER_TELEMETRY)
        .and_then(|telemetry| telemetry.integer(SYSTEM_LOAD_MILLIWATTS))
        .and_then(|milliwatts| i32::try_from(milliwatts).ok())
        .map(|milliwatts| f64::from(milliwatts) / MILLIWATTS_PER_WATT);
    Some(EnergyStatus { battery: level, system_power_watts: watts })
}
