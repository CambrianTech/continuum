pub(super) fn feed_the_device() -> Result<(), super::RaiseRefusal> {
    // SAFETY: sets only the calling thread's own QoS class.
    match unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0)
    } {
        0 => Ok(()),
        error => Err(super::RaiseRefusal::Refused(
            std::io::Error::from_raw_os_error(error),
        )),
    }
}
