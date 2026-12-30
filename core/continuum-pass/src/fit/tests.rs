//! The fit's own checks: what a plan promises on the reference device.
#![cfg(test)]

use super::proof::{fit_of, fitted, Case, Fittable, CASES};
use super::*;
use crate::Cpu;
use continuum_blocks::fixtures::Pages;
use continuum_blocks::TierKind;
use continuum_frame::{Edges, Matrix, Range, Rotation, Siting, Stated, SurfaceDesc, Yuv};

const TURNS: [Rotation; 4] = [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270];

const PAGES: Pages = Pages(TierKind::Unified);
const PLAIN: Norm = Norm { mean: [0.0; 3], std: [1.0; 3] };

// What this catches: simultaneous fits of different frames with one layout overwriting
// one another's working rows, or rebuilding the same coefficient tables for each view.
#[test]
fn shared_plan_independent_working_rows() -> Result<(), Box<dyn std::error::Error>> {
    let case = &CASES[6]; // odd crop on three independent planes
    let (framed, target) = case.layout()?;
    let plan = std::sync::Arc::new(Plan::new(&PAGES, framed, target)?);
    let left = case.frame(&PAGES)?;
    let mut right = case.frame(&PAGES)?;
    right.as_mut_slice().fill(0);
    let mut a = plan.working(&PAGES)?;
    let mut b = plan.working(&PAGES)?;
    assert!(std::sync::Arc::ptr_eq(&a.plan, &b.plan));
    assert_ne!(a.working.region().as_slice().as_ptr(), b.working.region().as_slice().as_ptr());
    let reference = |frame| fit_of(&Cpu, &PAGES, &Fittable { frame, framed, target }, 1);
    let (first, second) = (reference(&left)?.bits, reference(&right)?.bits);
    assert_ne!(first, second);
    let fit = Cpu.fit()?;
    let run = |frame: &Region, fitting: &mut Fitting| -> Result<Vec<u32>, FitRefused> {
        let mut out = PAGES.region(plan.fitted_bytes())?;
        fit.run(&Cpu, frame, fitting, &mut out)?;
        Ok(bytemuck::cast_slice(&out.as_slice()[..fitting.fitted_bytes()]).to_vec())
    };
    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| run(&left, &mut a));
        let two = run(&right, &mut b);
        (one.join(), two)
    });
    assert!(one.map_err(|_| "first fit panicked")?? == first);
    assert!(two? == second);
    Ok(())
}

fn proven(case: &Case) -> proof::Fitted {
    match fitted(&Cpu, &PAGES, case, 1) {
        Ok(fitted) => fitted,
        Err(unproven) => panic!("test: {}: {unproven}", case.name),
    }
}

fn size(width: u32, height: u32) -> (NonZeroU32, NonZeroU32) {
    match NonZeroU32::new(width).zip(NonZeroU32::new(height)) {
        Some(size) => size,
        None => panic!("test: a zero size"),
    }
}

/// A frame of one flat colour in a planar layout, fitted on the reference: the three floats of each pixel.
fn flat(pixels: Pixels, [luma, u, v]: [u8; 3]) -> Vec<[f32; 3]> {
    let ((width, height), (stride, half)) = (size(18, 10), (size(32, 16).0, size(9, 5)));
    let rows = |plane: u32, of: NonZeroU32| Plane { offset: plane * 512, stride: if plane == 0 { stride } else { of } };
    let (planes, chroma): (Vec<Plane>, &[u8]) = match pixels {
        Pixels::Nv12(_) => (vec![rows(0, stride), rows(1, stride)], &[u, v]),
        _ => (vec![rows(0, stride), rows(1, half.0), rows(2, half.0)], &[u]),
    };
    let made = PAGES.region(2048).map(|mut frame| {
        let bytes = frame.as_mut_slice();
        bytes[..512].fill(luma);
        bytes[512..1024].chunks_exact_mut(chroma.len()).for_each(|pixel| pixel.copy_from_slice(chroma));
        bytes[1024..].fill(v);
        frame
    });
    let framed = Framed::of(&proof::surface((width, height), pixels), &planes, continuum_frame::Region::WHOLE);
    let target = Target { width: size(7, 5).0, height: size(7, 5).1, channels: Channels::Interleaved, filter: Filter::Bicubic, norm: PLAIN };
    let (Ok(frame), Ok(framed)) = (made, framed) else { panic!("test: setup refused") };
    match fit_of(&Cpu, &PAGES, &Fittable { frame: &frame, framed, target }, 1) {
        Ok(fitted) => fitted.bits.chunks_exact(3).map(|pixel| [pixel[0], pixel[1], pixel[2]].map(f32::from_bits)).collect(),
        Err(unproven) => panic!("test: {pixels:?}: {unproven}"),
    }
}

// what this catches: a wrong stride, crop offset, channel order or normalization, and a turned surface
// walked from the wrong corner. A crop fitted to its own size passes every sample through untouched, so
// each float is exactly its sample over 255, however the picture was stored.
#[test]
fn a_crop_at_its_own_size_is_its_samples() {
    for (pixels, turn) in [Pixels::Rgba8, Pixels::Bgra8].into_iter().flat_map(|pixels| TURNS.map(|turn| (pixels, turn))) {
        let case = Case { name: "its own size", frame: [64, 32], pixels, crop: [5, 9, 16, 8], to: [16, 8], filter: Filter::Bicubic, norm: PLAIN, channels: Channels::Interleaved, turn, engine: None };
        let expected = (0..8u32).flat_map(|y| (0..16u32).flat_map(move |x| (0..3u32).map(move |c| (f32::from(proof::shade([x + 5, y + 9], c)) / 255.0).to_bits())));
        assert!(proven(&case).bits.into_iter().eq(expected), "{pixels:?} stored {turn:?}: the fitted crop is not the picture's own samples");
    }
}

// what this catches: a quarter turn taken the wrong way, which no symmetric picture shows: the proof frames
// are stored by the same rule the fit reads them by, so only a picture written out by hand tells clockwise
// from counter-clockwise. A surface that must be turned a quarter clockwise has its stored left edge on top.
#[test]
fn a_quarter_turn_clockwise_puts_the_stored_left_edge_on_top() {
    let [red, green, blue, white] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 1.0, 1.0f32]];
    // stored: red and green above blue and white
    let stored = [red, green, blue, white].map(|colour| colour.map(|channel| (channel * 255.0) as u8)); // 0 or 255
    let upright = [(Rotation::R0, [red, green, blue, white]), (Rotation::R90, [blue, red, white, green]), (Rotation::R180, [white, blue, green, red]), (Rotation::R270, [green, white, red, blue])];
    let made = PAGES.region(16).map(|mut frame| {
        frame.as_mut_slice().chunks_exact_mut(4).zip(stored).for_each(|(pixel, [r, g, b])| pixel.copy_from_slice(&[r, g, b, 255]));
        frame
    });
    let Ok(frame) = made else { panic!("test: setup refused") };
    for (rotation, picture) in upright {
        let surface = SurfaceDesc { rotation, ..proof::surface(size(2, 2), Pixels::Rgba8) };
        let target = Target { width: size(2, 2).0, height: size(2, 2).1, channels: Channels::Interleaved, filter: Filter::Bicubic, norm: PLAIN };
        let framed = Framed::of(&surface, &[Plane { offset: 0, stride: size(8, 1).0 }], continuum_frame::Region::WHOLE).map_err(proof::Unproven::from);
        let Ok(fitted) = framed.and_then(|framed| fit_of(&Cpu, &PAGES, &Fittable { frame: &frame, framed, target }, 1)) else { panic!("test: {rotation:?}: not fitted") };
        let expected = picture.into_iter().flatten().map(f32::to_bits);
        assert!(fitted.bits.into_iter().eq(expected), "{rotation:?}: not the stored picture turned that way");
    }
}

// what this catches: a turned surface fitted as anything but its upright picture: an axis read the wrong
// way round, the part taken from where it would be unturned, or chroma's half-size samples misplaced by
// the turn. The same picture stored each way must fit to the same bits, so a turned packed surface is the
// engine's own bytes too. Chroma is centred here because a siting names a side of the stored surface, so
// only centred chroma is the same picture after a turn; and a frame with an odd side has no turned twin
// (its half-size planes would not line up), so the odd webcam case is left to the tests above and below.
#[test]
fn a_picture_fits_to_the_same_bits_however_it_was_stored() {
    let centred = |yuv: Yuv| Yuv { siting: Siting::Center, ..yuv };
    let even = CASES.iter().filter(|case| case.frame.iter().all(|side| side % 2 == 0));
    let mut checked = 0;
    for case in even {
        let pixels = match case.pixels {
            Pixels::Nv12(yuv) => Pixels::Nv12(centred(yuv)),
            Pixels::I420(yuv) => Pixels::I420(centred(yuv)),
            packed => packed,
        };
        let stored = |turn| proven(&Case { pixels, turn, ..*case });
        let upright = stored(Rotation::R0);
        for turn in [Rotation::R90, Rotation::R180, Rotation::R270] {
            let differing = upright.bits.iter().zip(&stored(turn).bits).filter(|(a, b)| a != b).count();
            assert_eq!(differing, 0, "{} stored {turn:?}: {differing} floats differ from the upright picture's", case.name);
            checked += 1;
        }
    }
    assert_eq!(checked, 30, "ten pictures, three turns each");
}

// what this catches: the fit drifting from what the engine itself would have fed the projector. A fitted
// frame that is close but not the same is a different image to the model, with no error anywhere.
#[test]
fn the_reference_makes_the_engines_own_bytes() {
    let engines: Vec<(&Case, u64)> = CASES.iter().filter_map(|case| case.engine.map(|engine| (case, engine))).collect();
    assert_eq!(engines.len(), 6, "every packed case is held to the engine, the turned one too");
    for (case, engine) in engines {
        assert_eq!(proven(case).hash, engine, "{}: not the bytes the engine makes from this frame", case.name);
    }
}

// what this catches: a frame or a fitted region too short for the layout would be read or written past its
// end on the device, where nothing checks. A planar frame that holds its luma and ends before its chroma
// is short too: the length a fitting reads must reach its last plane.
#[test]
fn a_region_too_short_is_refused_before_the_device() {
    for case in [&CASES[0], &CASES[5]] {
        let made = (Cpu.fit(), case.layout().map(|(framed, target)| Fitting::new(&PAGES, framed, target)), PAGES.region(4), case.frame(&PAGES));
        let (Ok(fit), Ok(Ok(mut fitting)), Ok(mut small), Ok(source)) = made else { panic!("test: setup refused") };
        // a packed frame of four bytes; a planar one that ends where its last plane starts
        let ends = match case.planes().as_slice() {
            [.., _, (last, ..)] => last.offset as usize,
            _ => 4,
        };
        let Ok(short) = PAGES.region(ends) else { panic!("test: setup refused") };
        assert!(matches!(fit.run(&Cpu, &short, &mut fitting, &mut small), Err(FitRefused::FrameShort { .. })), "{}", case.name);
        assert!(matches!(fit.run(&Cpu, &source, &mut fitting, &mut small), Err(FitRefused::FittedShort { .. })), "{}", case.name);
    }
}

// what this catches: a layout described by the wrong number of planes reads luma as colour, and nothing
// else raises an error for it.
#[test]
fn a_wrong_plane_count_is_refused_by_name() {
    let Ok((framed, _)) = CASES[0].layout() else { panic!("test: the case has a zero size") };
    let one = [Plane { offset: 0, stride: size(64, 1).0 }];
    let yuv = Yuv { matrix: Matrix::Bt709, range: Range::Limited, siting: Siting::Left, stated: Stated::Reported };
    for pixels in [Pixels::Nv12(yuv), Pixels::I420(yuv)] {
        let lying = Framed::of(&proof::surface(framed.size, pixels), &one, framed.part);
        assert!(matches!(lying, Err(FitRefused::Planes { given: 1, .. })), "{pixels:?} was described by one plane");
    }
}

// what this catches: a range or matrix mix-up, the commonest colour bug (limited-range video read as full
// comes out washed), and a constant or rounding error in the fixed-point matrix. Grey has no chroma, so
// each standard's black, white and mid grey must come out as exactly that grey, in either planar layout.
#[test]
fn grey_video_is_exactly_grey_in_every_standard() {
    for matrix in [Matrix::Bt601, Matrix::Bt709, Matrix::Bt2020] {
        for (range, greys) in [(Range::Limited, [(16, 0), (235, 255), (125, 127)]), (Range::Full, [(0, 0), (255, 255), (127, 127)])] {
            let yuv = Yuv { matrix, range, siting: Siting::Center, stated: Stated::Reported };
            for (pixels, (luma, grey)) in [Pixels::Nv12(yuv), Pixels::I420(yuv)].into_iter().flat_map(|pixels| greys.map(|grey| (pixels, grey))) {
                let expected = f32::from(grey as u8) / 255.0; // 0 to 255
                assert!(flat(pixels, [luma, 128, 128]).iter().all(|pixel| *pixel == [expected; 3]), "{pixels:?}: luma {luma} is not grey {grey}");
            }
        }
    }
}

// what this catches: U and V swapped, or the wrong plane or byte read as chroma. BT.709's published
// limited-range codes for pure red, green and blue must each come out as that primary, to the one code
// step an 8-bit code is rounded by, in both planar layouts.
#[test]
fn each_primary_comes_out_as_itself() {
    let yuv = Yuv { matrix: Matrix::Bt709, range: Range::Limited, siting: Siting::Left, stated: Stated::Reported };
    for (code, primary) in [([63, 102, 240], [1.0, 0.0, 0.0]), ([173, 42, 26], [0.0, 1.0, 0.0]), ([32, 240, 118], [0.0, 0.0, 1.0])] {
        for pixels in [Pixels::Nv12(yuv), Pixels::I420(yuv)] {
            let near = |pixel: &[f32; 3]| pixel.iter().zip(primary).all(|(got, want): (&f32, f32)| (got - want).abs() < 0.012);
            assert!(flat(pixels, code).iter().all(near), "{pixels:?}: {code:?} is not {primary:?}");
        }
    }
}

// what this catches: chroma shifted against luma, which fringes every coloured edge: a siting ignored, or
// the half-size samples of an odd part taken from the wrong place. A filter that resamples reproduces a
// straight ramp exactly, so a chroma ramp across (or down) a part that starts on an odd pixel must come
// out as the ramp's value where each fitted pixel's centre lies, by the standard's own siting. A siting
// names a side of the stored surface, so the same must hold however the surface is turned: the stored
// part (columns 5 to 45, rows 3 to 33) is named here as each turn's upright surface names it, by hand.
#[test]
fn chroma_lies_where_its_siting_puts_it() {
    let ((width, height), stride) = (size(64, 48), size(64, 1).0);
    // the part's left, top, right and bottom in upright pixels, and where an upright place in the part
    // lies in stored luma pixels, column then row
    type Lies = fn([f64; 2]) -> [f64; 2];
    let turns: [(Rotation, [u16; 4], Lies); 4] = [
        (Rotation::R0, [5, 3, 45, 33], |[x, y]| [5.0 + x, 3.0 + y]),
        (Rotation::R90, [15, 5, 45, 45], |[x, y]| [5.0 + y, 33.0 - x]),
        (Rotation::R180, [19, 15, 59, 45], |[x, y]| [45.0 - x, 33.0 - y]),
        (Rotation::R270, [3, 19, 33, 59], |[x, y]| [45.0 - y, 3.0 + x]),
    ];
    // where a chroma sample's centre lies in luma pixels, across and down, less twice its index
    let sitings = [(Siting::Center, [1.0, 1.0]), (Siting::Left, [0.5, 1.0]), (Siting::TopLeft, [0.5, 0.5])];
    let every = sitings.into_iter().flat_map(|siting| [0usize, 1].map(|axis| (siting, axis))).flat_map(|ramp| turns.map(|turn| (ramp, turn)));
    for (((siting, centre), axis), (rotation, [left, top, right, bottom], lies)) in every {
        // the upright surface, and the part at half its size
        let (over, [wide, tall]) = if matches!(rotation, Rotation::R0 | Rotation::R180) { ([64.0, 48.0], [20usize, 15]) } else { ([48.0, 64.0], [15, 20]) };
        let edge = |pixel: u16, extent: f32| f32::from(pixel) / extent;
        let part = continuum_frame::Region::new(Edges { left: edge(left, over[0]), top: edge(top, over[1]), right: edge(right, over[0]), bottom: edge(bottom, over[1]) });
        let (Some(target_width), Some(target_height)) = (NonZeroU32::new(wide as u32), NonZeroU32::new(tall as u32)) else { panic!("test: a zero size") }; // 15 or 20
        let target = Target { width: target_width, height: target_height, channels: Channels::Interleaved, filter: Filter::Bicubic, norm: PLAIN };
        let yuv = Yuv { matrix: Matrix::Bt601, range: Range::Full, siting, stated: Stated::Reported };
        let ramp = |at: [usize; 2]| 68.0 + 4.0 * at[axis] as f64;
        let made = PAGES.region(64 * 48 + 64 * 24).map(|mut frame| {
            let (luma, chroma) = frame.as_mut_slice().split_at_mut(64 * 48);
            luma.fill(128);
            for (y, row) in chroma.chunks_exact_mut(64).take(24).enumerate() {
                row.chunks_exact_mut(2).enumerate().for_each(|(x, pixel)| pixel.copy_from_slice(&[ramp([x, y]) as u8, 128])); // 68 to 192
            }
            frame
        });
        let planes = [Plane { offset: 0, stride }, Plane { offset: 64 * 48, stride }];
        let (Ok(frame), Ok(part)) = (made, part) else { panic!("test: setup refused") };
        let surface = SurfaceDesc { rotation, ..proof::surface((width, height), Pixels::Nv12(yuv)) };
        let framed = Framed::of(&surface, &planes, part).map_err(proof::Unproven::from);
        let fitted = framed.and_then(|framed| fit_of(&Cpu, &PAGES, &Fittable { frame: &frame, framed, target }, 1));
        let Ok(fitted) = fitted else { panic!("test: {siting:?} {rotation:?}: not fitted") };
        let blue = yuv.to_rgb()[2].map(f64::from);
        // the pixels whose taps all lie inside the part
        let inner = (3..tall - 3).flat_map(|y| (3..wide - 3).map(move |x| [x, y]));
        let off: Vec<f64> = inner.map(|at| {
            // a fitted pixel's centre in the part, in stored luma pixels, then along the ramp in chroma samples
            let luma_at = lies(at.map(|place| (place as f64 + 0.5) * 2.0))[axis];
            let u = 68.0 + 4.0 * (luma_at - centre[axis]) / 2.0;
            let expected = (blue[0] * 128.0 + blue[1] * u + blue[2] * 128.0) / 255.0 + blue[3];
            (f64::from(f32::from_bits(fitted.bits[(at[1] * wide + at[0]) * 3 + 2])) - expected).abs() * 255.0
        }).collect();
        let mean = off.iter().sum::<f64>() / off.len() as f64;
        // a quarter of a chroma sample off is 1.8 steps of blue here; rounding alone is under one
        assert!(mean < 0.8, "{siting:?} stored {rotation:?}, ramp along axis {axis}: blue is {mean:.2} steps from where its siting puts it");
    }
}

// what this catches: the planar fit drifting from the picture. Fitting each plane at its own size and
// making colour last must stay close to making colour first at the frame's size and fitting that, the
// long way a decoder that hands out RGB takes. They differ by rounding, by where colour is clamped and by
// how chroma is spread (the long way repeats each chroma sample over its cell; this fit resamples it).
// BOUNDS is what the reference makes of the planar cases (M5, 2026-12-24): under half an 8-bit step on
// average, four at worst, from each side's 8-bit working rows; the reference is integer, so any host agrees.
// The long way is always the upright picture, so the turned cases are held to it by a second road: a
// turned, left-sited camera frame must land as close to its upright picture as an unturned one does.
#[test]
fn the_planar_fit_stays_close_to_colour_made_the_long_way() {
    let measured: Vec<(&str, f64, f64)> = CASES.iter().filter(|case| case.engine.is_none()).map(|case| {
        let plain = Case { norm: PLAIN, ..*case };
        let (Some(Ok((framed, long_way))), Ok(target)) = (plain.long_way(&PAGES), plain.target()) else { panic!("test: {}: setup refused", case.name) };
        let Ok(reference) = fit_of(&Cpu, &PAGES, &Fittable { frame: &long_way, framed, target }, 1) else { panic!("test: {}: the long way was not fitted", case.name) };
        let steps: Vec<f64> = proven(&plain).bits.iter().zip(&reference.bits).map(|(a, b)| f64::from((f32::from_bits(*a) - f32::from_bits(*b)).abs()) * 255.0).collect();
        (case.name, steps.iter().sum::<f64>() / steps.len() as f64, steps.iter().copied().fold(0.0, f64::max))
    }).collect();
    let within = measured.iter().zip(BOUNDS).all(|((_, mean, worst), (mean_bound, worst_bound))| *mean <= mean_bound && *worst <= worst_bound);
    assert!(within && measured.len() == BOUNDS.len(), "mean and worst steps from the long way {measured:.3?}, over {BOUNDS:?}");
}

/// Mean and worst 8-bit steps between the planar fit and the long way, per planar case in order.
const BOUNDS: [(f64, f64); 5] = [(0.42, 4.1), (0.32, 3.1), (0.49, 3.1), (0.40, 3.1), (0.32, 3.1)]; // a worst of four steps is 4.000001 in floats

// what this catches: a device kernel that reads a turned surface's half-size planes anywhere but where the
// reference does (Codex's ask for the camera bridge: Metal, chroma that is not centred, and a turn). Siting
// and turn reach a kernel only as its taps and its walk, so every siting, stored every way in either planar
// layout, must come out of every device as the reference's bits.
#[test]
fn every_device_reads_turned_chroma_where_the_reference_does() {
    let case = &CASES[7]; // an even planar frame: it can be stored every way
    let Pixels::Nv12(yuv) = case.pixels else { panic!("test: {} is not NV12", case.name) };
    let sited = [Siting::Center, Siting::Left, Siting::TopLeft].map(|siting| Yuv { siting, ..yuv });
    let stored = sited.into_iter().flat_map(|yuv| [Pixels::Nv12(yuv), Pixels::I420(yuv)]).flat_map(|pixels| TURNS.map(|turn| (pixels, turn)));
    for (pixels, turn) in stored {
        let mut devices = proof::on_every_device(&PAGES, &Case { pixels, turn, ..*case }, 1).into_iter();
        let Some((_, Ok(reference))) = devices.next() else { panic!("test: {pixels:?} stored {turn:?}: the reference did not fit it") };
        for (device, made) in devices {
            let Ok(made) = made else { panic!("test: {pixels:?} stored {turn:?}: {device} did not fit it") };
            let differing = reference.bits.iter().zip(&made.bits).filter(|(a, b)| a != b).count();
            assert_eq!((differing, made.bits.len()), (0, reference.bits.len()), "{pixels:?} stored {turn:?} on {device}: {differing} floats differ");
        }
    }
}

// what this catches: a kernel that puts a planar target's values anywhere but where a projector reading
// planes looks (Codex's direct projector target is 3 x height x width). The values are the interleaved fit's,
// so on every device, for packed colour, a turned camera frame and a frame with a plane each, float `c` of
// pixel `i` must be at `c * pixels + i`, bit for bit; a transposing pass would also pass this, and is ruled
// out by there being no kernel but the fit's own.
#[test]
fn a_planar_target_holds_the_interleaved_fits_values_plane_by_plane_on_every_device() {
    for case in [&CASES[2], &CASES[6], &CASES[9]] {
        let interleaved = proven(case).bits;
        let pixels = interleaved.len() / 3;
        let planes = Case { channels: Channels::Planar, ..*case };
        for (device, made) in proof::on_every_device(&PAGES, &planes, 1) {
            let Ok(made) = made else { panic!("test: {} as planes: {device} did not fit it", case.name) };
            let misplaced = (0..interleaved.len()).filter(|at| made.bits.get((at % 3) * pixels + at / 3) != Some(&interleaved[*at])).count();
            assert_eq!((misplaced, made.bits.len()), (0, interleaved.len()), "{} as planes on {device}: {misplaced} floats misplaced", case.name);
        }
    }
}

// what this catches: a device kernel drifting from the reference by even one bit, in any of the shapes a
// frame arrives in (shrunk, grown, cropped, either channel order, either filter, packed or planar).
#[test]
fn every_device_this_node_has_fits_every_case_to_the_references_bits() {
    for case in &CASES {
        let reference = proven(case).bits;
        for (device, made) in proof::on_every_device(&PAGES, case, 2) {
            let Ok(made) = made else { panic!("test: {}: {device} did not fit it", case.name) };
            let differing = reference.iter().zip(&made.bits).filter(|(a, b)| a != b).count();
            assert_eq!((differing, made.bits.len()), (0, reference.len()), "{} on {device}: {differing} floats differ", case.name);
        }
    }
}

// what this catches: a device writing a range it was lent (an engine's graph input, inside the engine's
// own buffer and off any page) anywhere but at its offset, or to other bits than it writes a region.
#[test]
fn every_device_writes_a_lent_range_to_the_references_bits() {
    for case in &CASES {
        let reference = proven(case).bits;
        for (device, made) in proof::lent_on_every_device(&PAGES, case) {
            let Ok(made) = made else { panic!("test: {}: {device} did not fit it into a lent range", case.name) };
            let differing = reference.iter().zip(&made).filter(|(a, b)| a != b).count();
            assert_eq!((differing, made.len()), (0, reference.len()), "{} on {device}: {differing} floats differ", case.name);
        }
    }
}
// what this catches: a queued submission that reads outside the slot its holder keeps (the ring's other slots
// hold other bytes, and the slot starts off any page), writes other bits than the borrowed form, tells its
// landing before the device's work has ended, or hands back less than it was given (the second round queues
// what the first landed).
#[test]
fn every_device_lands_a_queued_fit_of_a_held_slot_on_the_references_bits() {
    for case in &CASES {
        let reference = proven(case).bits;
        for (device, made) in proof::queued_on_every_device(&PAGES, case, 2) {
            let Ok(made) = made else { panic!("test: {}: {device} did not land a queued fit", case.name) };
            assert_eq!(made.len(), 2, "{} on {device}: both rounds landed", case.name);
            for round in &made {
                let differing = reference.iter().zip(round).filter(|(a, b)| a != b).count();
                assert_eq!((differing, round.len()), (0, reference.len()), "{} on {device}: {differing} floats differ", case.name);
            }
        }
    }
}

// what this catches (Codex on #6632): a submission handed to its owner while the queue still borrows it. A
// device that completes at once (the CPU, a GPU faster than its caller) would land, and the owner reuse or free
// the destination, under a lent range still alive. The lent range's borrow ends first, then the landing is told.
#[test]
fn a_device_that_completes_at_once_lands_only_after_the_lent_range_is_let_go() {
    use proof::watched::{Order, Seen, Watched, WatchedPermit};
    struct Sink(Order);
    impl Landed<Watched, proof::Ringed> for Sink {
        fn landed(self, submission: Submission<Watched, proof::Ringed>, ran: Result<Ran, Refused>) {
            assert!(ran.is_ok(), "the watched device fitted it");
            self.0.saw(Seen::Landed);
            drop(submission); // its owner may free it at once: nothing may still borrow it
        }
    }
    let case = &CASES[0];
    let Ok((framed, target)) = case.layout() else { panic!("test: the case lays out") };
    let (Ok(fitting), Ok(frame)) = (Fitting::new(&PAGES, framed, target), case.frame(&PAGES)) else { panic!("test: the case plans") };
    let Ok(source) = proof::ringed(&PAGES, &frame, 4160) else { panic!("test: the ring holds the frame") };
    let (Ok(fit), Ok(region)) = (Watched.fit(), PAGES.region(fitting.fitted_bytes())) else { panic!("test: the watched device fits") };
    let order = Order::default();
    let into = WatchedPermit { region, order: order.clone() };
    assert!(fit.queue(&Watched, Submission::one(source, fitting, into), Sink(order.clone())).is_ok(), "queued");
    assert_eq!(order.seen(), [Seen::LentReleased, Seen::Landed], "the borrow of the lent range ends before its owner has it back");
}

// what this catches: a submission refused before any device work that keeps anything it was given, or tells
// its landing: the holder would lose its frame, the cache its plan, the engine its input, to a fit that never ran.
#[test]
fn a_submission_refused_before_any_work_comes_back_whole_and_untold() {
    let case = &CASES[0];
    let Ok((framed, target)) = case.layout() else { panic!("test: the case lays out") };
    let (Ok(fitting), Ok(frame)) = (Fitting::new(&PAGES, framed, target), case.frame(&PAGES)) else { panic!("test: the case plans") };
    let Ok(source) = proof::ringed(&PAGES, &frame, 4160) else { panic!("test: the ring holds the frame") };
    let (Ok(fit), Ok(short)) = (Cpu.fit(), PAGES.region(64)) else { panic!("test: the reference device fits") };
    let given = (source.keeper().len(), fitting.fitted_bytes(), short.len());
    let (tell, told) = std::sync::mpsc::channel();
    let Err(unqueued) = fit.queue(&Cpu, Submission::one(source, fitting, short), proof::Told(tell)) else {
        panic!("test: a destination shorter than the fitted frame is refused");
    };
    assert!(matches!(unqueued.refused, FitRefused::FittedShort { .. }), "refused for what was short: {:?}", unqueued.refused);
    let [One { fitting, into }] = unqueued.submission.fits.as_slice() else { panic!("test: its one fit comes back") };
    assert_eq!((unqueued.submission.source.keeper().len(), fitting.fitted_bytes(), into.len()), given, "everything given comes back");
    drop(unqueued.landed);
    assert!(told.recv().is_err(), "a refused submission tells no landing");
}

// what this catches: a view over a range that is not inside its mapping, which would bind a kernel to bytes
// nobody holds.
#[test]
fn a_view_names_only_a_range_inside_its_mapping() {
    let Ok(region) = PAGES.region(4096) else { panic!("test: a page") };
    let (base, len) = (region.as_ptr(), region.len());
    // SAFETY: the region outlives every view made here and nothing writes it
    let made = |held: std::ops::Range<usize>| unsafe { crate::View::new(base, len, held) };
    assert_eq!(made(64..len).map(|view| view.len()).ok(), Some(len - 64)); // ok: the refusal is asserted below
    assert!(matches!(made(64..len + 1), Err(Refused::NotAddressable(crate::NotAddressable::PastItsMapping))), "past the mapping's end");
    let (start, end) = (128, 64);
    assert!(matches!(made(start..end), Err(Refused::NotAddressable(crate::NotAddressable::PastItsMapping))), "a range that ends before it starts");
}

// what this catches: a luma plan made for a surface with no luma plane, found by a size or a target it was not
// made for, or handed to the native graph that takes projector fits.
#[test]
fn a_luma_plan_is_refused_where_it_cannot_be_what_was_asked() -> Result<(), Box<dyn std::error::Error>> {
    let size = |wide: u32, tall: u32| NonZeroU32::new(wide).zip(NonZeroU32::new(tall)).ok_or("test: a size");
    let (packed, _) = CASES[0].layout()?;
    assert!(matches!(Plan::luma(&PAGES, packed, size(8, 8)?), Err(FitRefused::LumaOfPacked)));
    let (framed, target) = CASES[5].layout()?;
    let luma = Plan::luma(&PAGES, framed, size(64, 36)?)?;
    assert!(luma.is_luma_for(&framed, size(64, 36)?) && !luma.is_luma_for(&framed, size(64, 37)?) && !luma.is_for(&framed, &target));
    assert_eq!(luma.fitted_bytes(), 64 * 36, "one byte a pixel");
    let lent = native::Ranges { source: usize::MAX, working: usize::MAX, destination: usize::MAX };
    assert!(matches!(luma.passes(lent), Err(FitRefused::LumaNotNative)));
    Ok(())
}
