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
        assert_eq!(batch.steps().len(), 3);
        assert_eq!(batch.step(1).map(|step| step.inputs), Some(&[Port::Filter(0)][..]));
        assert_eq!(batch.step(2).map(|step| step.inputs), Some(&[Port::Filter(0)][..]));
    }
}
```

Supply one trusted publication and sharing domain per call. Pass authorized, due requests only. Recheck access at delivery. Output and filter keys must capture every setting that can change the result, including filter parameters, color, redaction, precision, model revisions and any private state. Keep stateful or nondeterministic work outside the shared graph.

The root planner resolves rotation and normalized regions against the current surface, compares integer pixel crops, and preserves aspect ratio within the requested limit. Native resolution applies to the crop. A filter shares a step only when its input port and descriptor both match. A port expires with the batch. Bind the original lease and keep affected allocations alive until every reader and device operation finishes.

Run `cargo test -p continuum-frame-graph` from the workspace. See the [endpoint diagrams](https://github.com/CambrianTech/continuum/pull/6757) for the proposed integration.

## Native adapters

Plan one synchronized, authorized publication at a time. A single camera fills the canvas. A composite uses a logical surface descriptor and a set of `Tile<T>` placements in upright normalized coordinates. The canvas requires no backing pixels. Change its generation when calibration or layout changes.

- Pass cheap tokens as `T`, such as borrowed capture slots. `batch.submit(&mut backend, tiles)` selects each supplied tile once if it intersects any resolved crop. With no due views it skips submission entirely.
- Implement `Backend<K, F, T>` in the package that owns the device queue. Keep native pitch, plane offsets, format, device, calibration and readiness on the token. Import only selected sources. The canvas format describes the virtual image. Source layouts can differ.
- Keep independently timed feeds in separate publications. For a seam, validate alignment and coverage before sampling. A missing tile must remain distinguishable from a measured black region. Include the necessary sampling margin in the bounds.
- Hold acquired slots until device completion even if all subscribers leave. Return a ticket for the outputs. Reuse compatible downstream tensors only under matching access, calibration and model settings.

`continuum-frame-exec` implements the trait over `continuum-pass`'s devices (`continuum_frame_exec::Views`): each colour view of a held frame is its fit, a batch is one queued submission, and the same plan runs on the CPU reference and on Metal. It runs views of one frame today; filter steps, tiles and one-plane luma outputs are refused there by name until their kernels exist.

DMA capture, OpenCV UMat and model runtimes can provide separate adapters. Verify interop per device and account for any staging. No native SDK is required by the planner. The example below implements the trait for a specific two-tile layout.

## Run the GPU example

```sh
cargo run -p continuum-frame-graph --features gpu-example --example edges
```

Two GPU-generated 128×144 luminance textures meet at the center of a 256×144 virtual canvas. A Gaussian convolution samples directly across their seam. One reader takes the blur and two share its Sobel edges. Four dispatches (two fixtures and two filters) share one submission. Only four samples (16 bytes) return to the CPU for verification.

The fixture uses 8-bit values in writable R32Uint textures. A streaming backend would import native planes, cache pipelines and reuse leased surfaces across captures.

## Check detector input on the GPU

```sh
cargo run -p continuum-frame-graph --features gpu-example --example detector
```

Four readers request a 960×720 region of a synthetic 1280×720 RGBA camera. Two request the same 256×256 preview. The others request 640×640 and 640×384. The graph resolves three outputs. Each uses one compute dispatch to sample the crop with bilinear filtering, preserve aspect ratio with centered padding, and write normalized RGB channels directly into a planar NCHW float buffer.

The fixture uses magenta outside the crop and checks padding, corners and center on every channel (144 bytes of diagnostic readback). This tests one detector input convention. It does not run a detector or exercise camera DMA. Match layout, color order, normalization and padding to the deployed model before sharing its input.
