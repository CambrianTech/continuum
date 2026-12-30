use super::*;
use continuum_frame::{
    CaptureSeq, CaptureTime, Device, Edges, FrameId, Generation, Matrix, Range, Rotation, Siting,
    SourceId, Stated, Yuv,
};
use std::num::NonZeroU32;

fn camera() -> SurfaceDesc {
    let yuv = Yuv {
        matrix: Matrix::Bt709,
        range: Range::Limited,
        siting: Siting::Left,
        stated: Stated::Reported,
    };
    SurfaceDesc {
        id: FrameId {
            source: SourceId(11),
            generation: Generation(2),
            seq: CaptureSeq(7),
        },
        captured_at: CaptureTime(55),
        size: (
            NonZeroU32::MIN.saturating_add(1919),
            NonZeroU32::MIN.saturating_add(1079),
        ),
        rotation: Rotation::R0,
        device: Device(0),
        pixels: Pixels::I420(yuv),
    }
}

fn preview() -> Request<u8> {
    Request {
        region: Region::WHOLE,
        scale: Scale::Within(Preview::default()),
        channels: Channels::Luma,
        output: 1,
    }
}

// what this catches: four watchers reserving four complete color frames.
#[test]
fn preview_only_shares_one_small_plane() {
    let mut planner = Planner::default();
    let mut slots = [usize::MAX; 4];
    let views = planner.plan(camera(), (0..4).map(|i| (i, preview())), |i, slot| {
        slots[i] = slot
    });
    assert_eq!(slots, [0; 4]);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].area(), 256 * 144);
    assert_eq!(views[0].planes(), 1);
}

// what this catches: an inspection changing the whole feed, or scaling before an upright crop.
#[test]
fn detail_is_transient_and_rotation_precedes_crop() -> Result<(), continuum_frame::RegionError> {
    let mut planner = Planner::default();
    let mut source = camera();
    source.rotation = Rotation::R90;
    let region = Region::new(Edges {
        left: 0.5,
        top: 0.0,
        right: 1.0,
        bottom: 0.25,
    })?;
    let detail = Request {
        region,
        scale: Scale::Native,
        channels: Channels::Color,
        output: 2,
    };
    let smaller = Request {
        region,
        channels: Channels::Color,
        ..preview()
    };
    let views = planner.plan(
        source,
        [(0, preview()), (1, detail), (2, smaller)],
        |_, _| {},
    );
    assert_eq!(views.len(), 3);
    assert_eq!(views[0].input.size.0.get(), 144);
    assert_eq!(views[1].crop().left, 540);
    assert_eq!(views[1].area(), 540 * 480);
    assert_eq!(views[1].planes(), 3);
    assert_eq!(views[2].area(), 256 * 228);
    source.id.seq = CaptureSeq(8);
    let views = planner.plan(source, [(0, preview())], |_, _| {});
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].input.surface.id, source.id);
    assert!(planner.plan(source, [], |_: usize, _| {}).is_empty());
    Ok(())
}

// what this catches: a renderer using a camera's stale dimensions, upscaling,
// or merging consumers that need different output or color contracts.
#[test]
fn renderer_respects_output_identity_and_small_sources() {
    let mut source = camera();
    source.pixels = Pixels::Rgba8;
    source.size = (
        NonZeroU32::MIN.saturating_add(231),
        NonZeroU32::MIN.saturating_add(183),
    );
    let mut planner = Planner::default();
    let requests = [
        (0, preview()),
        (
            1,
            Request {
                output: 2,
                ..preview()
            },
        ),
        (
            2,
            Request {
                channels: Channels::Color,
                ..preview()
            },
        ),
        (
            3,
            Request {
                scale: Scale::Native,
                ..preview()
            },
        ),
    ];
    let mut slots = [usize::MAX; 4];
    let views = planner.plan(source, requests, |i, slot| slots[i] = slot);
    assert_eq!(slots, [0, 1, 2, 0]);
    assert_eq!(views.len(), 3);
    assert!(views.iter().all(|v| v.input.size == source.size));
}

// what this catches: equivalent normalized edges submitting the same pixel crop twice.
#[test]
fn equivalent_pixel_crops_have_one_slot() -> Result<(), continuum_frame::RegionError> {
    let mut planner = Planner::default();
    let region = |left| {
        Region::new(Edges {
            left,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        })
    };
    let first = Request {
        region: region(0.5)?,
        ..preview()
    };
    let second = Request {
        region: region(0.5 + f32::EPSILON)?,
        ..preview()
    };
    let third = Request {
        region: region(0.501)?,
        ..preview()
    };
    let mut slots = [usize::MAX; 3];
    let views = planner.plan(
        camera(),
        [(0, first), (1, second), (2, third)],
        |i, slot| slots[i] = slot,
    );
    assert_eq!(slots, [0, 0, 1]);
    assert_eq!(views.len(), 2);
    Ok(())
}

// what this catches: a shared prefix computed once per sink, or identical
// filters incorrectly shared across different input sizes or predecessors.
#[test]
fn branching_filters_share_only_the_same_input_and_parameters() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Filter {
        Blur(u8),
        Edge,
        Contrast,
    }
    use Filter::*;
    let watch = Pipeline::new(preview()).then(Blur(2));
    let outline = Pipeline::new(preview()).then(Blur(2)).then(Edge);
    let sharpen = Pipeline::new(preview()).then(Blur(2)).then(Contrast);
    let other = Pipeline::new(preview()).then(Blur(3)).then(Edge);
    let native = Pipeline::new(Request {
        scale: Scale::Native,
        ..preview()
    })
    .then(Blur(2));
    let mut graph = FrameGraph::default();
    let due = [&watch, &outline, &sharpen, &other, &native, &outline];
    let mut outputs = [None; 6];
    let batch = graph.plan(camera(), due.into_iter().enumerate(), |r, port| {
        outputs[r] = Some(port)
    });
    assert_eq!(batch.views.len(), 2);
    assert_eq!(batch.steps.len(), 6);
    assert_eq!(outputs, [0, 1, 2, 4, 5, 1].map(|i| Some(Port::Filter(i))));
    assert_eq!(batch.steps[1].input, Port::Filter(0));
    assert_eq!(batch.steps[2].input, Port::Filter(0));
    assert_eq!(batch.steps[4].input, Port::Filter(3));
    assert_eq!(batch.steps[5].input, Port::View(1));
    let idle = graph.plan(camera(), [], |_: usize, _| {});
    assert!(idle.views.is_empty() && idle.steps.is_empty());
}

// what this catches: materializing color, or keeping the previous filter chain
// alive, after the only consumer needing it has stopped watching.
#[test]
fn unsubscribed_branch_disappears_even_when_another_reader_stays() {
    let plain = Pipeline::new(preview());
    let detail = Pipeline::new(Request {
        channels: Channels::Color,
        ..preview()
    })
    .then(42_u8);
    let mut graph = FrameGraph::default();
    let active = graph.plan(camera(), [(0, &plain), (1, &detail)], |_, _| {});
    assert_eq!((active.views.len(), active.steps.len()), (2, 1));
    let next = graph.plan(camera(), [(0, &plain)], |_, port| {
        assert_eq!(port, Port::View(0))
    });
    assert_eq!(next.views.len(), 1);
    assert_eq!(next.views[0].planes(), 1);
    assert!(next.steps.is_empty());
}

// what this catches: a narrow inspection importing unrelated cameras, a
// repeated reader duplicating a lease, or ticket drop recycling a busy slot.
#[test]
fn mixed_resolution_and_seam_leases() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;
    struct Slot(Arc<()>);
    #[derive(Default)]
    struct Queue(Vec<Input<Slot>>);
    impl<'a> Backend<u8, u8, &'a Arc<()>> for Queue {
        type Ticket = usize;
        type Error = std::io::Error;
        fn submit(
            &mut self,
            _: &Batch<'_, u8, u8>,
            inputs: impl Iterator<Item = Input<&'a Arc<()>>>,
        ) -> Result<usize, Self::Error> {
            self.0.extend(inputs.map(|i| Input {
                placement: i.placement,
                source: Slot(Arc::clone(i.source)),
            }));
            if self.0.is_empty() {
                return Err(std::io::ErrorKind::NotFound.into());
            }
            Ok(self.0.len())
        }
    }
    let span = |left, right| {
        Region::new(Edges {
            left,
            right,
            top: 0.,
            bottom: 1.,
        })
    };
    let bounds = [span(0., 0.25)?, span(0.25, 0.5)?, span(0.5, 1.)?];
    let ring = [Arc::new(()), Arc::new(()), Arc::new(())];
    let tiles = || {
        bounds.into_iter().zip(&ring).map(|(bounds, slot)| Tile {
            bounds,
            source: slot,
        })
    };
    let detail = Pipeline::new(Request {
        region: span(0.125, 0.375)?,
        scale: Scale::Native,
        channels: Channels::Color,
        ..preview()
    })
    .then(1_u8);
    let wide = Pipeline::new(preview()).then(1);
    let mut graph = FrameGraph::default();
    let mut queue = Queue::default();
    let mixed = graph.plan(camera(), [(0, &wide), (1, &detail), (2, &wide)], |_, _| {});
    assert_eq!(mixed.views.len(), 2);
    assert_eq!(mixed.views[0].input.size.0.get(), 256);
    assert_eq!(mixed.views[1].input.size.0.get(), 480);
    assert_eq!(mixed.submit(&mut queue, tiles())?, Some(3));
    queue.0.clear();
    let narrow = graph.plan(camera(), [(0, &detail), (1, &detail)], |_, _| {});
    assert!(narrow.submit(&mut queue, []).is_err());
    assert_eq!(narrow.submit(&mut queue, tiles())?, Some(2));
    assert_eq!(queue.0[1].placement.left, 480);
    assert!(Arc::ptr_eq(&queue.0[1].source.0, &ring[1]));
    let idle = graph.plan(camera(), [], |_: usize, _| {});
    assert_eq!(idle.submit(&mut queue, tiles())?, None);
    assert_eq!(ring.each_ref().map(Arc::strong_count), [2, 2, 1]);
    queue.0.clear();
    assert_eq!(ring.each_ref().map(Arc::strong_count), [1, 1, 1]);
    Ok(())
}

// what this catches: a native crop expanded to the full frame, a preview
// fitted to an earlier layout, or an exact consumer losing its fixed size.
#[test]
fn a_native_glance_follows_the_acquired_layout_while_a_requested_size_stays_fixed(
) -> Result<(), continuum_frame::RegionError> {
    let mut surface = camera();
    let preview = Scale::Within(Preview::default());
    let size = |w: u32, h: u32| {
        (
            NonZeroU32::MIN.saturating_add(w - 1),
            NonZeroU32::MIN.saturating_add(h - 1),
        )
    };
    let target = Scale::Requested(size(256, 128).0, size(256, 128).1);
    for (incoming, expected) in [
        (size(464, 370), size(256, 204)),
        (size(370, 464), size(204, 256)),
        (size(232, 185), size(232, 185)),
    ] {
        surface.size = incoming;
        assert_eq!(preview.view(surface, Region::WHOLE).size, expected);
        assert_eq!(Scale::Native.view(surface, Region::WHOLE).size, incoming);
        assert_eq!(target.view(surface, Region::WHOLE).size, size(256, 128));
    }
    surface.size = size(1920, 1080);
    surface.rotation = Rotation::R90;
    let crop = Region::new(Edges {
        left: 0.,
        top: 0.,
        right: 0.125,
        bottom: 0.125,
    })?;
    for scale in [preview, Scale::Native] {
        assert_eq!(scale.view(surface, crop).size, size(135, 240));
    }
    assert_eq!(target.view(surface, crop).size, size(256, 128));
    Ok(())
}
