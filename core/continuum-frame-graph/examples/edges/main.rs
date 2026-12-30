//! Standalone GPU check. Production allocations and completions belong to SAGE.
//! Run with cargo run -p continuum-frame-graph --features gpu-example --example edges
use continuum_frame::{
    CaptureSeq, CaptureTime, Device, Edges, FrameId, Generation, Matrix, Pixels, Preview, Range,
    Region, Rotation, Siting, SourceId, Stated, SurfaceDesc, Yuv,
};
use continuum_frame_graph::{
    Backend, Batch, Channels, FrameGraph, Input, Pipeline, Port, Request, Scale, Tile,
};
use std::num::NonZeroU32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    Gaussian,
    Sobel,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let instance = wgpu::Instance::default();
    let adapter =
        futures::executor::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))?;
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu {
        return Err("hardware adapter required".into());
    }
    let (device, queue) =
        futures::executor::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))?;
    let source = SurfaceDesc {
        id: FrameId {
            source: SourceId(1),
            generation: Generation(1),
            seq: CaptureSeq(1),
        },
        captured_at: CaptureTime(0),
        device: Device(0),
        rotation: Rotation::R0,
        size: (
            NonZeroU32::MIN.saturating_add(255),
            NonZeroU32::MIN.saturating_add(143),
        ),
        pixels: Pixels::Nv12(Yuv {
            matrix: Matrix::Bt709,
            range: Range::Full,
            siting: Siting::Left,
            stated: Stated::Reported,
        }),
    };
    let preview = Request {
        region: Region::WHOLE,
        scale: Scale::Within(Preview::default()),
        channels: Channels::Luma,
        output: (),
    };
    let smooth = Pipeline::new(preview).then(Filter::Gaussian);
    let edges = Pipeline::new(preview)
        .then(Filter::Gaussian)
        .then(Filter::Sobel);
    let mut graph = FrameGraph::default();
    let mut routes = [None; 3];
    let due = [&smooth, &edges, &edges].into_iter().enumerate();
    let batch = graph.plan(source, due, |reader, port| routes[reader] = Some(port));
    assert_eq!(
        routes,
        [
            Some(Port::Filter(0)),
            Some(Port::Filter(1)),
            Some(Port::Filter(1))
        ]
    );
    assert_eq!(batch.views.len(), 1);
    assert_eq!(batch.steps.len(), 2);
    let half = |left| {
        Region::new(Edges {
            left,
            right: left + 0.5,
            top: 0.,
            bottom: 1.,
        })
    };
    let tiles = [
        Tile {
            bounds: half(0.0)?,
            source: Side::Left,
        },
        Tile {
            bounds: half(0.5)?,
            source: Side::Right,
        },
    ];
    let mut gpu = Fixture {
        device,
        queue,
        routes,
    };
    let Some(samples) = batch.submit(&mut gpu, tiles)? else {
        return Err("no views".into());
    };
    assert_eq!(samples, [64, 191, 191, 64]);
    println!("{} {:?} | two tiles, 3 readers, 1 Gaussian, 1 Sobel, 1 submission, 16 bytes read back | {samples:?}",info.name, info.backend);
    Ok(())
}
enum Side {
    Left,
    Right,
}
struct Fixture {
    device: wgpu::Device,
    queue: wgpu::Queue,
    routes: [Option<Port>; 3],
}
impl Backend<(), Filter, Side> for Fixture {
    type Ticket = Vec<u32>;
    type Error = Box<dyn std::error::Error>;
    // Only the verification fixture waits for a readback.
    fn submit(
        &mut self,
        batch: &Batch<'_, (), Filter>,
        mut inputs: impl Iterator<Item = Input<Side>>,
    ) -> Result<Self::Ticket, Self::Error> {
        let device = &self.device;
        let queue = &self.queue;
        let routes = self.routes;
        let size = batch.views[0].input.size;
        let extent = wgpu::Extent3d {
            width: size.0.get(),
            height: size.1.get(),
            depth_or_array_layers: 1,
        };
        let shader = device.create_shader_module(wgpu::include_wgsl!("edges.wgsl"));
        let mut commands = device.create_command_encoder(&Default::default());
        // R32Uint is a portable writable test format. Values are 8-bit luminance.
        let mut dispatch = |name: &'static str,
                            input: Option<&wgpu::Texture>,
                            second: Option<&wgpu::Texture>,
                            extent: wgpu::Extent3d| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(name),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R32Uint,
                usage: wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: None,
                module: &shader,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            });
            let output = texture.create_view(&Default::default());
            let from = input.map(|t| t.create_view(&Default::default()));
            let mut entries = vec![wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&output),
            }];
            if let Some(view) = &from {
                entries.push(wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                });
            }
            let right = second.map(|t| t.create_view(&Default::default()));
            if let Some(view) = &right {
                entries.push(wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(view),
                });
            }
            let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(name),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            });
            let mut pass = commands.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bindings, &[]);
            pass.dispatch_workgroups(extent.width.div_ceil(8), extent.height.div_ceil(8), 1);
            texture
        };
        let (Some(left), Some(right), None) = (inputs.next(), inputs.next(), inputs.next()) else {
            return Err("expected two tiles".into());
        };
        let half = wgpu::Extent3d {
            width: extent.width / 2,
            ..extent
        };
        if !matches!((left.source, right.source), (Side::Left, Side::Right))
            || left.placement.left != 0
            || right.placement.left != half.width
            || [left.placement, right.placement]
                .iter()
                .any(|p| p.width.get() != half.width || p.height.get() != extent.height)
        {
            return Err("unexpected fixture layout".into());
        }
        let a = dispatch("dark", None, None, half);
        let b = dispatch("bright", None, None, half);
        let mut filtered = Vec::new();
        for step in batch.steps {
            let [from] = batch.inputs(step) else {
                return Err("these filters read one input".into());
            };
            let input = match *from {
                Port::View(0) if step.filter == Filter::Gaussian => &a,
                Port::View(_) => return Err("unexpected source".into()),
                Port::Filter(index) => &filtered[index],
            };
            let name = match step.filter {
                Filter::Gaussian => "gaussian",
                Filter::Sobel => "sobel",
            };
            filtered.push(dispatch(
                name,
                Some(input),
                matches!(from, Port::View(_)).then_some(&b),
                extent,
            ));
        }
        let Some(Port::Filter(edge)) = routes[1] else {
            return Err("edge output missing".into());
        };
        let check = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("four samples"),
            size: 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut copy = filtered[edge].as_image_copy();
        copy.origin = wgpu::Origin3d {
            x: extent.width / 2 - 2,
            y: extent.height / 2,
            z: 0,
        };
        commands.copy_texture_to_buffer(
            copy,
            wgpu::TexelCopyBufferInfo {
                buffer: &check,
                layout: Default::default(),
            },
            wgpu::Extent3d {
                width: 4,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([commands.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        check
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        device.poll(wgpu::PollType::wait_indefinitely())?;
        rx.recv()??;
        let data = check.slice(..).get_mapped_range();
        let samples = data
            .chunks_exact(4)
            .map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]]))
            .collect::<Vec<_>>();
        Ok(samples)
    }
}
