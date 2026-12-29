# continuum-frame-plan

Resolve one camera or renderer capture into the distinct views its readers need. Four readers can share a small luminance preview while a fifth requests a color crop. A frame with no due readers produces no work.

This crate plans geometry and plane demand. It owns no pixels, device buffers, subscription policy or executor. It depends on `continuum-frame` for surface geometry. The implementation is original Rust code. It does not include GPUImage code or a GPU backend.

## Use

Supply one trusted publication and sharing domain per call. Filter unauthorized and early requests before calling the planner. Recheck authorization at delivery. Use a typed output identity that captures differences in color, filtering, redaction, model preprocessing and other required transformations.

```rust
use continuum_frame::{Preview, Region, SurfaceDesc};
use continuum_frame_plan::{Channels, Planner, Request, Scale};

#[derive(PartialEq, Eq)]
enum Output { MotionPreview }

fn pending(source: SurfaceDesc, planner: &mut Planner<Output>) {
    let readers = [0, 1];
    let due = readers.map(|reader| (reader, Request {
        region: Region::WHOLE,
        scale: Scale::Within(Preview::default()),
        channels: Channels::Luma,
        output: Output::MotionPreview,
    }));
    let mut route = [None; 2];
    let views = planner.plan(source, due, |reader, slot| route[reader] = Some(slot));
    assert_eq!(views.len(), 1);
    assert_eq!(route, [Some(0), Some(0)]);
}
```

A slot is valid for this batch only. Resolve the returned descriptors against the source lease before submitting work. The caller keeps source and destination allocations alive through device completion. Rotated crops use upright normalized coordinates. Scaling within a limit never upscales. Native resolution applies to the selected region.

Run `cargo test -p continuum-frame-plan` from the workspace. See the [endpoint diagrams](https://github.com/CambrianTech/continuum/pull/6757) for the proposed integration.
