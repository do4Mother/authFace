use tract_ndarray::ArrayViewD;
use tract_onnx::pb;
use tract_onnx::prelude::*;

use crate::align::{usable, Landmarks};
use crate::capture::IrFrame;

// Frame-quality gates, expressed in 8-bit-equivalent units so the numbers can
// be compared against what `cargo run --example frame-stats` prints.
//
// Measured on the reference ASUS IR sensor:
//   illuminated frames   mean 48-96,  variance  82-317
//   dark (strobe off)    mean 1.8-8,  variance 3.4-39
//
// The old gate was a variance floor of 100_000 in the u16 domain, which is a
// variance of 1.5 in these units — low enough that the dark frames passed it
// and were then histogram-equalised into a grey noise field.
const MIN_FRAME_MEAN_8BIT: f64 = 12.0;
const MIN_FRAME_VARIANCE_8BIT: f64 = 20.0;

/// Samples are u16 but carry 8-bit data widened by 257 (see `capture_frame`).
const U16_PER_8BIT: f64 = 257.0;

/// Why a frame was rejected before inference.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FrameQuality {
    Ok,
    Empty,
    /// Almost certainly an unlit frame from a strobing IR illuminator.
    TooDark { mean_8bit: f64 },
    /// Uniform field — a covered lens, or a wall.
    TooFlat { variance_8bit: f64 },
}

impl std::fmt::Display for FrameQuality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameQuality::Ok => write!(f, "ok"),
            FrameQuality::Empty => write!(f, "empty frame"),
            FrameQuality::TooDark { mean_8bit } => write!(
                f,
                "too dark (mean {mean_8bit:.1}/255, need {MIN_FRAME_MEAN_8BIT}) \
                 — unlit frame, or the IR illuminator is not firing"
            ),
            FrameQuality::TooFlat { variance_8bit } => write!(
                f,
                "too flat (variance {variance_8bit:.1}, need {MIN_FRAME_VARIANCE_8BIT}) \
                 — lens covered, or nothing in view"
            ),
        }
    }
}

const INPUT_WIDTH: usize = 640;
const INPUT_HEIGHT: usize = 384;

/// The model looks for faces on three grids, with cells this many pixels apart.
const STRIDES: [usize; 3] = [8, 16, 32];
/// Candidates per grid cell.
const ANCHORS: usize = 2;
/// Scores, boxes and landmarks for each grid.
const OUTPUTS: usize = 3 * STRIDES.len();

/// Boxes that overlap by more than this are the same face.
const SAME_FACE_IOU: f32 = 0.4;

/// A blank picture scores at most 0.05 when the model runs correctly, and 1.00
/// when it does not.
const BLANK_SCORE_LIMIT: f32 = 0.3;

type Model = TypedRunnableModel<TypedModel>;

/// A face, in frame pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    pub score: f32,
    /// Left, top, right, bottom.
    pub bbox: [f32; 4],
    pub landmarks: Landmarks,
}

impl Face {
    fn area(&self) -> f32 {
        let [left, top, right, bottom] = self.bbox;
        (right - left).max(0.0) * (bottom - top).max(0.0)
    }

    fn overlap(&self, other: &Face) -> f32 {
        let (a, b) = (self.bbox, other.bbox);
        let width = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
        let height = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
        let shared = width * height;
        shared / (self.area() + other.area() - shared).max(f32::EPSILON)
    }
}

pub struct FaceDetector {
    model: Model,
    threshold: f32,
}

impl FaceDetector {
    pub fn new(model_path: &str, threshold: f32) -> anyhow::Result<Self> {
        Ok(Self { model: load(model_path, true)?, threshold })
    }

    /// The largest face in the frame that can be cropped.
    ///
    /// Takes the frame as captured, without contrast equalisation.
    pub fn find_face(&self, frame: &IrFrame) -> anyhow::Result<Option<Face>> {
        Ok(largest(self.find_faces(frame)?))
    }

    /// Every face in the frame that can be cropped.
    pub fn find_faces(&self, frame: &IrFrame) -> anyhow::Result<Vec<Face>> {
        let outputs = self.model.run(tvec!(detector_input(frame)?.into_tvalue()))?;
        let faces = decode(&views(&outputs)?, input_scale(frame.width, frame.height), self.threshold)?;
        Ok(distinct(faces, frame.width, frame.height))
    }
}

fn load(model_path: &str, correct_resize: bool) -> anyhow::Result<Model> {
    if !std::path::Path::new(model_path).exists() {
        anyhow::bail!("face detector model not found at {model_path}");
    }
    let onnx = onnx();
    let mut proto = onnx.proto_model_for_path(model_path)?;
    if correct_resize {
        use_fixed_resize_scale(&mut proto, model_path)?;
    }
    let mut model = onnx.model_for_proto_model(&proto)?.with_input_fact(
        0,
        InferenceFact::dt_shape(f32::datum_type(), tvec!(1, 3, INPUT_HEIGHT, INPUT_WIDTH)),
    )?;
    // The file declares output sizes for a square input, which this is not.
    for i in 0..OUTPUTS {
        model = model.with_output_fact(i, Default::default())?;
    }
    let model = model.into_optimized()?.into_runnable()?;

    // The fault below gives wrong scores and no error. Should an update of the
    // runtime bring something like it back, every picture would hold a face.
    let outputs = model.run(tvec!(input_tensor(|_, _| 0.0).into_tvalue()))?;
    let blank = decode(&views(&outputs)?, 1.0, BLANK_SCORE_LIMIT)?;
    anyhow::ensure!(
        blank.is_empty(),
        "face detector reports a face in a blank picture; refusing to use it"
    );
    Ok(model)
}

/// Give the model's two `Resize` steps a fixed scale of 2.
///
/// They compute their output size from other layers. tract 0.21.10 gets that
/// wrong without an error, after which every score is 1. The result for this
/// input size is always twice the size, so the change is exact.
fn use_fixed_resize_scale(proto: &mut pb::ModelProto, model_path: &str) -> anyhow::Result<()> {
    const SCALE: &str = "authface_resize_scale";
    let mut corrected = 0;
    if let Some(graph) = proto.graph.as_mut() {
        for node in graph.node.iter_mut().filter(|n| n.op_type == "Resize") {
            node.input.truncate(2);
            node.input.push(SCALE.to_string());
            corrected += 1;
        }
        graph.initializer.push(pb::TensorProto {
            name: SCALE.to_string(),
            dims: vec![4],
            data_type: pb::tensor_proto::DataType::Float as i32,
            float_data: vec![1.0, 1.0, 2.0, 2.0],
            ..Default::default()
        });
    }
    anyhow::ensure!(
        corrected == 2,
        "{model_path} is not the face detector this version needs; run deploy.sh and \
         remove detector_model_path from /etc/face-auth.toml"
    );
    Ok(())
}

fn views(outputs: &[TValue]) -> anyhow::Result<Vec<ArrayViewD<'_, f32>>> {
    outputs.iter().map(|o| Ok(o.to_array_view::<f32>()?)).collect()
}

/// How much a frame is enlarged to fit the model's input.
fn input_scale(width: u32, height: u32) -> f32 {
    (INPUT_WIDTH as f32 / width as f32).min(INPUT_HEIGHT as f32 / height as f32)
}

/// The frame at the top left of the model's input, with black in the rest.
fn detector_input(frame: &IrFrame) -> anyhow::Result<Tensor> {
    let picture = crate::preprocess::frame_to_luma16(frame)?;
    let scale = input_scale(frame.width, frame.height);
    let fit = |size: u32, limit: usize| {
        ((size as f32 * scale).round() as u32).clamp(1, limit as u32)
    };
    let picture = image::imageops::resize(
        &picture,
        fit(frame.width, INPUT_WIDTH),
        fit(frame.height, INPUT_HEIGHT),
        image::imageops::FilterType::Triangle,
    );
    Ok(input_tensor(|x, y| {
        picture
            .get_pixel_checked(x as u32, y as u32)
            .map_or(0.0, |p| p.0[0] as f32 / U16_PER_8BIT as f32)
    }))
}

/// The model's input from 8-bit grey values by x and y.
fn input_tensor(grey: impl Fn(usize, usize) -> f32) -> Tensor {
    tract_ndarray::Array4::from_shape_fn((1, 3, INPUT_HEIGHT, INPUT_WIDTH), |(_, _, y, x)| {
        (grey(x, y) - 127.5) / 128.0
    })
    .into()
}

/// Every candidate that reaches `threshold`, in frame pixels.
fn decode(
    outputs: &[ArrayViewD<f32>],
    scale: f32,
    threshold: f32,
) -> anyhow::Result<Vec<Face>> {
    // Check before indexing, which panics: this runs during a login.
    anyhow::ensure!(
        outputs.len() == OUTPUTS,
        "face detector has {} outputs, expected {OUTPUTS}",
        outputs.len()
    );
    let mut faces = Vec::new();
    for (level, stride) in STRIDES.into_iter().enumerate() {
        let columns = INPUT_WIDTH / stride;
        let rows = ANCHORS * columns * (INPUT_HEIGHT / stride);
        let [scores, boxes, points] = [0, 1, 2].map(|kind| &outputs[level + kind * STRIDES.len()]);
        for (output, width) in [(scores, 1), (boxes, 4), (points, 10)] {
            anyhow::ensure!(
                output.shape() == [rows, width],
                "unexpected face detector output shape {:?}, expected [{rows}, {width}]",
                output.shape()
            );
        }

        for row in 0..rows {
            let score = scores[[row, 0]];
            if !score.is_finite() || score < threshold {
                continue;
            }
            let cell = row / ANCHORS;
            let centre = [(cell % columns * stride) as f32, (cell / columns * stride) as f32];
            let place = |axis: usize, offset: f32| (centre[axis] + offset * stride as f32) / scale;
            let bbox = [
                place(0, -boxes[[row, 0]]),
                place(1, -boxes[[row, 1]]),
                place(0, boxes[[row, 2]]),
                place(1, boxes[[row, 3]]),
            ];
            if !bbox.iter().all(|v| v.is_finite()) {
                continue;
            }
            let landmarks = std::array::from_fn(|i| {
                [place(0, points[[row, 2 * i]]), place(1, points[[row, 2 * i + 1]])]
            });
            faces.push(Face { score, bbox, landmarks });
        }
    }
    Ok(faces)
}

/// The best candidate for each face.
fn distinct(mut faces: Vec<Face>, width: u32, height: u32) -> Vec<Face> {
    faces.retain(|f| usable(&f.landmarks, width, height));
    faces.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut distinct: Vec<Face> = Vec::new();
    for face in faces {
        if distinct.iter().all(|kept| kept.overlap(&face) <= SAME_FACE_IOU) {
            distinct.push(face);
        }
    }
    distinct
}

fn largest(faces: Vec<Face>) -> Option<Face> {
    faces.into_iter().max_by(|a, b| a.area().total_cmp(&b.area()))
}

/// Cheap "is this frame worth running inference on" check.
///
/// Accumulates in f64: a 640x400 frame sums ~256k terms of up to 4.3e9, well
/// past what f32's ~7 significant digits can carry.
pub fn assess_frame(frame: &IrFrame) -> FrameQuality {
    if frame.data.is_empty() {
        return FrameQuality::Empty;
    }
    let len = frame.data.len() as f64;
    let mean = frame.data.iter().map(|&v| v as f64).sum::<f64>() / len;
    let variance: f64 = frame
        .data
        .iter()
        .map(|&v| {
            let d = v as f64 - mean;
            d * d
        })
        .sum::<f64>()
        / len;

    let mean_8bit = mean / U16_PER_8BIT;
    let variance_8bit = variance / (U16_PER_8BIT * U16_PER_8BIT);

    if mean_8bit < MIN_FRAME_MEAN_8BIT {
        return FrameQuality::TooDark { mean_8bit };
    }
    if variance_8bit < MIN_FRAME_VARIANCE_8BIT {
        return FrameQuality::TooFlat { variance_8bit };
    }
    FrameQuality::Ok
}

pub fn raw_frame_has_content(frame: &IrFrame) -> bool {
    assess_frame(frame) == FrameQuality::Ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choose(faces: Vec<Face>, width: u32, height: u32) -> Option<Face> {
        largest(distinct(faces, width, height))
    }
    use tract_ndarray::ArrayD;

    /// Build a frame from 8-bit values, widened the way `capture_frame` does.
    fn frame8(values: Vec<u8>, width: u32, height: u32) -> IrFrame {
        IrFrame {
            data: values.into_iter().map(|v| v as u16 * 257).collect(),
            width,
            height,
        }
    }

    #[test]
    fn empty_frame_is_rejected() {
        assert_eq!(assess_frame(&frame8(vec![], 0, 0)), FrameQuality::Empty);
    }

    #[test]
    fn covered_lens_is_too_flat() {
        // Uniform mid-grey: bright enough, but no structure at all.
        let q = assess_frame(&frame8(vec![128; 1024], 32, 32));
        assert!(matches!(q, FrameQuality::TooFlat { .. }), "got {q:?}");
    }

    #[test]
    fn unlit_strobe_frame_is_too_dark() {
        // Modelled on a real unlit frame from the reference sensor, which
        // measured mean 8.0 and variance 38 in 8-bit units. Values 0..=16 give
        // mean 8.0, variance 24 — dark, but with *more* than enough variance to
        // clear the old variance-only gate, which is exactly why those frames
        // reached histogram equalisation and became a grey noise field.
        let data: Vec<u8> = (0..1024).map(|i| (i % 17) as u8).collect();
        let q = assess_frame(&frame8(data, 32, 32));
        assert!(matches!(q, FrameQuality::TooDark { .. }), "got {q:?}");

        // The old gate: variance > 100_000 in the u16 domain. Confirm this
        // frame would have sailed through it, so the test documents the bug.
        let frame = frame8((0..1024).map(|i| (i % 17) as u8).collect(), 32, 32);
        let len = frame.data.len() as f64;
        let mean = frame.data.iter().map(|&v| v as f64).sum::<f64>() / len;
        let var_u16 =
            frame.data.iter().map(|&v| (v as f64 - mean).powi(2)).sum::<f64>() / len;
        assert!(var_u16 > 100_000.0, "u16 variance was {var_u16}");
    }

    #[test]
    fn illuminated_frame_is_accepted() {
        // Mean ~64, plenty of structure — like a real lit frame.
        let data: Vec<u8> = (0..1024).map(|i| (i % 128) as u8).collect();
        assert_eq!(assess_frame(&frame8(data, 32, 32)), FrameQuality::Ok);
        assert!(raw_frame_has_content(&frame8(
            (0..1024).map(|i| (i % 128) as u8).collect(),
            32,
            32
        )));
    }

    #[test]
    fn brightness_alone_does_not_pass() {
        // A bright but featureless frame must still be rejected.
        let q = assess_frame(&frame8(vec![200; 1024], 32, 32));
        assert!(matches!(q, FrameQuality::TooFlat { .. }), "got {q:?}");
    }

    /// Outputs for a 640x384 input in which nothing is found.
    fn no_faces() -> Vec<ArrayD<f32>> {
        [1, 4, 10]
            .iter()
            .flat_map(|&columns| {
                STRIDES.map(|s| ArrayD::zeros(vec![2 * (384 / s) * (640 / s), columns]))
            })
            .collect()
    }

    fn decoded(outputs: &[ArrayD<f32>], scale: f32) -> anyhow::Result<Vec<Face>> {
        let views: Vec<_> = outputs.iter().map(|o| o.view()).collect();
        decode(&views, scale, 0.5)
    }

    /// One face at stride 16, row 5, column 7.
    fn one_face() -> Vec<ArrayD<f32>> {
        let mut outputs = no_faces();
        let row = 2 * (5 * 40 + 7);
        outputs[1][[row, 0]] = 0.9;
        for (i, distance) in [1.0, 2.0, 3.0, 4.0].into_iter().enumerate() {
            outputs[4][[row, i]] = distance;
        }
        for i in 0..10 {
            outputs[7][[row, i]] = 0.5;
        }
        outputs
    }

    /// A face whose landmarks are spread over its box.
    fn face(score: f32, x: f32, y: f32, size: f32) -> Face {
        let point = |u: f32, v: f32| [x + u * size, y + v * size];
        Face {
            score,
            bbox: [x, y, x + size, y + size],
            landmarks: [
                point(0.2, 0.3),
                point(0.8, 0.3),
                point(0.5, 0.5),
                point(0.3, 0.8),
                point(0.7, 0.8),
            ],
        }
    }

    #[test]
    fn decodes_a_cell() {
        let faces = decoded(&one_face(), 1.0).unwrap();
        assert_eq!(faces.len(), 1);
        assert_eq!(faces[0].score, 0.9);
        assert_eq!(faces[0].bbox, [96.0, 48.0, 160.0, 144.0]);
        assert_eq!(faces[0].landmarks, [[120.0, 88.0]; 5]);
    }

    #[test]
    fn scale_is_undone() {
        let faces = decoded(&one_face(), 0.8).unwrap();
        for (got, want) in faces[0].bbox.iter().zip([120.0, 60.0, 200.0, 180.0]) {
            assert!((got - want).abs() < 0.01, "{:?}", faces[0].bbox);
        }
    }

    #[test]
    fn wrong_output_shapes_are_an_error() {
        let mut missing = no_faces();
        missing.pop();
        assert!(decoded(&missing, 1.0).is_err());

        let mut narrow = no_faces();
        narrow[8] = ArrayD::zeros(vec![480, 9]);
        assert!(decoded(&narrow, 1.0).is_err());
    }

    #[test]
    fn non_finite_scores_are_ignored() {
        let mut outputs = no_faces();
        outputs[0][[3, 0]] = f32::NAN;
        outputs[2][[4, 0]] = f32::INFINITY;
        assert!(decoded(&outputs, 1.0).unwrap().is_empty());
    }

    #[test]
    fn larger_face_wins() {
        let faces = vec![face(0.95, 10.0, 10.0, 50.0), face(0.6, 200.0, 100.0, 100.0)];
        assert_eq!(choose(faces, 640, 360).unwrap().score, 0.6);
    }

    #[test]
    fn best_score_wins_within_one_face() {
        let faces = vec![face(0.6, 100.0, 100.0, 104.0), face(0.8, 102.0, 102.0, 100.0)];
        assert_eq!(choose(faces, 640, 360).unwrap().score, 0.8);
    }

    #[test]
    fn two_faces_are_told_apart() {
        let one = vec![face(0.6, 100.0, 100.0, 104.0), face(0.8, 102.0, 102.0, 100.0)];
        assert_eq!(distinct(one.clone(), 640, 360).len(), 1);
        let two = [one, vec![face(0.6, 400.0, 100.0, 60.0)]].concat();
        assert_eq!(distinct(two, 640, 360).len(), 2);
    }

    #[test]
    fn face_without_usable_landmarks_is_skipped() {
        // Its eyes and mouth reach past the left edge.
        let cut_off = face(0.9, -100.0, 50.0, 200.0);
        let whole = face(0.7, 300.0, 100.0, 80.0);
        assert_eq!(choose(vec![cut_off.clone(), whole], 640, 360).unwrap().score, 0.7);
        assert!(choose(vec![cut_off], 640, 360).is_none());
        assert!(choose(vec![], 640, 360).is_none());
    }

    #[test]
    fn frames_of_other_sizes_fit() {
        for (width, height, want) in
            [(640, 480, 0.8), (340, 340, 384.0 / 340.0), (640, 360, 1.0)]
        {
            assert_eq!(input_scale(width, height), want, "{width}x{height}");
            let frame = IrFrame {
                data: vec![255 * 257; (width * height) as usize],
                width,
                height,
            };
            assert_eq!(detector_input(&frame).unwrap().shape(), &[1, 3, 384, 640]);
        }
    }

    #[test]
    fn short_frame_is_refused() {
        let frame = IrFrame { data: vec![0; 10], width: 640, height: 360 };
        assert!(detector_input(&frame).is_err());
    }

    fn test_model() -> String {
        let dir = std::env::var("FACE_AUTH_TEST_MODELS").expect("FACE_AUTH_TEST_MODELS");
        format!("{dir}/det_500m.onnx")
    }

    #[test]
    #[ignore = "needs FACE_AUTH_TEST_MODELS"]
    fn real_model_loads_and_sees_no_face_in_noise() {
        let detector = FaceDetector::new(&test_model(), 0.5).unwrap();
        let mut random = 1u32;
        let data = (0..640 * 360)
            .map(|_| {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (random >> 24) as u16 * 257
            })
            .collect();
        let frame = IrFrame { data, width: 640, height: 360 };
        assert!(detector.find_face(&frame).unwrap().is_none());
    }

    #[test]
    #[ignore = "needs FACE_AUTH_TEST_MODELS"]
    fn uncorrected_model_is_refused() {
        let error = load(&test_model(), false).err().expect("must be refused").to_string();
        assert!(error.contains("face in a blank picture"), "{error}");
    }
}
