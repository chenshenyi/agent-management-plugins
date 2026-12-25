//! 系統讀值（Mach、IOKit、Foundation），移植自作者的選單列工具 Barrr。

mod disk;
mod energy;
mod host;
mod network;
mod registry;

use crate::performance::Sample;

/// 讀一次；讀不到的項目是 `None`。磁碟容量要問系統一下，不在 UI 執行緒呼叫
pub fn read() -> Sample {
    Sample {
        cpu_ticks: host::cpu_ticks(),
        memory: host::memory_usage(),
        energy: energy::energy_status(),
        disk: disk::disk_usage(),
        disk_transfer: disk::disk_transfer(),
        network: network::network_counters(),
    }
}
