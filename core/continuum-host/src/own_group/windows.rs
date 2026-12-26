use super::GroupEnd;

pub(super) fn own_group(_command: &mut std::process::Command) {}

pub(super) fn kill_group(child: &mut std::process::Child) -> std::io::Result<GroupEnd> {
    child.kill().map(|()| GroupEnd::Killed)
}

pub(super) fn stop_descendants(_child: &mut std::process::Child) -> std::io::Result<GroupEnd> {
    Ok(GroupEnd::NoneLeft)
}
