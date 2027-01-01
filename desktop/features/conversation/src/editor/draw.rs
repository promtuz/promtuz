//! The editor on the screen.

use super::*;

impl Editor {
    /// The picture, and the one before it on its way out, over squares where there is none.
    fn layers(&self, theme: Theme) -> Vec<AnyElement> {
        let ((whole, _), stage) = (self.place(), self.stage.get());
        let (flip, fade) = (self.flip.get(), self.fade.get().clamp(0., 1.));
        let all = Bounds::centered_at(whole.center(), size(whole.size.width * flip.abs(), whole.size.height));
        let at = all.origin - stage.origin;
        let place = |it: gpui::Div| it.absolute().left(at.x).top(at.y).w(all.size.width).h(all.size.height);
        let squares = Rgba { a: 0.07, ..rgb(if theme.text.r > 0.5 { 0xFFFFFF } else { 0x000000 }) };
        let squares = canvas(|_, _, _| (), move |bounds, _, window, _| window.paint_quad(fill(bounds, checkerboard(squares, 10.))));
        let show = |image: &Arc<RenderImage>, shown: f32| {
            place(div()).opacity(shown).child(gpui::img(image.clone()).size_full().object_fit(gpui::ObjectFit::Fill)).into_any_element()
        };
        let mut layers = vec![place(div()).child(squares.size_full()).into_any_element()];
        match (&self.old, &self.image) {
            (Some(old), _) if flip < 0. => layers.push(show(old, 1.)),
            (Some(old), Some(image)) if fade < 1. => layers.extend([show(old, (2. - 2. * fade).min(1.)), show(image, (2. * fade).min(1.))]),
            (_, Some(image)) => layers.push(show(image, 1.)),
            _ => {},
        }
        layers
    }

    /// All that is over the picture.
    fn over(&self, theme: Theme, window: &Frame) -> impl FnOnce(Bounds<Pixels>, &mut Frame) + 'static {
        let ((whole, _), t) = (self.place(), self.zoom.get().clamp(0., 1.));
        let fade = self.fade.get().clamp(0., 1.);
        let turned = 1. - (self.spin.get().abs() / 90.).min(1.);
        let corner = |x: f32, y: f32| whole.origin + point(whole.size.width * x, whole.size.height * y);
        let [left, top, right, bottom] = self.edit.crop;
        let crop = Bounds::from_corners(corner(left, top), corner(right, bottom));
        let words = self.written().zip(self.words.clone());
        let (back, accent) = (theme.grouped_page, theme.accent_fill);
        let (tab, view) = (self.tab, self.view);
        let drawn = self.drawn.clone().filter(Stroke::is_rough).map(|it| {
            let shown = if self.held == Some(Held::Draw) { 1. } else { 1. - fade };
            let line: Vec<_> = it.line.iter().map(|at| view.place(*at)).map(|at| corner(at[0], at[1])).collect();
            let color = if it.kind == Brush::Keep { KEEP } else { REMOVE };
            (line, Rgba { a: color.a * shown, ..color })
        });
        let ring = self.pointer.filter(|_| tab == Tab::Cut && !self.saving).map(|at| (at, self.ring()));
        let focus = focused(&self.focus, window);
        move |stage, window| {
            let round = Squircle::new(stage, px(18.));
            if let Some((bounds, words)) = &words {
                window.paint_image(*bounds, *bounds, Corners::default(), words.clone(), 0, false).ok();
            }
            // What is cropped away is dim, and gone beyond the crop's own page.
            let shade = Rgba { a: 0.62 + 0.38 * t, ..back };
            let shade = Rgba { a: shade.a * turned, ..shade };
            let (a, b) = (crop.origin, crop.bottom_right());
            let far = stage.dilate(px(1.));
            for (from, to) in [
                (far.origin, point(far.right(), a.y)),
                (point(far.left(), b.y), far.bottom_right()),
                (point(far.left(), a.y), point(a.x, b.y)),
                (point(b.x, a.y), point(far.right(), b.y)),
            ] {
                window.paint_quad(fill(Bounds::from_corners(from, to), shade));
            }
            let white = |a: f32| Rgba { a: a * (1. - t) * turned, ..rgb(0xFFFFFF) };
            if t < 1. {
                for i in 1..3 {
                    let (x, y) = (a.x + crop.size.width * (i as f32 / 3.), a.y + crop.size.height * (i as f32 / 3.));
                    window.paint_quad(fill(Bounds::new(point(x, a.y), size(px(1.), crop.size.height)), white(0.3)));
                    window.paint_quad(fill(Bounds::new(point(a.x, y), size(crop.size.width, px(1.))), white(0.3)));
                }
                // White can't be seen on white.
                let under = Rgba { a: 0.35 * (1. - t) * turned, ..rgb(0x000000) };
                window.paint_quad(gpui::outline(crop.dilate(px(1.)), under, gpui::BorderStyle::Solid));
                window.paint_quad(gpui::outline(crop, white(1.), gpui::BorderStyle::Solid).border_widths(px(1.5)));
                for at in [a, point(b.x, a.y), point(a.x, b.y), b] {
                    let knob = Bounds::centered_at(at, size(px(13.), px(13.)));
                    Squircle::new(knob.dilate(px(1.)), px(5.)).fill(under, window);
                    Squircle::new(knob, px(4.)).fill(white(1.), window);
                }
            }
            if let Some((line, color)) = drawn {
                stroke(&line, px(ring.map_or(24., |it| it.1)), color, window);
            }
            if let Some((bounds, _)) = words.filter(|_| tab == Tab::Text) {
                Squircle::new(bounds.dilate(px(3.)), px(9.)).stroke(px(1.5), accent, window);
                let knob = Bounds::centered_at(bounds.bottom_right(), size(px(13.), px(13.)));
                Squircle::new(knob.dilate(px(1.5)), px(5.)).fill(accent, window);
                Squircle::new(knob, px(4.)).fill(rgb(0xFFFFFF), window);
            }
            if let Some((at, wide)) = ring.filter(|it| stage.contains(&it.0)) {
                for (more, color) in [(1.5, Rgba { a: 0.5, ..rgb(0x000000) }), (0., rgb(0xFFFFFF))] {
                    let side = px(wide + more * 2.);
                    let edge = Bounds::centered_at(at, size(side, side));
                    window.paint_quad(gpui::outline(edge, color, gpui::BorderStyle::Solid).border_widths(px(1.5)).corner_radii(side / 2.));
                }
            }
            round.shade(stage.dilate(px(1.)), theme.card, window);
            round.stroke(px(1.5 * focus), Rgba { a: focus, ..accent }, window);
        }
    }

    fn tool(&self, label: &'static str, path: Option<&'static str>, theme: Theme, window: &mut Frame, cx: &mut App) -> gpui::Stateful<gpui::Div> {
        let ring = focus(label, window, cx);
        let (high, accent) = (theme.card_high, theme.accent);
        div()
            .id(label)
            .role(Role::Button)
            .aria_label(label)
            .track_focus(&ring)
            .relative()
            .flex_none()
            .h(px(36.))
            .px(px(13.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .cursor_pointer()
            .hover(|style| style)
            .text_size(px(14.))
            .font_weight(FontWeight::MEDIUM)
            .child(surface(13., move |over, window| (if over { mix(high, accent, 0.12) } else { high }, mix(clear(accent), accent, focused(&ring, window)))))
            .children(path.map(|path| svg().path(path).relative().size(px(18.)).text_color(theme.text)))
    }

    fn controls(&self, theme: Theme, window: &mut Frame, cx: &mut Context<Self>) -> gpui::Div {
        let this = cx.weak_entity();
        let row = || div().h(px(36.)).flex().items_center().gap(px(8.));
        let name = |text: &'static str| div().ml(px(10.)).text_size(px(13.)).text_color(theme.muted).child(text);
        let note = |text: SharedString| div().mt(px(6.)).px(px(2.)).text_size(px(12.)).line_height(px(16.)).text_color(theme.muted).child(text);
        match self.tab {
            Tab::Crop => {
                let turn = self.tool("Turn", Some(icon::actions::outlined::TURN_LEFT), theme, window, cx).child(div().relative().child("Turn"));
                let flip = self.tool("Flip", Some(icon::actions::outlined::MIRROR), theme, window, cx).child(div().relative().child("Flip"));
                let tilt = slider("Straighten", self.edit.tilt / 90. + 0.5, 90., None, window, cx, move |t, done, _, cx| {
                    this.update(cx, |this, cx| {
                        let to = ((t - 0.5) * 90.).round();
                        if to != this.edit.tilt && !this.saving {
                            this.note("tilt");
                            this.edit.tilt = to;
                            this.redraw(cx);
                        }
                        if done {
                            this.last = "";
                        }
                    })
                    .ok();
                });
                let degrees = div().w(px(34.)).text_right().text_size(px(13.)).text_color(theme.muted).child(format!("{}°", self.edit.tilt));
                div().child(
                    row()
                        .child(turn.on_click(cx.listener(|this, _, _, cx| this.turn(cx))))
                        .child(flip.on_click(cx.listener(|this, _, _, cx| this.mirror(cx))))
                        .child(name("Straighten"))
                        .child(tilt.flex_1())
                        .child(degrees),
                )
            },
            Tab::Cut => {
                let other = this.clone();
                let kinds = segments("Brush", &["Keep", "Remove", "Exact"], self.brush, 72., window, cx, move |i, _, cx| {
                    other.update(cx, |this, cx| {
                        this.brush = i;
                        cx.notify();
                    })
                    .ok();
                });
                let wide = slider("Brush size", self.wide, 60., None, window, cx, move |t, _, _, cx| {
                    this.update(cx, |this, cx| {
                        this.wide = t;
                        cx.notify();
                    })
                    .ok();
                });
                let how = match (self.brush, cfg!(target_os = "macos")) {
                    (0, _) => "Draw roughly over what should stay.",
                    (1, _) => "Draw roughly over what should go.",
                    (_, true) => "Erases just what you draw over. With Option it comes back.",
                    (_, false) => "Erases just what you draw over. With Alt it comes back.",
                };
                div().child(row().child(kinds).child(name("Size")).child(wide.flex_1())).child(note(how.into()))
            },
            Tab::Text => {
                let chosen = self.edit.text.as_ref().map_or(COLORS[0].1, |it| it.color);
                let colors = COLORS.map(|(label, color)| {
                    let ring = focus(label, window, cx);
                    let [r, g, b] = color.map(|it| it as f32 / 255.);
                    let (fill_, edge) = (Rgba { r, g, b, a: 1. }, theme.divider);
                    let (on, accent) = (chosen == color, theme.accent);
                    div()
                        .id(label)
                        .role(Role::RadioButton)
                        .aria_label(label)
                        .aria_selected(on)
                        .track_focus(&ring)
                        .relative()
                        .flex_none()
                        .size(px(28.))
                        .p(px(3.))
                        .cursor_pointer()
                        .child(surface(10., move |_, window| (clear(accent), mix(clear(accent), accent, if on { 1. } else { focused(&ring, window) }))))
                        .child(div().relative().size_full().child(surface(7.5, move |_, _| (fill_, edge))))
                        .on_click(cx.listener(move |this, _, _, cx| this.color(color, cx)))
                });
                let gone = self.edit.text.is_some().then(|| {
                    let it = self.tool("Remove text", Some(icon::actions::outlined::TRASH), theme, window, cx).w(px(36.)).px(px(0.));
                    it.on_click(cx.listener(|this, _, _, cx| this.write.update(cx, |write, cx| write.set_text("".into(), cx))))
                });
                div().child(row().child(field(&self.write, theme, window, cx).flex_1()).child(div().flex().gap(px(2.)).children(colors)).children(gone))
            },
            Tab::Trim => {
                let (path, label) = if self.on { (icon::media::filled::PAUSE, "Pause") } else { (icon::media::filled::PLAY, "Play") };
                let play = self.tool(label, Some(path), theme, window, cx).h(px(crate::trim::STRIP)).w(px(44.)).px(px(0.));
                let ends = ["Start", "End"].into_iter().enumerate().map(|(i, name)| {
                    div().id(name).role(Role::Slider).aria_label(name).aria_numeric_value(self.edit.part[i] as f64).track_focus(&self.ends[i]).absolute().size(px(1.))
                });
                let strip = strip(self.frames.long(), self.edit.part, self.at, self.strip.clone(), &self.ends, self.line.clone(), theme);
                let strip = div()
                    .id("trim strip")
                    .relative()
                    .flex_1()
                    .h(px(crate::trim::STRIP))
                    .px(px(12.))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .children(ends)
                    .child(strip.size_full())
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, window, cx| this.grab_end(event.position, window, cx)));
                let long = self.edit.part[1] - self.edit.part[0];
                div()
                    .child(div().flex().gap(px(10.)).child(play.on_click(cx.listener(|this, _, _, cx| {
                        this.on = !this.on;
                        cx.notify();
                    }))).child(strip))
                    .child(note(format!("{long:.1} of {:.1} seconds", self.frames.long()).into()).pl(px(66.)))
            },
        }
    }

    fn turn(&mut self, cx: &mut Context<Self>) {
        if !self.saving {
            self.note("");
            self.edit.turn();
            // It may still be on its way from the last one.
            self.spin.jump(self.spin.get() + 90.);
            self.redraw(cx);
        }
    }

    fn mirror(&mut self, cx: &mut Context<Self>) {
        if !self.saving {
            self.note("");
            self.edit.mirror();
            self.settle(cx);
            self.old = self.image.clone();
            self.fade.jump(1.);
            self.flip.jump(-1.);
            self.redraw(cx);
        }
    }

    fn color(&mut self, color: [u8; 3], cx: &mut Context<Self>) {
        if self.edit.text.as_ref().is_some_and(|it| it.color != color) && !self.saving {
            self.note("color");
            self.edit.text.iter_mut().for_each(|it| it.color = color);
            self.redraw(cx);
        }
    }

    fn grab_end(&mut self, at: Point<Pixels>, window: &mut Frame, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let line = self.line.get();
        let ends = self.edit.part.map(|it| it / self.frames.long() * f32::from(line.size.width));
        let x = f32::from(at.x - line.left());
        let end = (x > (ends[0] + ends[1]) / 2.) as usize;
        self.last = "";
        self.held = Some(Held::Trim(end, if (x - ends[end]).abs() < 18. { x - ends[end] } else { 0. }));
        self.ends[end].focus(window, cx);
        self.drag(at, cx);
    }

    fn cursor(&self) -> CursorStyle {
        let sides = match (self.held, self.tab) {
            (_, Tab::Cut) => return CursorStyle::Crosshair,
            (_, Tab::Trim) => return CursorStyle::PointingHand,
            (Some(Held::Words(..)), _) => return CursorStyle::ClosedHand,
            (Some(Held::Size(..)), _) => [1, 1],
            (Some(Held::Crop(sides, ..)), _) => sides,
            (_, Tab::Crop) => match self.pointer.and_then(|at| self.sides(at)) {
                Some(sides) => sides,
                None => return CursorStyle::Arrow,
            },
            (_, Tab::Text) => {
                let Some((bounds, at)) = self.written().zip(self.pointer) else { return CursorStyle::IBeam };
                let far = at - bounds.bottom_right();
                return match f32::from(far.x).hypot(far.y.into()) < NEAR {
                    true => CursorStyle::ResizeUpLeftDownRight,
                    false if bounds.contains(&at) => CursorStyle::OpenHand,
                    false => CursorStyle::Arrow,
                };
            },
        };
        match sides {
            [0, 0] if self.held.is_some() => CursorStyle::ClosedHand,
            [0, 0] => CursorStyle::OpenHand,
            [_, 0] => CursorStyle::ResizeLeftRight,
            [0, _] => CursorStyle::ResizeUpDown,
            [x, y] if x == y => CursorStyle::ResizeUpLeftDownRight,
            _ => CursorStyle::ResizeUpRightDownLeft,
        }
    }
}

/// A line with round ends.
fn stroke(line: &[Point<Pixels>], wide: Pixels, color: Rgba, window: &mut Frame) {
    let style = StrokeOptions { line_width: wide.into(), line_cap: gpui::LineCap::Round, line_join: gpui::LineJoin::Round, ..StrokeOptions::default() };
    let mut path = PathBuilder::stroke(wide).with_style(PathStyle::Stroke(style));
    let Some(first) = line.first() else { return };
    path.move_to(*first);
    // A point has no length, and so no ends.
    path.line_to(*first + point(px(0.1), px(0.)));
    line[1..].iter().for_each(|at| path.line_to(*at));
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Frame, cx: &mut Context<Self>) -> impl IntoElement {
        self.step(cx, window);
        let theme = Theme::of(window);
        let room = window.viewport_size();
        let wide = WIDE.min(f32::from(room.width) - 40.);
        let tall = TALL.min(f32::from(room.height) - 260.).max(140.);
        let (tabs, names): (&[Tab], &[&'static str]) = match self.frames.all.len() {
            1 => (&[Tab::Crop, Tab::Cut, Tab::Text], &["Crop", "Cut out", "Text"]),
            _ if self.frames.long() > 2. * SHORT => (&[Tab::Crop, Tab::Text, Tab::Trim], &["Crop", "Text", "Trim"]),
            _ => (&[Tab::Crop, Tab::Text], &["Crop", "Text"]),
        };
        let (this, at) = (cx.weak_entity(), tabs.iter().position(|it| *it == self.tab).unwrap_or(0));
        let choose = segments("Tool", names, at, 70., window, cx, move |i, _, cx| drop(this.update(cx, |this, cx| this.open(tabs[i], cx))));
        let title = div().text_size(px(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child("Edit picture");
        let kept = self.stage.clone();
        let paint = self.over(theme, window);
        // Where it is comes from the last frame, and the first has none.
        let again = self.stage.get().size.width == px(0.);
        let paint = canvas(
            move |bounds, window, _| {
                if kept.replace(bounds) != bounds {
                    window.request_animation_frame();
                }
            },
            move |bounds, _, window, _| {
                if !again {
                    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| paint(bounds, window));
                }
            },
        );
        let whole = (self.tab == Tab::Cut && !self.edit.cut).then(|| {
            let it = self.tool("Remove background", None, theme, window, cx).child(div().relative().child("Remove background"));
            let it = it.on_mouse_down(MouseButton::Left, stay).on_click(cx.listener(|this, _, _, cx| {
                if !this.saving {
                    this.note("");
                    this.edit.cut = true;
                    this.redraw(cx);
                }
            }));
            div().absolute().bottom(px(12.)).w_full().flex().justify_center().child(it)
        });
        let stage = div()
            .id("picture to edit")
            .role(Role::Image)
            .aria_label(match self.tab {
                Tab::Crop => "The picture. Arrow keys move the crop, and with Alt its corner.",
                Tab::Text => "The picture. Arrow keys move the text.",
                _ => "The picture",
            })
            .track_focus(&self.focus)
            .relative()
            .mt(px(14.))
            .h(px(tall))
            .cursor(self.cursor())
            .overflow_hidden()
            .bg(theme.grouped_page)
            .children(self.layers(theme))
            .child(paint.absolute().top_0().left_0().size_full())
            .child(followed(self.held.is_some(), cx, Self::drag))
            .children(whole)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::grab))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.pointer = Some(event.position);
                cx.notify();
            }));
        let undo = self.tool("Undo", Some(icon::actions::outlined::UNDO), theme, window, cx).h(px(44.)).w(px(44.)).px(px(0.));
        let undo = undo.when(self.before.is_empty(), |it| it.opacity(0.4)).on_click(cx.listener(|this, _, _, cx| this.undo(cx)));
        let error = self.failed.then(|| div().text_size(px(13.)).text_color(theme.danger).child("This couldn’t be saved. Try again."));
        let [cancel, save] = &self.buttons;
        let cancel = button("Cancel", false, cancel, theme).on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        let save = button(if self.saving { "Saving…" } else { "Save" }, true, save, theme).w(px(106.)).when(self.saving, |it| it.opacity(0.6)).on_click(cx.listener(|this, _, _, cx| this.save(cx)));
        div()
            .id("editor")
            .role(Role::Dialog)
            .aria_label("Edit picture")
            .track_focus(&self.around)
            .w(px(wide))
            .p(px(14.))
            .on_mouse_down(MouseButton::Left, stay)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.let_go(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.let_go(cx)))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| next_within(&this.around, false, window, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| next_within(&this.around, true, window, cx)))
            .child(div().flex().items_center().justify_between().child(title).child(choose))
            .child(stage)
            .child(div().mt(px(16.)).h(px(76.)).child(self.controls(theme, window, cx)))
            .child(div().mt(px(8.)).flex().items_center().gap(px(8.)).child(undo).child(div().flex_1().flex().justify_center().children(error)).child(cancel).child(save))
    }
}
