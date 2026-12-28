use crate::registration::*;
use crate::Refused;
use crate::{fit::Plan, View};
use continuum_blocks::{fixtures::Pages, Regions, TierKind};
use continuum_host::mapped_region::Mapping;
use std::ptr::NonNull;
use std::sync::{
    atomic::{AtomicUsize, Ordering::SeqCst},
    Arc,
};

struct Device(u64, Arc<AtomicUsize>);
struct Live(Arc<AtomicUsize>);
impl Drop for Live {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}
impl Registers for Device {
    type Registered = Live;
    type Tables = Live;
    fn device_id(&self) -> u64 {
        self.0
    }
    unsafe fn register(&self, _: NonNull<u8>, _: usize) -> Result<Live, Refused> {
        if self.1.fetch_add(1, SeqCst) == 0 {
            return Err(Refused::Failed);
        }
        Ok(Live(Arc::clone(&self.1)))
    }
    unsafe fn tables(&self, plan: &Coefficients) -> Result<Live, Refused> {
        assert!(plan.table_region().len() >= plan.coefficients().len());
        self.1.fetch_add(1, SeqCst);
        Ok(Live(Arc::clone(&self.1)))
    }
}

// What this catches: cached refusal, a handle per slot or early unmap after a reader leaves.
#[test]
fn shared_opening_retry_devices_and_last_lease() -> Result<(), Box<dyn std::error::Error>> {
    let pages = Pages(TierKind::Ram);
    let opening = Arc::new(Addressed::new(pages.region(4096)?));
    let foreign = Addressed::new(pages.region(4096)?);
    let lease = Arc::clone(&opening);
    let count = Arc::new(AtomicUsize::new(0));
    let device = Device(1, Arc::clone(&count));
    let other = Device(2, Arc::clone(&count));
    let (source, target) = crate::fit::proof::CASES[0].layout()?;
    let plan = Arc::new(Plan::new(&pages, source, target)?);
    assert!(matches!(opening.registration(&device), Err(Refused::Failed)));
    std::thread::scope(|scope| {
        for slot in 0..8 {
            let (opening, device, plan) = (&opening, &device, &plan);
            scope.spawn(move || {
                // SAFETY: test allocation is held and never written.
                let view = unsafe { View::new(opening.base(), opening.mapped_len(), slot * 512..slot * 512 + 512) };
                assert!(view.and_then(|v| opening.registered(device, v)).is_ok());
                assert!(plan.on(device).is_ok());
            });
        }
    });
    assert_eq!(count.load(SeqCst), 3);
    // SAFETY: the unrelated allocation is live and immutable too.
    let wrong = unsafe { View::new(foreign.base(), foreign.mapped_len(), 0..512) }?;
    assert!(opening.registered(&device, wrong).is_err());
    opening.registration(&other)?;
    plan.on(&other)?;
    drop(opening);
    assert_eq!(count.load(SeqCst), 5);
    drop(plan);
    assert_eq!(count.load(SeqCst), 3);
    drop(lease);
    assert_eq!(count.load(SeqCst), 1); // the single failed attempt
    Ok(())
}
