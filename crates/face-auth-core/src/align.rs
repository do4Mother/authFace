//! Straightens a face and crops everything else away.
//!
//! The recogniser compares whatever picture it is given. Handed the whole
//! frame, it mostly matches the room.

use crate::capture::IrFrame;

/// Five points on a face, as x and y in frame pixels: left eye, right eye,
/// nose, left and right corner of the mouth, as seen in the picture.
pub type Landmarks = [[f32; 2]; 5];

const CROP_SIZE: u32 = 112;

/// Where the recogniser expects those points in its 112x112 input. These are
/// the positions it was trained with (InsightFace's ArcFace template).
pub const TEMPLATE: Landmarks = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];

/// A smaller face has too little detail left to tell people apart.
const MIN_EYE_DISTANCE: f32 = 20.0;

/// Whether a face with these landmarks can be cropped from a frame of this size.
pub fn usable(landmarks: &Landmarks, width: u32, height: u32) -> bool {
    // NaN fails both comparisons.
    let inside = |&[x, y]: &[f32; 2]| {
        (0.0..width as f32).contains(&x) && (0.0..height as f32).contains(&y)
    };
    let [[lx, ly], [rx, ry], ..] = *landmarks;
    landmarks.iter().all(inside) && (rx - lx).hypot(ry - ly) >= MIN_EYE_DISTANCE
}

/// Turn, scale and crop `frame` so that `landmarks` land on [`TEMPLATE`].
///
/// The arithmetic here defines what an enrolled embedding means; changing it
/// invalidates every template already on disk.
pub fn align_face(frame: &IrFrame, landmarks: &Landmarks) -> anyhow::Result<IrFrame> {
    anyhow::ensure!(
        frame.data.len() >= frame.width as usize * frame.height as usize,
        "frame holds {} samples, too few for {}x{}",
        frame.data.len(),
        frame.width,
        frame.height
    );
    anyhow::ensure!(
        usable(landmarks, frame.width, frame.height),
        "face landmarks are not usable: {landmarks:?}"
    );

    // Least-squares similarity transform from crop to frame. Sampling the frame
    // for each crop pixel leaves no holes.
    let ([tx, ty], [fx, fy]) = (mean(&TEMPLATE), mean(landmarks));
    let (mut a, mut b, mut spread) = (0.0, 0.0, 0.0);
    for ([u, v], [x, y]) in TEMPLATE.iter().zip(landmarks) {
        let (u, v, x, y) = (u - tx, v - ty, x - fx, y - fy);
        a += u * x + v * y;
        b += u * y - v * x;
        spread += u * u + v * v;
    }
    let (a, b) = (a / spread, b / spread);

    let mut data = Vec::with_capacity((CROP_SIZE * CROP_SIZE) as usize);
    for y in 0..CROP_SIZE {
        for x in 0..CROP_SIZE {
            let (u, v) = (x as f32 - tx, y as f32 - ty);
            data.push(sample(frame, a * u - b * v + fx, b * u + a * v + fy));
        }
    }
    Ok(IrFrame { data, width: CROP_SIZE, height: CROP_SIZE })
}

fn mean(points: &Landmarks) -> [f32; 2] {
    let sum = points.iter().fold([0.0, 0.0], |[x, y], p| [x + p[0], y + p[1]]);
    sum.map(|v| v / points.len() as f32)
}

/// The frame's value between pixels. Black outside the frame.
fn sample(frame: &IrFrame, x: f32, y: f32) -> u16 {
    let (left, top) = (x.floor(), y.floor());
    let (dx, dy) = (x - left, y - top);
    let pixel = |x: f32, y: f32| {
        if x < 0.0 || y < 0.0 || x >= frame.width as f32 || y >= frame.height as f32 {
            return 0.0;
        }
        frame.data[y as usize * frame.width as usize + x as usize] as f32
    };
    let upper = pixel(left, top) * (1.0 - dx) + pixel(left + 1.0, top) * dx;
    let lower = pixel(left, top + 1.0) * (1.0 - dx) + pixel(left + 1.0, top + 1.0) * dx;
    (upper * (1.0 - dy) + lower * dy).round() as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of 8-bit values, widened the way `capture_frame` does.
    fn frame(width: u32, height: u32, value: impl Fn(f32, f32) -> f32) -> IrFrame {
        let data = (0..width * height)
            .map(|i| value((i % width) as f32, (i / width) as f32).clamp(0.0, 255.0) as u16 * 257)
            .collect();
        IrFrame { data, width, height }
    }

    fn moved(scale: f32, dx: f32, dy: f32) -> Landmarks {
        TEMPLATE.map(|[x, y]| [x * scale + dx, y * scale + dy])
    }

    fn at(frame: &IrFrame, x: u32, y: u32) -> i32 {
        frame.data[(y * frame.width + x) as usize] as i32
    }

    /// Smooth, and different in every direction.
    fn pattern(x: f32, y: f32) -> f32 {
        128.0 + 60.0 * (x / 17.0).sin() + 50.0 * (y / 23.0).cos()
    }

    #[test]
    fn template_landmarks_give_an_unchanged_crop() {
        let f = frame(200, 200, |x, y| x / 2.0 + y / 2.0);
        let crop = align_face(&f, &TEMPLATE).unwrap();
        assert_eq!((crop.width, crop.height, crop.data.len()), (112, 112, 112 * 112));
        for y in 0..112 {
            for x in 0..112 {
                assert!((at(&crop, x, y) - at(&f, x, y)).abs() <= 257, "at {x},{y}");
            }
        }
    }

    #[test]
    fn scale_and_shift_are_undone() {
        let f = frame(400, 400, |x, y| (x + y) / 4.0);
        let crop = align_face(&f, &moved(2.0, 50.0, 30.0)).unwrap();
        for y in 0..112 {
            for x in 0..112 {
                let want = at(&f, 2 * x + 50, 2 * y + 30);
                assert!((at(&crop, x, y) - want).abs() <= 2 * 257, "at {x},{y}");
            }
        }
    }

    #[test]
    fn rotation_is_undone() {
        let (sin, cos) = 20f32.to_radians().sin_cos();
        let c = 150.0;
        let turn = |x: f32, y: f32, s: f32| {
            let (u, v) = (x - c, y - c);
            [cos * u - s * v + c, s * u + cos * v + c]
        };
        let straight = moved(1.0, 94.0, 94.0);
        let turned = straight.map(|[x, y]| turn(x, y, sin));
        let f = frame(300, 300, pattern);
        let g = frame(300, 300, |x, y| {
            let [u, v] = turn(x, y, -sin);
            pattern(u, v)
        });

        let a = align_face(&f, &straight).unwrap();
        let b = align_face(&g, &turned).unwrap();
        let total: i64 = a.data.iter().zip(&b.data).map(|(&p, &q)| (p as i64 - q as i64).abs()).sum();
        let mean = total / a.data.len() as i64;
        assert!(mean < 3 * 257, "mean difference {mean}");
    }

    #[test]
    fn the_room_does_not_change_the_crop() {
        let landmarks = moved(1.0, 100.0, 60.0);
        let room = frame(640, 360, pattern);
        let mut other = frame(640, 360, pattern);
        let mut random = 1u32;
        for y in 0..360 {
            for x in 0..640 {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if !(99..=213).contains(&x) || !(59..=173).contains(&y) {
                    other.data[y * 640 + x] = (random >> 24) as u16 * 257;
                }
            }
        }
        assert_ne!(room.data, other.data);
        assert_eq!(
            align_face(&room, &landmarks).unwrap().data,
            align_face(&other, &landmarks).unwrap().data
        );
    }

    #[test]
    fn area_outside_the_frame_is_black() {
        let f = frame(200, 200, |_, _| 200.0);
        let crop = align_face(&f, &moved(1.0, -30.0, 0.0)).unwrap();
        for y in 0..112 {
            assert!((0..29).all(|x| at(&crop, x, y) == 0), "row {y}");
        }
        assert_eq!(at(&crop, 60, 60), 200 * 257);
    }

    #[test]
    fn unusable_landmarks_are_refused() {
        let f = frame(200, 200, pattern);
        assert!(usable(&TEMPLATE, 200, 200));

        let with = |i: usize, point: [f32; 2]| {
            let mut l = TEMPLATE;
            l[i] = point;
            l
        };
        let [ex, ey] = TEMPLATE[0];
        for (name, landmarks) in [
            ("NaN", with(2, [f32::NAN, 70.0])),
            ("left of the frame", with(3, [-1.0, 90.0])),
            ("right of the frame", with(4, [200.0, 90.0])),
            ("eyes too close", with(1, [ex + 19.0, ey])),
            ("one point", [[50.0, 50.0]; 5]),
        ] {
            assert!(!usable(&landmarks, 200, 200), "{name}");
            assert!(align_face(&f, &landmarks).is_err(), "{name}");
        }
    }

    #[test]
    fn short_frame_is_refused() {
        let f = IrFrame { data: vec![0; 10], width: 200, height: 200 };
        assert!(align_face(&f, &TEMPLATE).is_err());
    }
}
