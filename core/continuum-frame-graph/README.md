# Frame Graph

Workspace consumers use `frame-graph.workspace = true` and import `frame_graph`. The package name is `continuum-frame-graph`. The short dependency name is a local Cargo alias.

Build filter chains when a subscription changes. Plan only the chains due for the current capture. Two readers can share a small luminance preview and a blur, then branch into different filters. A third can ask for a color crop without making the preview more expensive.

```text
                         ┌─→ preview reader
source → 256px luma → blur ─→ edges → detector
   │                     └─→ contrast → display
   └───→ color crop → model fit
```

The graph holds descriptors only. A backend receives distinct views and an ordered list of dependencies. It may bind a texture directly, fuse operations or enqueue independent branches together. A graph edge requires no intermediate image by itself. GPU kernels, authorization, resource placement and completion belong to their existing owners.

## Build once, plan per capture

```rust
use continuum_frame::{Preview, Region, SurfaceDesc};
use continuum_frame_graph::{Channels, FrameGraph, Pipeline, Port, Request, Scale};

#[derive(PartialEq, Eq, Copy, Clone)]
enum Output { MotionPreview }
#[derive(PartialEq, Eq, Copy, Clone)]
enum Filter { Blur(u8), Edges, Contrast }

fn watch(captures: impl Iterator<Item = SurfaceDesc>) {
    let preview = Request {
        region: Region::WHOLE,
        scale: Scale::Within(Preview::default()),
        channels: Channels::Luma,
        output: Output::MotionPreview,
    };
    let base = || Pipeline::new(preview).then(Filter::Blur(2));
    let smooth = base();
    let edges = base().then(Filter::Edges);
    let display = base().then(Filter::Contrast);
    let mut graph = FrameGraph::default();

    for capture in captures {
        let mut routes = [None; 3];
        let due = [&smooth, &edges, &display].into_iter().enumerate();
        let batch = graph.plan(capture, due, |reader, port| routes[reader] = Some(port));
        assert_eq!(batch.views.len(), 1);
        assert_eq!(batch.steps.len(), 3);
        assert_eq!(batch.steps[1].input, Port::Filter(0));
        assert_eq!(batch.steps[2].input, Port::Filter(0));
    }
}
```

Supply one trusted publication and sharing domain per call. Pass authorized, due requests only. Recheck access at delivery. Output and filter keys must capture every setting that can change the result, including filter parameters, color, redaction, precision, model revisions and any private state. Keep stateful or nondeterministic work outside the shared graph.

The root planner resolves rotation and normalized regions against the current surface, compares integer pixel crops, and preserves aspect ratio within the requested limit. Native resolution applies to the crop. A filter shares a step only when its input port and descriptor both match. A port expires with the batch. Bind the original lease and keep affected allocations alive until every reader and device operation finishes.

Run `cargo test -p continuum-frame-graph` from the workspace. See the [endpoint diagrams](https://github.com/CambrianTech/continuum/pull/6757) for the proposed integration.

## Run the GPU example

```sh
cargo run -p continuum-frame-graph --features gpu-example --example edges
```

The example generates a 256×144 luminance test pattern on the GPU. One reader takes a 3×3 Gaussian blur. Two readers take Sobel edges from that same blur. The three dispatches (source, blur, edges) share one submission. Each filter binds its predecessor's texture. Only four samples (16 bytes) return to the CPU for verification.

The fixture uses 8-bit values in writable R32Uint textures. It exercises stage wiring. A streaming backend would import the camera plane, cache pipelines and reuse leased surfaces across captures.
