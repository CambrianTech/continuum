//! A GPU contract test for RGB NCHW detector input. No detection weights.
use continuum_frame::{
    CaptureSeq, CaptureTime, Device, Edges, FrameId, Generation, Pixels, Region, Rotation,
    SourceId, SurfaceDesc,
};
use continuum_frame_graph::{Channels, FrameGraph, Pipeline, Request, Scale};
use std::num::NonZeroU32;
use wgpu::util::DeviceExt;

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

    let nz = |x| NonZeroU32::new(x).ok_or("empty extent");
    let surface = SurfaceDesc {
        id: FrameId {
            source: SourceId(1),
            generation: Generation(1),
            seq: CaptureSeq(7),
        },
        captured_at: CaptureTime(1),
        device: Device(0),
        rotation: Rotation::R0,
        pixels: Pixels::Rgba8,
        size: (nz(1280)?, nz(720)?),
    };
    let region = Region::new(Edges {
        left: 0.125,
        top: 0.,
        right: 0.875,
        bottom: 1.,
    })?;
    let request = |w, h| -> Result<Pipeline<(), ()>, &'static str> {
        Ok(Pipeline::new(Request {
            region,
            channels: Channels::Color,
            scale: Scale::Requested(nz(w)?, nz(h)?),
            output: (),
        }))
    };
    let a = request(256, 256)?;
    let b = request(640, 640)?;
    let c = request(640, 384)?;
    let mut graph = FrameGraph::default();
    let mut routes = [None; 4];
    let batch = graph.plan(surface, [&a, &b, &c, &a].into_iter().enumerate(), |r, p| {
        routes[r] = Some(p)
    });
    assert_eq!(batch.views.len(), 3);
    assert_eq!(routes[0], routes[3]);
    let module = device.create_shader_module(wgpu::include_wgsl!("input.wgsl"));
    let pipeline = |name: &'static str| {
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(name),
            layout: None,
            module: &module,
            entry_point: Some(name),
            compilation_options: Default::default(),
            cache: None,
        })
    };
    let make = pipeline("fixture");
    let fit = pipeline("letterbox");
    let camera = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("camera"),
        size: wgpu::Extent3d {
            width: 1280,
            height: 720,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
        view_formats: &[],
    });
    let texture = camera.create_view(&Default::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let mut commands = device.create_command_encoder(&Default::default());
    let mut run =
        |pipe: &wgpu::ComputePipeline, resources: &[wgpu::BindingResource<'_>], w: u32, h: u32| {
            let entries: Vec<_> = resources
                .iter()
                .enumerate()
                .map(|(i, res)| wgpu::BindGroupEntry {
                    binding: i as u32,
                    resource: res.clone(),
                })
                .collect();
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipe.get_bind_group_layout(0),
                entries: &entries,
            });
            let mut pass = commands.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        };
    use wgpu::BindingResource::{Sampler, TextureView};
    run(&make, &[TextureView(&texture)], 1280, 720);
    let mut outputs = Vec::new();
    for view in batch.views {
        let crop = view.crop();
        let (w, h) = (view.input.size.0.get(), view.input.size.1.get());
        let (cw, ch) = (crop.width.get(), crop.height.get());
        let scale = (w as f64 / cw as f64).min(h as f64 / ch as f64);
        let (aw, ah) = (
            (scale * cw as f64).round() as u32,
            (scale * ch as f64).round() as u32,
        );
        let bytes = [crop.left, crop.top, cw, ch, w, h, aw, ah].map(u32::to_le_bytes);
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytes.as_flattened(),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("model input"),
            size: u64::from(w) * u64::from(h) * 12,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        run(
            &fit,
            &[
                TextureView(&texture),
                Sampler(&sampler),
                params.as_entire_binding(),
                output.as_entire_binding(),
            ],
            w,
            h,
        );
        outputs.push((output, w, h, aw, ah));
    }
    // Independent expectations for the known 960 by 720 crop. Probe all planes.
    let check = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 144,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut expected = Vec::new();
    for ((output, w, h, aw, ah), dims) in
        outputs
            .into_iter()
            .zip([(256, 192), (640, 480), (512, 384)])
    {
        assert_eq!((aw, ah), dims);
        let (x, y) = ((w - aw) / 2, (h - ah) / 2);
        for (px, py, rgb) in [
            (0, 0, [114. / 255.; 3]),
            (x, y, [0., 0., 64. / 255.]),
            (w / 2, h / 2, [0.5, 0.5, 64. / 255.]),
            (x + aw - 1, y + ah - 1, [1., 1., 64. / 255.]),
        ] {
            for (ch, v) in rgb.into_iter().enumerate() {
                commands.copy_buffer_to_buffer(
                    &output,
                    4 * u64::from(ch as u32 * w * h + py * w + px),
                    &check,
                    expected.len() as u64 * 4,
                    4,
                );
                expected.push(v);
            }
        }
    }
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

    assert_eq!(data.len(), expected.len() * 4);
    for (chunk, v) in data.chunks_exact(4).zip(expected) {
        let value = f32::from_le_bytes(chunk.try_into()?);
        assert!((value - v).abs() < 0.006, "{value} vs {v}");
    }
    println!(
        "{} {:?}: 4 readers, 3 RGB NCHW tensors, 36 samples verified, 144 bytes read back",
        info.name, info.backend
    );
    Ok(())
}
