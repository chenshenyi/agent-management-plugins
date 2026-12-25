//! 系統效能的資料、兩次讀值之間的換算與顯示用的文字，移植自作者的選單列工具 Barrr。

mod readings;
mod text;

use std::time::Instant;

pub use readings::{
    BatteryLevel, BatteryState, CpuTicks, DiskUsage, EnergyStatus, InterfaceCounters, MemoryUsage, NetworkCounters,
    TransferCounters, TransferRate,
};
pub use text::{lines, percent};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sample {
    pub cpu_ticks: Option<CpuTicks>,
    pub memory: Option<MemoryUsage>,
    pub energy: Option<EnergyStatus>,
    pub disk: Option<DiskUsage>,
    pub disk_transfer: Option<TransferCounters>,
    pub network: Option<NetworkCounters>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Snapshot {
    /// 0～1
    pub cpu_usage: Option<f64>,
    pub memory: Option<MemoryUsage>,
    pub energy: Option<EnergyStatus>,
    pub disk: Option<DiskUsage>,
    pub disk_rate: Option<TransferRate>,
    pub network_rate: Option<TransferRate>,
}

/// CPU 與傳輸速率要跟上一次讀值相比，第一次沒有
#[derive(Debug, Clone, Default)]
pub struct Sampler {
    previous: Option<(Sample, Instant)>,
}

impl Sampler {
    pub fn record(&mut self, sample: Sample, at: Instant) -> Snapshot {
        let before = self.previous.as_ref().map(|(one, then)| (one, at.saturating_duration_since(*then)));
        let snapshot = Snapshot {
            cpu_usage: before
                .and_then(|(one, _)| one.cpu_ticks)
                .zip(sample.cpu_ticks)
                .and_then(|(old, new)| new.usage_since(&old)),
            memory: sample.memory,
            energy: sample.energy,
            disk: sample.disk,
            disk_rate: before
                .and_then(|(one, gap)| sample.disk_transfer?.rate_since(&one.disk_transfer?, gap.as_secs_f64())),
            network_rate: before
                .and_then(|(one, gap)| sample.network.as_ref()?.rate_since(one.network.as_ref()?, gap.as_secs_f64())),
        };
        self.previous = Some((sample, at));
        snapshot
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    use super::{CpuTicks, InterfaceCounters, NetworkCounters, Sample, Sampler};

    #[test]
    fn rates_need_two_samples_and_network_counters_may_wrap() {
        let sample = |busy, idle, received| Sample {
            cpu_ticks: Some(CpuTicks { user: busy, system: 0, idle, nice: 0 }),
            network: Some(NetworkCounters {
                interfaces: BTreeMap::from([("en0".to_owned(), InterfaceCounters { received, sent: 0 })]),
            }),
            ..Sample::default()
        };
        let mut sampler = Sampler::default();
        let start = Instant::now();
        assert_eq!(sampler.record(sample(10, 10, u32::MAX), start).cpu_usage, None);
        let second = sampler.record(sample(40, 80, 9), start + Duration::from_secs(2));
        assert_eq!(second.cpu_usage, Some(0.3));
        assert!(second.network_rate.is_some_and(|rate| (rate.incoming_per_second - 5.0).abs() < 1e-9));
    }
}
