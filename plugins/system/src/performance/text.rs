//! 效能面板的文字。

use am_plugin_sdk::Request;

use super::readings::approximate;
use super::{BatteryState, Snapshot};

const UNAVAILABLE: &str = "–";
const UNITS: [(&str, usize); 5] = [("KB", 0), ("MB", 1), ("GB", 2), ("TB", 2), ("PB", 2)];

pub fn percent(fraction: Option<f64>) -> String {
    fraction.map_or_else(|| UNAVAILABLE.to_owned(), |fraction| format!("{:.0}%", fraction * 100.0))
}

/// 翻好再把 `{名稱}` 換成值
fn fill(request: &Request, source: &str, values: &[(&str, String)]) -> String {
    values.iter().fold(request.tr(source), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
}

/// 記憶體用 1024 進位，磁碟與傳輸用 1000 進位（跟「活動監視器」、Finder 一樣）
fn size(request: &Request, bytes: f64, base: f64) -> String {
    if bytes < base {
        return fill(request, "{bytes} bytes", &[("bytes", format!("{bytes:.0}"))]);
    }
    let mut value = bytes / base;
    let mut units = UNITS.iter();
    let mut unit = units.next();
    while value >= base && units.len() > 0 {
        value /= base;
        unit = units.next();
    }
    let (name, decimals) = unit.copied().unwrap_or(("PB", 2));
    let number = format!("{value:.decimals$}");
    let number = if number.contains('.') { number.trim_end_matches('0').trim_end_matches('.') } else { &number };
    format!("{number} {name}")
}

/// 面板的每一行；沒有電池的電腦不列電池與耗電
pub fn lines(request: &Request, snapshot: &Snapshot) -> Vec<String> {
    let bytes = |value: Option<u64>, base: f64| {
        value.map_or_else(|| UNAVAILABLE.to_owned(), |value| size(request, approximate(value), base))
    };
    let rate = |value: Option<f64>| {
        value.map_or_else(|| UNAVAILABLE.to_owned(), |value| size(request, value.max(0.0).round(), 1000.0))
    };
    let (memory, disk) = (snapshot.memory, snapshot.disk);
    let mut lines = vec![
        fill(request, "CPU: {percent}", &[("percent", percent(snapshot.cpu_usage))]),
        fill(
            request,
            "Memory: {bytes} / {total} ({percent})",
            &[
                ("bytes", bytes(memory.map(|one| one.used), 1024.0)),
                ("total", bytes(memory.map(|one| one.total), 1024.0)),
                ("percent", percent(memory.and_then(|one| one.fraction()))),
            ],
        ),
        fill(
            request,
            "Disk: {free} free of {total}",
            &[
                ("free", bytes(disk.map(|one| one.available), 1000.0)),
                ("total", bytes(disk.map(|one| one.total), 1000.0)),
            ],
        ),
        fill(
            request,
            "Disk I/O: read {read}/s · write {write}/s",
            &[
                ("read", rate(snapshot.disk_rate.map(|one| one.incoming_per_second))),
                ("write", rate(snapshot.disk_rate.map(|one| one.outgoing_per_second))),
            ],
        ),
        fill(
            request,
            "Network: ↓ {down}/s  ↑ {up}/s",
            &[
                ("down", rate(snapshot.network_rate.map(|one| one.incoming_per_second))),
                ("up", rate(snapshot.network_rate.map(|one| one.outgoing_per_second))),
            ],
        ),
    ];
    if let Some(battery) = snapshot.energy.and_then(|one| one.battery) {
        let state = request.tr(match battery.state {
            BatteryState::Charging => "charging",
            BatteryState::Charged => "charged",
            BatteryState::OnPowerNotCharging => "plugged in, not charging",
            BatteryState::Discharging => "on battery",
        });
        let values = [("percent", percent(Some(battery.fraction))), ("state", state)];
        lines.push(fill(request, "Battery: {percent} ({state})", &values));
    }
    if let Some(watts) = snapshot.energy.and_then(|one| one.system_power_watts) {
        lines.push(fill(request, "Power draw: {watts} W", &[("watts", format!("{watts:.1}"))]));
    }
    lines
}

#[cfg(test)]
mod tests {
    use am_plugin_sdk::Request;

    use super::size;

    #[test]
    fn sizes_use_the_largest_fitting_unit() {
        let request = Request::default();
        for (bytes, base, text) in [
            (512.0, 1000.0, "512 bytes"),
            (1500.0, 1000.0, "2 KB"),
            (1_250_000.0, 1000.0, "1.2 MB"),
            (17_179_869_184.0, 1024.0, "16 GB"),
        ] {
            assert_eq!(size(&request, bytes, base), text, "{bytes}");
        }
    }
}
