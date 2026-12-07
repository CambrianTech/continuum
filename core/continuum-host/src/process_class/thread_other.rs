pub(super) fn feed_the_device() -> Result<(), super::RaiseRefusal> {
    Err(super::RaiseRefusal::NeedsPrivilege)
}
