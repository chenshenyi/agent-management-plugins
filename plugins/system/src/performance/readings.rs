//! 各項讀值。

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTicks {
    pub user: u64,
    pub system: u64,
    pub idle: u64,
    pub nice: u64,
}

impl CpuTicks {
    pub fn usage_since(&self, previous: &Self) -> Option<f64> {
        let busy = self.busy()?.checked_sub(previous.busy()?)?;
        let idle = self.idle.checked_sub(previous.idle)?;
        share(busy, busy.checked_add(idle)?)
    }

    fn busy(&self) -> Option<u64> {
        self.user.checked_add(self.system)?.checked_add(self.nice)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskUsage {
    pub available: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryState {
    Charging,
    Charged,
    OnPowerNotCharging,
    Discharging,
}

impl BatteryState {
    pub const fn new(is_charging: bool, is_fully_charged: bool, is_external_connected: bool) -> Self {
        match (is_charging, is_fully_charged, is_external_connected) {
            (true, _, _) => Self::Charging,
            (false, true, true) => Self::Charged,
            (false, false, true) => Self::OnPowerNotCharging,
            (false, _, false) => Self::Discharging,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BatteryLevel {
    pub fraction: f64,
    pub state: BatteryState,
}

impl BatteryLevel {
    pub fn from_capacity(current: i32, max: i32, state: BatteryState) -> Option<Self> {
        (max > 0).then(|| Self { fraction: (f64::from(current) / f64::from(max)).clamp(0.0, 1.0), state })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnergyStatus {
    pub battery: Option<BatteryLevel>,
    pub system_power_watts: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryUsage {
    pub used: u64,
    pub total: u64,
}

impl MemoryUsage {
    pub fn fraction(&self) -> Option<f64> {
        share(self.used.min(self.total), self.total)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransferRate {
    pub incoming_per_second: f64,
    pub outgoing_per_second: f64,
}

impl TransferRate {
    fn over(incoming: u64, outgoing: u64, seconds: f64) -> Option<Self> {
        (seconds > 0.0).then(|| Self {
            incoming_per_second: approximate(incoming) / seconds,
            outgoing_per_second: approximate(outgoing) / seconds,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferCounters {
    pub incoming: u64,
    pub outgoing: u64,
}

impl TransferCounters {
    pub fn rate_since(&self, previous: &Self, seconds: f64) -> Option<TransferRate> {
        let incoming = self.incoming.checked_sub(previous.incoming)?;
        let outgoing = self.outgoing.checked_sub(previous.outgoing)?;
        TransferRate::over(incoming, outgoing, seconds)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterfaceCounters {
    pub received: u32,
    pub sent: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetworkCounters {
    pub interfaces: BTreeMap<String, InterfaceCounters>,
}

impl NetworkCounters {
    pub fn rate_since(&self, previous: &Self, seconds: f64) -> Option<TransferRate> {
        let (received, sent) = self
            .interfaces
            .iter()
            .filter_map(|(name, current)| previous.interfaces.get(name).map(|before| (current, before)))
            // External: if_data byte counters are 32-bit and wrap around at 4 GB.
            .fold((0_u64, 0_u64), |(received, sent), (current, before)| {
                (
                    received.saturating_add(u64::from(current.received.wrapping_sub(before.received))),
                    sent.saturating_add(u64::from(current.sent.wrapping_sub(before.sent))),
                )
            });
        TransferRate::over(received, sent, seconds)
    }
}

#[expect(clippy::cast_precision_loss, clippy::as_conversions, reason = "metrics are displayed rounded")]
pub const fn approximate(value: u64) -> f64 {
    value as f64
}

fn share(part: u64, whole: u64) -> Option<f64> {
    (whole > 0).then(|| approximate(part) / approximate(whole))
}
