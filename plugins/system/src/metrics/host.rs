use std::mem::MaybeUninit;

use libc::{
    _SC_PAGESIZE, HOST_CPU_LOAD_INFO, HOST_CPU_LOAD_INFO_COUNT, HOST_VM_INFO64, HOST_VM_INFO64_COUNT, KERN_SUCCESS,
    host_cpu_load_info, mach_port_t, vm_statistics64,
};
use mach2::mach_init::mach_host_self;
use mach2::mach_port::mach_port_deallocate;
use mach2::traps::mach_task_self;
use objc2_foundation::NSProcessInfo;

use crate::performance::{CpuTicks, MemoryUsage};

struct HostPort(mach_port_t);

impl HostPort {
    #[expect(unsafe_code, reason = "mach_host_self returns a send right that Drop gives back")]
    fn current() -> Self {
        Self(unsafe { mach_host_self() })
    }
}

impl Drop for HostPort {
    #[expect(unsafe_code, reason = "deallocates the send right taken in HostPort::current")]
    fn drop(&mut self) {
        let released = unsafe { mach_port_deallocate(mach_task_self(), self.0) };
        debug_assert_eq!(released, KERN_SUCCESS);
    }
}

#[expect(unsafe_code, reason = "host_statistics fills the host_cpu_load_info passed by pointer")]
pub fn cpu_ticks() -> Option<CpuTicks> {
    let host = HostPort::current();
    let mut info = MaybeUninit::<host_cpu_load_info>::zeroed();
    let mut count = HOST_CPU_LOAD_INFO_COUNT;
    let result = unsafe { libc::host_statistics(host.0, HOST_CPU_LOAD_INFO, info.as_mut_ptr().cast(), &raw mut count) };
    if result != KERN_SUCCESS {
        return None;
    }
    let [user, system, idle, nice] = unsafe { info.assume_init() }.cpu_ticks.map(u64::from);
    Some(CpuTicks { user, system, idle, nice })
}

#[expect(unsafe_code, reason = "host_statistics64 fills the vm_statistics64 passed by pointer")]
pub fn memory_usage() -> Option<MemoryUsage> {
    let host = HostPort::current();
    let mut statistics = MaybeUninit::<vm_statistics64>::zeroed();
    let mut count = HOST_VM_INFO64_COUNT;
    let result =
        unsafe { libc::host_statistics64(host.0, HOST_VM_INFO64, statistics.as_mut_ptr().cast(), &raw mut count) };
    if result != KERN_SUCCESS {
        return None;
    }
    let statistics = unsafe { statistics.assume_init() };
    let page_size = u64::try_from(unsafe { libc::sysconf(_SC_PAGESIZE) }).ok()?;
    Some(MemoryUsage {
        used: used_pages(&statistics) * page_size,
        total: NSProcessInfo::processInfo().physicalMemory(),
    })
}

// External: Activity Monitor's "Memory Used" is app memory (internal minus purgeable) + wired + compressed.
fn used_pages(statistics: &vm_statistics64) -> u64 {
    let app_pages = statistics.internal_page_count.saturating_sub(statistics.purgeable_count);
    u64::from(app_pages) + u64::from(statistics.wire_count) + u64::from(statistics.compressor_page_count)
}
