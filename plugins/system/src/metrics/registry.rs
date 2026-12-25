use std::ffi::CStr;
use std::iter;
use std::ptr;

use objc2_core_foundation::{CFBoolean, CFDictionary, CFMutableDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_io_kit::{
    IOIteratorNext, IOObjectRelease, IORegistryEntryCreateCFProperties, IOServiceGetMatchingService,
    IOServiceGetMatchingServices, IOServiceMatching, io_object_t, kIOMainPortDefault,
};

const NO_OBJECT: io_object_t = 0;
const NO_OPTIONS: u32 = 0;

pub struct RegistryEntry(io_object_t);

impl Drop for RegistryEntry {
    fn drop(&mut self) {
        let released = IOObjectRelease(self.0);
        debug_assert_eq!(released, libc::KERN_SUCCESS);
    }
}

pub struct Properties(CFRetained<CFDictionary<CFString, CFType>>);

impl RegistryEntry {
    #[expect(unsafe_code, reason = "IOServiceMatching reads the C string and IOServiceGetMatchingService consumes it")]
    pub fn matching(class: &CStr) -> Option<Self> {
        let matching = unsafe { IOServiceMatching(class.as_ptr()) }?;
        let service =
            unsafe { IOServiceGetMatchingService(kIOMainPortDefault, Some(CFRetained::cast_unchecked(matching))) };
        (service != NO_OBJECT).then_some(Self(service))
    }

    #[expect(unsafe_code, reason = "IOServiceGetMatchingServices writes the iterator through a pointer")]
    pub fn all_matching(class: &CStr) -> Option<Vec<Self>> {
        let matching = unsafe { IOServiceMatching(class.as_ptr()) }?;
        let mut iterator = NO_OBJECT;
        let result = unsafe {
            IOServiceGetMatchingServices(
                kIOMainPortDefault,
                Some(CFRetained::cast_unchecked(matching)),
                &raw mut iterator,
            )
        };
        if result != libc::KERN_SUCCESS {
            return None;
        }
        let iterator = Self(iterator);
        Some(iter::from_fn(|| Some(IOIteratorNext(iterator.0)).filter(|entry| *entry != NO_OBJECT).map(Self)).collect())
    }

    #[expect(unsafe_code, reason = "IORegistryEntryCreateCFProperties returns a retained dictionary through a pointer")]
    pub fn properties(&self) -> Option<Properties> {
        let mut dictionary: *mut CFMutableDictionary = ptr::null_mut();
        let result = unsafe { IORegistryEntryCreateCFProperties(self.0, &raw mut dictionary, None, NO_OPTIONS) };
        if result != libc::KERN_SUCCESS {
            return None;
        }
        let dictionary = unsafe { CFRetained::from_raw(ptr::NonNull::new(dictionary)?) };
        Some(Properties(unsafe { CFRetained::cast_unchecked(dictionary) }))
    }
}

impl Properties {
    fn value(&self, key: &str) -> Option<CFRetained<CFType>> {
        self.0.get(&CFString::from_str(key))
    }

    pub fn integer(&self, key: &str) -> Option<i64> {
        self.value(key)?.downcast_ref::<CFNumber>()?.as_i64()
    }

    pub fn boolean(&self, key: &str) -> Option<bool> {
        Some(self.value(key)?.downcast_ref::<CFBoolean>()?.as_bool())
    }

    #[expect(unsafe_code, reason = "nested IORegistry property dictionaries are keyed by CFString")]
    pub fn dictionary(&self, key: &str) -> Option<Self> {
        let value = self.value(key)?.downcast::<CFDictionary>().ok()?;
        Some(Self(unsafe { CFRetained::cast_unchecked(value) }))
    }
}
