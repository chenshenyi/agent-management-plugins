use std::ffi::CStr;

use objc2_foundation::{
    NSArray, NSNumber, NSString, NSURL, NSURLVolumeAvailableCapacityForImportantUsageKey,
    NSURLVolumeAvailableCapacityKey, NSURLVolumeTotalCapacityKey,
};

use crate::performance::{DiskUsage, TransferCounters};

use super::registry::RegistryEntry;

const BOOT_VOLUME: &str = "/";
const DRIVER_CLASS: &CStr = c"IOBlockStorageDriver";
const STATISTICS: &str = "Statistics";
const BYTES_READ: &str = "Bytes (Read)";
const BYTES_WRITTEN: &str = "Bytes (Write)";

pub fn disk_usage() -> Option<DiskUsage> {
    // 沒同意 `read:storage` 時讀到 0，改用不含「系統可以清掉的」那個數字（比 Finder 顯示的小）
    let available = volume_capacity(volume_available_key())
        .filter(|&bytes| bytes > 0)
        .or_else(|| volume_capacity(volume_free_key()))?;
    let total = volume_capacity(volume_total_key())?;
    Some(DiskUsage { available, total })
}

pub fn disk_transfer() -> Option<TransferCounters> {
    let drivers = RegistryEntry::all_matching(DRIVER_CLASS)?;
    let (incoming, outgoing) = drivers
        .iter()
        .filter_map(|driver| driver.properties()?.dictionary(STATISTICS))
        .map(|statistics| (counter(&statistics, BYTES_READ), counter(&statistics, BYTES_WRITTEN)))
        .fold((0_u64, 0_u64), |(read, written), (more_read, more_written)| {
            (read.saturating_add(more_read), written.saturating_add(more_written))
        });
    Some(TransferCounters { incoming, outgoing })
}

fn counter(statistics: &super::registry::Properties, key: &str) -> u64 {
    statistics.integer(key).and_then(|value| u64::try_from(value).ok()).unwrap_or_default()
}

fn volume_capacity(key: &NSString) -> Option<u64> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(BOOT_VOLUME));
    let values = url.resourceValuesForKeys_error(&NSArray::from_slice(&[key])).ok()?;
    let number = values.objectForKey(key)?.downcast::<NSNumber>().ok()?;
    u64::try_from(number.longLongValue()).ok()
}

#[expect(unsafe_code, reason = "reads an immutable Foundation string constant")]
fn volume_available_key() -> &'static NSString {
    unsafe { NSURLVolumeAvailableCapacityForImportantUsageKey }
}

#[expect(unsafe_code, reason = "reads an immutable Foundation string constant")]
fn volume_free_key() -> &'static NSString {
    unsafe { NSURLVolumeAvailableCapacityKey }
}

#[expect(unsafe_code, reason = "reads an immutable Foundation string constant")]
fn volume_total_key() -> &'static NSString {
    unsafe { NSURLVolumeTotalCapacityKey }
}
