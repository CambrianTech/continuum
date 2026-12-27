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
// SAFETY: test handles are counters only and never dereference an address.
unsafe impl Registers for Device {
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
    assert!(matches!(
        opening.registration(&device),
        Err(Refused::Failed)
    ));
    std::thread::scope(|scope| {
        for slot in 0..8 {
            let (opening, device, plan) = (&opening, &device, &plan);
            scope.spawn(move || {
                // SAFETY: test allocation is held and never written.
                let view = unsafe {
                    View::new(
                        opening.base(),
                        opening.mapped_len(),
                        slot * 512..slot * 512 + 512,
                    )
                };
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

// Region releases its claim after releasing its memory. Observe the handle
// count there, not after the enclosing object has finished dropping.
struct AtRelease {
    live: Arc<AtomicUsize>,
    saw: Arc<AtomicUsize>,
}

impl continuum_blocks::Claim for AtRelease {
    fn reserve(
        &mut self,
        to: continuum_blocks::Placement,
    ) -> Result<(), continuum_blocks::ClaimRefused> {
        Err(continuum_blocks::ClaimRefused { to })
    }
    fn moved(&mut self, _: continuum_blocks::Placement) {}
    fn unreserved(&mut self, _: continuum_blocks::Placement) {}
}

impl Drop for AtRelease {
    fn drop(&mut self) {
        self.saw.store(self.live.load(SeqCst), SeqCst);
    }
}

#[test]
fn device_handles_retire_before_each_backing_region() -> Result<(), Box<dyn std::error::Error>> {
    let pages = Pages(TierKind::Ram);
    // The test device refuses attempt zero. Count only subsequent live handles.
    let baseline = 1;
    let live = Arc::new(AtomicUsize::new(baseline));
    let device = Device(1, live.clone());
    let second = Device(2, live.clone());
    let watched = |saw: &Arc<AtomicUsize>| {
        pages.region(4096).map(|region| {
            region.claimed(Box::new(AtRelease {
                live: live.clone(),
                saw: saw.clone(),
            }))
        })
    };
    let opening_at = Arc::new(AtomicUsize::new(usize::MAX));
    let opening = Addressed::new(watched(&opening_at)?);
    opening.registration(&device)?;
    opening.registration(&second)?;
    assert_eq!(live.load(SeqCst), baseline + 2);
    drop(opening);
    assert_eq!(
        opening_at.load(SeqCst),
        baseline,
        "unmapped before unregistering"
    );

    let tables_at = Arc::new(AtomicUsize::new(usize::MAX));
    let tables = Coefficients::new(watched(&tables_at)?, 4);
    tables.on(&device)?;
    tables.on(&second)?;
    assert_eq!(live.load(SeqCst), baseline + 2);
    drop(tables);
    assert_eq!(
        tables_at.load(SeqCst),
        baseline,
        "released tables before their device handles"
    );
    Ok(())
}

#[test]
fn invalid_normalization_never_reaches_the_plan() -> Result<(), Box<dyn std::error::Error>> {
    let pages = Pages(TierKind::Ram);
    let (source, target) = crate::fit::proof::CASES[0].layout()?;
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.0] {
        let mut invalid = target;
        invalid.norm.std[1] = value;
        assert!(matches!(
            Plan::new(&pages, source, invalid),
            Err(crate::fit::FitRefused::Normalization)
        ));
        if !value.is_finite() {
            let mut invalid = target;
            invalid.norm.mean[2] = value;
            assert!(matches!(
                Plan::new(&pages, source, invalid),
                Err(crate::fit::FitRefused::Normalization)
            ));
        }
    }
    Ok(())
}
