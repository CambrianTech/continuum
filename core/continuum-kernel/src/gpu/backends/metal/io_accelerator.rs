//! The GPU's own busy share on Apple silicon, read from the IOKit registry: the first
//! `IOAccelerator` service's `PerformanceStatistics` dictionary, key `Device Utilization %`
//! (the number `ioreg -c IOAccelerator` prints; no root, no IOReport subscription).
//!
//! Joel, 2026-10-31: "Success is completed allocated and active gpu." The Metal backend
//! reported no utilization at all (`utilization: None`), so the core could not see the
//! number the node is judged by. Read by `MetalProbe::sample` on its existing tick: a
//! registry property read, no process spawned.
//!
//! Every miss is `None` (no service, no dictionary, no key, not a number): the monitor
//! keeps its last measured value, it never substitutes.

use std::ffi::{c_char, c_void, CString};

type CFTypeRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type IoObject = u32;

const KCF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const KCF_NUMBER_SINT64_TYPE: i64 = 4;
/// `kIOMainPortDefault`: the default main port is the null port.
const KIO_MAIN_PORT_DEFAULT: u32 = 0;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCString(alloc: CFAllocatorRef, c_str: *const c_char, encoding: u32) -> CFStringRef;
    fn CFDictionaryGetValue(dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
    fn CFNumberGetValue(number: CFNumberRef, the_type: i64, value_ptr: *mut c_void) -> u8;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IORegistryEntryIDMatching(entry_id: u64) -> CFDictionaryRef;
    fn IOServiceGetMatchingService(main_port: u32, matching: CFDictionaryRef) -> IoObject;
    fn IORegistryEntryCreateCFProperty(entry: IoObject, key: CFStringRef, allocator: CFAllocatorRef, options: u32) -> CFTypeRef;
    fn IOObjectRelease(object: IoObject) -> i32;
}

/// A CF object this file created, released on drop.
struct Owned(CFTypeRef);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is a non-null CF object returned by a CF `Create` call above,
            // owned by this guard alone and released exactly once.
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_string(text: &str) -> Option<Owned> {
    let c_text = CString::new(text).ok()?;
    // SAFETY: `c_text` is a valid NUL-terminated string for the duration of the call; a null
    // allocator is `kCFAllocatorDefault`.
    let string = unsafe { CFStringCreateWithCString(std::ptr::null(), c_text.as_ptr(), KCF_STRING_ENCODING_UTF8) };
    (!string.is_null()).then_some(Owned(string))
}

/// What one GPU's accelerator reports of itself now. Every field is `None` when the registry does not
/// say: the monitor keeps its last measured value, it never substitutes.
pub(super) struct Accelerator {
    /// Its busy share, 0.0..=1.0.
    pub utilization: Option<f32>,
    /// Its own VRAM not held by anyone (`vramFreeBytes`, published by a discrete GPU's driver, AMD's
    /// included): device-wide, so the compositor's and every other process's buffers are already out of
    /// it. A unified GPU publishes none; its free memory is the system's.
    pub vram_free_bytes: Option<u64>,
}

impl Accelerator {
    /// The accelerator of the Metal device registered as `registry_id` (`MTLDevice.registryID`): this
    /// device's own service, never the first one listed, which on a Mac with two GPUs is the other GPU.
    pub(super) fn of(registry_id: u64) -> Self {
        // SAFETY: `IORegistryEntryIDMatching` returns a +1 dictionary that `IOServiceGetMatchingService`
        // consumes (releases) whatever it returns.
        let service = unsafe { IOServiceGetMatchingService(KIO_MAIN_PORT_DEFAULT, IORegistryEntryIDMatching(registry_id)) };
        if service == 0 {
            return Self { utilization: None, vram_free_bytes: None };
        }
        let stats = performance_statistics(service);
        // SAFETY: `service` is a non-zero io_object_t returned above, released once here.
        unsafe { IOObjectRelease(service) };
        let number = |key: &str| stats.as_ref().and_then(|stats| number_in(stats, key));
        Self {
            // A share outside 0..=100 is not a reading: it is no reading, never clamped into one.
            utilization: number("Device Utilization %").filter(|percent| (0..=100).contains(percent)).map(|percent| percent as f32 / 100.0),
            vram_free_bytes: number("vramFreeBytes").and_then(|bytes| u64::try_from(bytes).ok()),
        }
    }
}

/// The service's `PerformanceStatistics` dictionary, owned.
fn performance_statistics(service: IoObject) -> Option<Owned> {
    let stats_key = cf_string("PerformanceStatistics")?;
    // SAFETY: `service` is a live io_object_t; the key is a live CFString; the result is a +1
    // CF object (or null) owned by the guard below.
    let stats = Owned(unsafe { IORegistryEntryCreateCFProperty(service, stats_key.0, std::ptr::null(), 0) });
    // SAFETY: `CFGetTypeID` reads the type of a live CF object; checked non-null first.
    (!stats.0.is_null() && unsafe { CFGetTypeID(stats.0) == CFDictionaryGetTypeID() }).then_some(stats)
}

/// One number in a statistics dictionary.
fn number_in(stats: &Owned, key: &str) -> Option<i64> {
    let key = cf_string(key)?;
    // SAFETY: `stats` is a live CFDictionary (type checked when made); the returned value is
    // borrowed from it (Get rule), valid while `stats` lives, and never released here.
    let value = unsafe { CFDictionaryGetValue(stats.0, key.0) };
    // SAFETY: as above, `value` is checked non-null before its type is read.
    if value.is_null() || unsafe { CFGetTypeID(value) != CFNumberGetTypeID() } {
        return None;
    }
    let mut number: i64 = 0;
    // SAFETY: `value` is a live CFNumber; `number` is a valid i64 out-pointer for SInt64.
    let converted = unsafe { CFNumberGetValue(value, KCF_NUMBER_SINT64_TYPE, (&mut number as *mut i64).cast()) };
    (converted != 0).then_some(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the registry read wired to a wrong key, type, ownership rule or device (a
    // `None` where `ioreg -c IOAccelerator` prints `Device Utilization %` for this Metal device, or a
    // value outside 0..=1), and a unified GPU read as if it had its own VRAM. Read twice, so a release
    // done twice or not at all shows as a crash or a leak-checker failure on the second read.
    #[test]
    fn this_devices_accelerator_reports_its_busy_share_and_vram_only_when_discrete() {
        let Some(device) = metal::Device::system_default() else { panic!("a Mac running this test has a Metal device") };
        for _ in 0..2 {
            let accelerator = Accelerator::of(device.registry_id());
            let Some(share) = accelerator.utilization else { panic!("{}'s accelerator publishes Device Utilization %", device.name()) };
            assert!((0.0..=1.0).contains(&share), "{share}");
            if device.has_unified_memory() {
                assert_eq!(accelerator.vram_free_bytes, None, "a unified GPU has no VRAM of its own");
            }
        }
    }
}
