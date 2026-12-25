use std::collections::BTreeMap;
use std::ffi::CStr;
use std::ptr;

use libc::{AF_LINK, IFF_LOOPBACK, IFF_POINTOPOINT, if_data, ifaddrs};

use crate::performance::{InterfaceCounters, NetworkCounters};

#[expect(unsafe_code, reason = "getifaddrs returns a C linked list that is read once and then freed")]
pub fn network_counters() -> Option<NetworkCounters> {
    let mut list: *mut ifaddrs = ptr::null_mut();
    if unsafe { libc::getifaddrs(&raw mut list) } != 0 {
        return None;
    }
    let mut interfaces = BTreeMap::new();
    let mut cursor = list;
    while let Some(entry) = unsafe { cursor.as_ref() } {
        if let Some((name, counters)) = unsafe { link_counters(entry) } {
            interfaces.insert(name, counters);
        }
        cursor = entry.ifa_next;
    }
    unsafe { libc::freeifaddrs(list) };
    Some(NetworkCounters { interfaces })
}

#[expect(unsafe_code, reason = "dereferences the address, name and data pointers of a getifaddrs entry")]
unsafe fn link_counters(entry: &ifaddrs) -> Option<(String, InterfaceCounters)> {
    let address = unsafe { entry.ifa_addr.as_ref() }?;
    let is_link = i32::from(address.sa_family) == AF_LINK;
    // External: utun VPN interfaces are point-to-point and carry the same traffic as the physical interface.
    let excluded_flags = u32::try_from(IFF_LOOPBACK | IFF_POINTOPOINT).ok()?;
    if !is_link || entry.ifa_flags & excluded_flags != 0 {
        return None;
    }
    let data = unsafe { entry.ifa_data.cast::<if_data>().as_ref() }?;
    let name = unsafe { CStr::from_ptr(entry.ifa_name) }.to_string_lossy().into_owned();
    Some((name, InterfaceCounters { received: data.ifi_ibytes, sent: data.ifi_obytes }))
}
