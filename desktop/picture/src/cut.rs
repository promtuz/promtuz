//! Finds what a picture is of, and follows rough strokes that say what belongs to it.

use std::sync::LazyLock;

use anyhow::Context as _;
use anyhow::Result;
use image::GrayImage;
use image::Luma;
use image::RgbaImage;
use image::imageops;
use image::imageops::FilterType;
use rten::Model;
use rten_tensor::NdTensor;
use rten_tensor::prelude::*;

/// The model takes pictures that wide and tall.
const N: usize = 320;
/// How often what is next to each other is evened out.
const ROUNDS: usize = 250;

static MODEL: LazyLock<Option<Model>> = LazyLock::new(|| Model::load_static_slice(include_bytes!("../u2netp.onnx")).ok());

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Rough: what is like it goes the same way.
    Keep,
    Remove,
    /// Exact.
    Erase,
    Restore,
}

/// As parts of the picture. `wide` is a part of its longer side.
#[derive(Clone, PartialEq, Debug)]
pub struct Stroke {
    pub kind: Kind,
    pub wide: f32,
    pub line: Vec<[f32; 2]>,
}

impl Stroke {
    pub fn is_rough(&self) -> bool {
        matches!(self.kind, Kind::Keep | Kind::Remove)
    }
}

/// What the model made of a picture.
pub struct Guess {
    colors: Vec<[f32; 3]>,
    sure:   Vec<f32>,
}

impl Guess {
    /// Blocks.
    pub fn new(picture: &RgbaImage) -> Result<Self> {
        let model = MODEL.as_ref().context("no model")?;
        let mut flat = picture.clone();
        // What can't be seen has a colour too.
        flat.pixels_mut().for_each(|it| {
            let seen = it.0[3] as f32 / 255.;
            it.0 = [0, 1, 2, 3].map(|i| if i == 3 { 255 } else { (it.0[i] as f32 * seen + 255. * (1. - seen)) as u8 });
        });
        let small = imageops::resize(&flat, N as u32, N as u32, FilterType::Triangle);
        let (mean, spread) = ([0.485, 0.456, 0.406], [0.229, 0.224, 0.225]);
        let input = NdTensor::<f32, 4>::from_fn([1, 3, N, N], |[_, c, y, x]| (small.get_pixel(x as u32, y as u32).0[c] as f32 / 255. - mean[c]) / spread[c]);
        let (from, to) = (model.input_ids().first().context("no input")?, model.output_ids().first().context("no output")?);
        let out = model.run(vec![(*from, input.view().into())], &[*to], None)?.pop().context("no output")?;
        let out: NdTensor<f32, 4> = out.try_into()?;
        let mut sure = out.to_vec();
        anyhow::ensure!(sure.len() == N * N, "another size");
        let (low, high) = sure.iter().fold((f32::MAX, f32::MIN), |(low, high), &it| (low.min(it), high.max(it)));
        sure.iter_mut().for_each(|it| *it = (*it - low) / (high - low).max(1e-6));
        Ok(Self { colors: small.pixels().map(|it| [0, 1, 2].map(|c| it.0[c] as f32)).collect(), sure })
    }
}

/// What to keep of a picture of this size, by the guess and the rough strokes. Blocks.
pub fn rough(guess: &Guess, strokes: &[Stroke], (wide, tall): (u32, u32)) -> GrayImage {
    let (colors, sure) = (&guess.colors, &guess.sure);
    // As wide and tall as the picture, so that strokes are as they were drawn.
    let mut marks = GrayImage::from_pixel(wide, tall, Luma([128]));
    strokes.iter().filter(|it| it.is_rough()).for_each(|it| paint(&mut marks, it));
    let mark: Vec<u8> = (0..N * N).map(|k| {
        let at = |i: usize, side: u32| ((i as f32 + 0.5) / N as f32 * side as f32) as u32;
        match marks.get_pixel(at(k % N, wide), at(k / N, tall)).0[0] {
            0..64 => 0,
            192.. => 255,
            _ => 128,
        }
    }).collect();
    let apart = |a: &[f32; 3], b: &[f32; 3]| (0..3).map(|c| (a[c] - b[c]).powi(2)).sum::<f32>();
    let colors_of = |is: &dyn Fn(usize) -> bool| {
        let all: Vec<_> = (0..N * N).filter(|&k| is(k)).map(|k| colors[k]).collect();
        all.iter().step_by((all.len() / 150).max(1)).copied().collect::<Vec<_>>()
    };
    let (mut keep, mut remove) = (colors_of(&|k| mark[k] == 255), colors_of(&|k| mark[k] == 0));
    // With only one kind of stroke, the other colours are what the model is sure of.
    if keep.is_empty() && !remove.is_empty() {
        keep = colors_of(&|k| mark[k] == 128 && sure[k] > 0.9);
    } else if remove.is_empty() && !keep.is_empty() {
        let edge = |k: usize| (k % N).min(N - 1 - k % N).min(k / N).min(N - 1 - k / N) < N / 20;
        remove = colors_of(&|k| mark[k] == 128 && sure[k] < 0.1 && edge(k) && keep.iter().all(|it| apart(it, &colors[k]) > 1600.));
    }
    let from = |all: &[[f32; 3]], it: &[f32; 3]| (all.iter().map(|one| apart(one, it)).fold(f32::MAX, f32::min).sqrt() + 4.).powi(2);
    let prior: Vec<f32> = (0..N * N).map(|k| {
        if keep.is_empty() || remove.is_empty() || sure[k] > 0.8 {
            return sure[k];
        }
        let (a, b) = (from(&keep, &colors[k]), from(&remove, &colors[k]));
        (b / (a + b)).max(sure[k]) * 0.7 + sure[k] * 0.3
    }).collect();
    // It spreads to what is beside it, hardly across an edge.
    let bond = |a: usize, b: usize| (-apart(&colors[a], &colors[b]) / 600.).exp() + 0.003;
    let right: Vec<f32> = (0..N * N).map(|k| if k % N < N - 1 { bond(k, k + 1) } else { 0. }).collect();
    let down: Vec<f32> = (0..N * N).map(|k| if k / N < N - 1 { bond(k, k + N) } else { 0. }).collect();
    let mut kept: Vec<f32> = (0..N * N).map(|k| if mark[k] == 128 { prior[k] } else { mark[k] as f32 / 255. }).collect();
    for _ in 0..ROUNDS {
        let mut most = 0_f32;
        for k in (0..N * N).filter(|&k| mark[k] == 128) {
            let (mut sum, mut all) = (0.02 * prior[k], 0.02);
            let mut add = |bond: f32, it: f32| (sum, all) = (sum + bond * it, all + bond);
            if k % N > 0 {
                add(right[k - 1], kept[k - 1]);
            }
            if k % N < N - 1 {
                add(right[k], kept[k + 1]);
            }
            if k >= N {
                add(down[k - N], kept[k - N]);
            }
            if k + N < N * N {
                add(down[k], kept[k + N]);
            }
            let by = 1.6 * (sum / all - kept[k]);
            kept[k] += by;
            most = most.max(by.abs());
        }
        if most < 0.004 {
            break;
        }
    }
    let small = GrayImage::from_fn(N as u32, N as u32, |x, y| {
        let it = ((kept[y as usize * N + x as usize] - 0.3) / 0.4).clamp(0., 1.);
        Luma([(it * it * (3. - 2. * it) * 255.) as u8])
    });
    imageops::resize(&small, wide, tall, FilterType::Triangle)
}

/// Draws a stroke into what is kept.
pub fn paint(kept: &mut GrayImage, stroke: &Stroke) {
    let size = [kept.width() as f32, kept.height() as f32];
    let radius = (stroke.wide * size[0].max(size[1]) / 2.).max(0.5);
    let to = if matches!(stroke.kind, Kind::Keep | Kind::Restore) { 255. } else { 0. };
    let line: Vec<_> = stroke.line.iter().map(|at| [at[0] * size[0], at[1] * size[1]]).collect();
    for part in line.windows(2).chain((line.len() == 1).then_some(&line[..])) {
        let (a, b) = (part[0], part[part.len() - 1]);
        let along = [b[0] - a[0], b[1] - a[1]];
        let long = along[0] * along[0] + along[1] * along[1];
        let side = |i: usize| {
            let (low, high) = (a[i].min(b[i]) - radius - 1., a[i].max(b[i]) + radius + 1.);
            low.clamp(0., size[i]) as u32..high.clamp(0., size[i]) as u32
        };
        for y in side(1) {
            for x in side(0) {
                let at = [x as f32 + 0.5 - a[0], y as f32 + 0.5 - a[1]];
                let far = if long > 0. { ((at[0] * along[0] + at[1] * along[1]) / long).clamp(0., 1.) } else { 0. };
                let apart = (at[0] - far * along[0]).hypot(at[1] - far * along[1]);
                let cover = (radius + 0.5 - apart).clamp(0., 1.);
                let it = &mut kept.get_pixel_mut(x, y).0[0];
                // Where two parts of a line meet, the softer edge of one doesn't undo the other.
                let new = *it as f32 + (to - *it as f32) * cover;
                *it = new.round() as u8;
            }
        }
    }
}
