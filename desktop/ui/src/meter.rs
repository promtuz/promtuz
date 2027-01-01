use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Instant;

use gpui::Hsla;
use gpui::Styled;
use gpui::TextAlign;
use gpui::Window;
use gpui::canvas;
use gpui::fill;
use gpui::point;
use gpui::px;
use gpui::size;

use crate::Theme;

/// Until the app quits.
pub static METER: AtomicBool = AtomicBool::new(false);

const KEPT: usize = 60;

thread_local!(static LAST: RefCell<VecDeque<f32>> = const { RefCell::new(VecDeque::new()) });

/// How long it took to draw the window, from `began` until this, which has to come last. It asks for no frames itself.
pub fn meter(began: Instant, window: &Window) -> Option<gpui::Canvas<()>> {
    METER.load(Ordering::Relaxed).then(|| {
        let theme = Theme::of(window);
        let shown = canvas(|_, _, _| (), move |bounds, _, window, cx| {
            let took = began.elapsed().as_secs_f32() * 1000.;
            let most = LAST.with_borrow_mut(|last| {
                last.push_back(took);
                last.drain(..last.len().saturating_sub(KEPT));
                last.iter().copied().fold(0., f32::max)
            });
            let text = format!("{took:.1} ms, slowest {most:.1}");
            let run = window.text_style().to_run(text.len());
            let run = gpui::TextRun { color: Hsla::from(theme.text), ..run };
            let line = window.text_system().shape_line(text.into(), px(12.), &[run], None);
            let at = point(bounds.right() - line.width() - px(20.), bounds.bottom() - px(28.));
            window.paint_quad(fill(gpui::Bounds::new(at - point(px(8.), px(2.)), size(line.width() + px(16.), px(20.))), theme.card_high).corner_radii(px(6.)));
            line.paint(at, px(16.), TextAlign::Left, None, window, cx).ok();
        });
        shown.absolute().top_0().left_0().size_full()
    })
}
