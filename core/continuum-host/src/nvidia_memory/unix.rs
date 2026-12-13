use super::{DriverModel, ProcessReading};

pub struct ProcessMemory;

impl ProcessMemory {
    pub fn detect(_: &str, _: impl FnOnce() -> Option<DriverModel>) -> Self {
        Self
    }

    pub fn reading(&self) -> ProcessReading {
        ProcessReading::ComputeTable
    }
}
