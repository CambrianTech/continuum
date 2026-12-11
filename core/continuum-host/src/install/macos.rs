//! macOS: root detection via geteuid().

#[link(name = "c")]
extern "C" {
    fn geteuid() -> u32;
}

pub fn is_elevated() -> bool {
    unsafe { geteuid() == 0 }
}
