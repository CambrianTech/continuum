//! Which of the core's memory pools a lease covering engine bytes is drawn from.

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseKind {
    Vram,
    Ram,
}
