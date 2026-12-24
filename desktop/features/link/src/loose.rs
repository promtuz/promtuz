//! Loose blocks that keep moving around the account's picture. Chats grow out of them.

use gpui::Bounds;
use gpui::Pixels;
use gpui::Point;
use gpui::Rgba;
use gpui::SpringConfig;
use gpui::SpringState;
use gpui::Window;
use gpui::fill;
use gpui::point;
use gpui::px;
use gpui::size;
use ui::noise;

const ACROSS: usize = 39;
const DOWN: usize = 29;
const STEP: f32 = 11.;
const SPRING: SpringConfig = SpringConfig::new(190., 20., 1.);

/// Where the blocks are until they spread out, from the middle of the picture.
pub const NEAR: (f32, f32) = (62., 90.);
/// The titles start below this.
const LOW: f32 = 70.;

/// The most chats that show.
pub const CHATS: usize = 5;
pub const CHAT: f32 = 52.;
/// Seconds between a cluster gathering and its chat.
const GATHER: f32 = 0.5;

/// Where `count` chats go around the picture, most recent first.
pub fn places(count: usize) -> &'static [(f32, f32)] {
    const ALL: [(f32, f32); 5] = [(-172., -6.), (-112., -94.), (0., -124.), (112., -94.), (172., -6.)];
    match count {
        0 => &[],
        1 => &[ALL[2]],
        2 => &[ALL[1], ALL[3]],
        3 => &[ALL[1], ALL[2], ALL[3]],
        4 => &[ALL[0], ALL[1], ALL[3], ALL[4]],
        _ => &ALL,
    }
}

/// Seconds from the chats arriving until one shows.
pub fn delay(index: usize) -> f32 {
    GATHER + index as f32 * 0.32 - (index * index) as f32 * 0.015
}

pub struct Loose {
    /// The size of each.
    blocks: Vec<SpringState>,
    clock:  f32,
}

impl Default for Loose {
    fn default() -> Self {
        Self { blocks: vec![SpringState::default(); ACROSS * DOWN], clock: 0. }
    }
}

impl Loose {
    /// `shown` lets the blocks in, `wide` spreads them out. `chats` are their middles, each with
    /// the seconds since it showed, negative before.
    pub fn step(&mut self, dt: f32, still: bool, shown: f32, wide: f32, chats: &[(Point<f32>, f32)]) {
        self.clock += dt;
        for (i, block) in self.blocks.iter_mut().enumerate() {
            let at = place(i);
            let out = reach(at);
            let turn = (self.clock / 1.1 + noise(i, 7)) as usize;
            let roll = noise(i, turn + 11);
            let near = match out > NEAR.0 && out < NEAR.1 {
                true if roll < 0.45 => 0.62,
                true => 0.18,
                false => 0.,
            };
            let thin = |far: f32| (-(out - NEAR.0) / far).exp();
            let far = match out > NEAR.0 && at.y < LOW {
                true if roll < 0.5 * thin(60.) => 0.6,
                true if roll < 0.75 * thin(75.) => 0.18,
                _ => 0.,
            };
            let mut target = near + (far - near) * wide;
            for (chat, age) in chats {
                if *age > -GATHER && reach(at - *chat) < 30. {
                    target = if *age < 0. { 0.7 } else { 0. };
                }
            }
            if noise(i, 5) >= shown {
                target = 0.;
            }
            *block = match SPRING.step(*block, target, dt) {
                _ if still => SpringState { position: target, velocity: 0. },
                next if next.position < 0. => SpringState::default(),
                next => next,
            };
        }
    }

    pub fn paint(&self, middle: Point<Pixels>, color: Rgba, window: &mut Window) {
        window.paint_layer(|window| {
            for (i, block) in self.blocks.iter().enumerate().filter(|(_, block)| block.position > 0.03) {
                let side = px(STEP * block.position);
                let quad = fill(Bounds::centered_at(middle + place(i).map(px), size(side, side)), color);
                window.paint_quad(quad.corner_radii(side * 0.36));
            }
        });
    }
}

fn place(i: usize) -> Point<f32> {
    let from = |v: usize, count: usize| (v as f32 - (count / 2) as f32) * STEP;
    point(from(i % ACROSS, ACROSS), from(i / ACROSS, DOWN))
}

/// Distance from the middle in squircles, so the blocks follow the picture's outline.
fn reach(at: Point<f32>) -> f32 {
    (at.x.abs().powf(3.4) + at.y.abs().powf(3.4)).powf(1. / 3.4)
}
