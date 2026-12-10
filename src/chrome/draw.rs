//! Drawing the bar, beads, hover name and popup glass with GTK snapshots.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, graphene, gsk, pango};

use super::geom::*;
use super::{Chrome, Info, Mode};
use crate::outline::{Circle, Layout, Rect};

/// Blur radius of the page behind the glass.
pub(super) const BLUR: f64 = 14.0;
pub(super) const BAR_TEXT_PX: f64 = 13.0;
pub(super) const NAME_PX: f64 = 11.0;
pub(super) const GREEN: [f32; 4] = [
    0x66 as f32 / 255.0,
    0xaa as f32 / 255.0,
    0x99 as f32 / 255.0,
    1.0,
];
pub(super) const LOCK_GREEN: [f32; 4] = [
    0x8b as f32 / 255.0,
    0xb6 as f32 / 255.0,
    0x8b as f32 / 255.0,
    1.0,
];
pub(super) const STAR_ON: [f32; 4] = [0.80, 0.63, 0.15, 1.0];
/// Seconds per turn of a loading bead's shimmer.
pub(super) const SHIMMER_S: f64 = 1.2;

pub(super) fn rgba(c: [f32; 4]) -> gdk::RGBA {
    gdk::RGBA::new(c[0], c[1], c[2], c[3])
}

pub(super) fn rgb8(c: [u8; 3]) -> gdk::RGBA {
    gdk::RGBA::new(
        f32::from(c[0]) / 255.0,
        f32::from(c[1]) / 255.0,
        f32::from(c[2]) / 255.0,
        1.0,
    )
}

pub(super) fn with_alpha(c: [f32; 4], a: f32) -> gdk::RGBA {
    rgba([c[0], c[1], c[2], a])
}

pub(super) fn grect(r: &Rect) -> graphene::Rect {
    graphene::Rect::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32)
}

pub(super) fn rounded(r: &Rect, radius: f64) -> gsk::RoundedRect {
    gsk::RoundedRect::from_rect(grect(r), radius as f32)
}

pub(super) fn circle_rect(c: &Circle) -> Rect {
    Rect {
        x: c.x - c.r,
        y: c.y - c.r,
        w: 2.0 * c.r,
        h: 2.0 * c.r,
    }
}

pub(super) fn point(x: f64, y: f64) -> graphene::Point {
    graphene::Point::new(x as f32, y as f32)
}

/// A polyline through `pts`.
pub(super) fn polyline(pts: &[(f64, f64)]) -> gsk::Path {
    let b = gsk::PathBuilder::new();
    for (i, &(x, y)) in pts.iter().enumerate() {
        if i == 0 {
            b.move_to(x as f32, y as f32);
        } else {
            b.line_to(x as f32, y as f32);
        }
    }
    b.to_path()
}

/// Points on an arc round (`cx`, `cy`), angles in radians (y down).
pub(super) fn arc(cx: f64, cy: f64, r: f64, from: f64, to: f64) -> Vec<(f64, f64)> {
    let n = 24;
    (0..=n)
        .map(|i| {
            let a = from + (to - from) * f64::from(i) / f64::from(n);
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect()
}

impl Chrome {
    pub(super) fn text_layout(&self, text: &str, px: f64, width: Option<f64>) -> pango::Layout {
        let l = self.create_pango_layout(Some(text));
        let mut fd = l.context().font_description().unwrap_or_default();
        fd.set_absolute_size(px * f64::from(pango::SCALE));
        l.set_font_description(Some(&fd));
        if let Some(w) = width {
            l.set_width((w.max(0.0) * f64::from(pango::SCALE)) as i32);
            l.set_ellipsize(pango::EllipsizeMode::End);
        }
        l
    }

    /// Glass: the page blurred behind a translucent fill, a thin edge and a top highlight.
    pub(super) fn glass(&self, s: &gtk::Snapshot, r: &Rect, radius: f64, tone: Tone) {
        let rr = rounded(r, radius);
        s.append_outset_shadow(
            &rr,
            &gdk::RGBA::new(0.0, 0.0, 0.0, 0.10),
            0.0,
            2.0,
            0.0,
            8.0,
        );
        s.push_rounded_clip(&rr);
        if self.imp().covered.get() {
            // The stand-in page is a flat colour: so is its blur.
            s.append_color(&rgba(cover_colour(self.page_dark())), &grect(r));
        } else if let Some(p) = self.imp().paintable.get() {
            s.push_blur(BLUR);
            p.snapshot(s, f64::from(self.width()), f64::from(self.height()));
            s.pop();
        }
        s.append_color(&rgba(glass(tone)), &grect(r));
        s.pop();
        let edge = if tone == Tone::Light {
            gdk::RGBA::new(0.0, 0.0, 0.0, 0.08)
        } else {
            gdk::RGBA::new(1.0, 1.0, 1.0, 0.10)
        };
        s.append_border(&rr, &[1.0; 4], &[edge; 4]);
        let shine = if tone == Tone::Light { 0.9 } else { 0.18 };
        s.append_inset_shadow(
            &rr,
            &gdk::RGBA::new(1.0, 1.0, 1.0, shine),
            0.0,
            1.0,
            0.0,
            0.0,
        );
    }

    pub(super) fn label_at(
        &self,
        s: &gtk::Snapshot,
        l: &pango::Layout,
        x: f64,
        cy: f64,
        c: &gdk::RGBA,
    ) {
        let (_, h) = l.pixel_size();
        s.save();
        s.translate(&point(x.round(), (cy - f64::from(h) / 2.0).round()));
        s.append_layout(l, c);
        s.restore();
    }

    pub(super) fn glyph(&self, s: &gtk::Snapshot, text: &str, px: f64, slot: &Rect, c: &gdk::RGBA) {
        let l = self.text_layout(text, px, None);
        let w = f64::from(l.pixel_size().0);
        self.label_at(s, &l, slot.x + (slot.w - w) / 2.0, slot.y + slot.h / 2.0, c);
    }

    pub(super) fn draw(&self, s: &gtk::Snapshot) {
        let Some(l) = self.layout_now() else { return };
        let tone = self.tone();
        let (tuck, info, mode, badge_w, hovered, scroll) = {
            let st = self.imp().st.borrow();
            (
                st.tuck,
                st.info.clone(),
                st.mode,
                st.badge_w,
                st.hovered,
                st.scroll,
            )
        };
        if tuck < 1.0 {
            if tuck > 0.0 {
                s.push_opacity(1.0 - tuck);
            }
            self.draw_bar(s, &l, tone, &info, mode, badge_w);
            self.draw_beads(s, &l, &info, hovered, scroll);
            if tuck > 0.0 {
                s.pop();
            }
        }
        if tuck == 0.0
            && let Some(i) = hovered
            && let (Some(c), Some(t)) = (l.beads.get(i), info.tabs.get(i))
        {
            self.draw_name(s, c, &t.name, tone);
        }
        if let Some(p) = self.imp().popup.borrow().as_ref()
            && let Some(r) = self.imp().st.borrow().popup_rect
        {
            self.glass(s, &r, 14.0, tone);
            self.snapshot_child(p, s);
        }
        let text = self.text();
        if text.is_visible() {
            self.snapshot_child(text, s);
        }
    }

    pub(super) fn draw_bar(
        &self,
        s: &gtk::Snapshot,
        l: &Layout,
        tone: Tone,
        info: &Info,
        mode: Mode,
        badge_w: f64,
    ) {
        if l.bar.w <= 0.0 {
            return;
        }
        self.glass(s, &l.bar, l.bar.h / 2.0, tone);
        let p = bar_parts(l.bar, badge_w);
        let c = ink(tone);
        let dim = with_alpha(c, 0.3);
        let cy = l.bar.y + l.bar.h / 2.0;
        self.glyph(
            s,
            "‹",
            20.0,
            &p.back,
            &if info.back { rgba(c) } else { dim },
        );
        self.glyph(
            s,
            "›",
            20.0,
            &p.forward,
            &if info.forward { rgba(c) } else { dim },
        );
        let star = if info.bookmarked { "★" } else { "☆" };
        let star_c = if info.bookmarked {
            rgba(STAR_ON)
        } else {
            rgba(c)
        };
        self.glyph(s, star, 15.0, &p.star, &star_c);
        let shown = display_address(&info.url);
        if mode == Mode::View || !shown.is_empty() {
            self.draw_lock(s, &p.lock, info.url.starts_with("https://"), c);
        }
        if mode == Mode::View {
            if shown.is_empty() {
                let tl = self.text_layout("Search or type a URL", BAR_TEXT_PX, Some(p.address.w));
                self.label_at(s, &tl, p.address.x, cy, &with_alpha(c, 0.5));
            } else {
                self.draw_address(s, &info.url, &p.address, cy, &rgba(c));
            }
        }
        if let (Some(r), Some((text, kind))) = (p.badge, self.badge_text()) {
            match kind {
                Badge::None => {
                    let tl = self.text_layout(&text, 12.0, None);
                    self.label_at(s, &tl, r.x, cy, &with_alpha(c, 0.7));
                }
                Badge::Count(_) | Badge::Quiet | Badge::Mic(_) => {
                    let ink = if matches!(kind, Badge::Mic(_)) {
                        rgba(STAR_ON)
                    } else {
                        rgba(GREEN)
                    };
                    let dot = if kind == Badge::Quiet {
                        with_alpha(c, 0.3)
                    } else {
                        ink
                    };
                    let d = Rect {
                        x: r.x,
                        y: cy - 3.5,
                        w: 7.0,
                        h: 7.0,
                    };
                    s.push_rounded_clip(&rounded(&d, 3.5));
                    s.append_color(&dot, &grect(&d));
                    s.pop();
                    if !text.is_empty() {
                        let tl = self.text_layout(&text, 12.0, None);
                        self.label_at(s, &tl, r.x + 11.0, cy, &ink);
                    }
                }
            }
        }
    }

    /// The host in full, then as much of the path as fits. A host wider than the
    /// whole field loses its start, never its registrable end.
    fn draw_address(&self, s: &gtk::Snapshot, url: &str, r: &Rect, cy: f64, c: &gdk::RGBA) {
        let (host, path) = address_parts(url);
        let hl = self.text_layout(&host, BAR_TEXT_PX, None);
        let host_w = f64::from(hl.pixel_size().0);
        if host_w > r.w {
            hl.set_width((r.w.max(0.0) * f64::from(pango::SCALE)) as i32);
            hl.set_ellipsize(pango::EllipsizeMode::Start);
            self.label_at(s, &hl, r.x, cy, c);
            return;
        }
        self.label_at(s, &hl, r.x, cy, c);
        if !path.is_empty() {
            let pl = self.text_layout(&path, BAR_TEXT_PX, Some(r.w - host_w));
            self.label_at(s, &pl, r.x + host_w, cy, c);
        }
    }

    pub(super) fn draw_lock(&self, s: &gtk::Snapshot, r: &Rect, secure: bool, ink: [f32; 4]) {
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0 + 1.5);
        let colour = if secure {
            rgba(LOCK_GREEN)
        } else {
            with_alpha(ink, 0.45)
        };
        let stroke = gsk::Stroke::new(1.5);
        let body = Rect {
            x: cx - 5.0,
            y: cy - 2.0,
            w: 10.0,
            h: 7.0,
        };
        s.append_stroke(
            &polyline(&[
                (body.x + 2.0, body.y),
                (body.x + body.w - 2.0, body.y),
                (body.x + body.w, body.y + 2.0),
                (body.x + body.w, body.y + body.h - 2.0),
                (body.x + body.w - 2.0, body.y + body.h),
                (body.x + 2.0, body.y + body.h),
                (body.x, body.y + body.h - 2.0),
                (body.x, body.y + 2.0),
                (body.x + 2.0, body.y),
            ]),
            &stroke,
            &colour,
        );
        // Shackle: closed on https, lifted and open otherwise.
        let lift = if secure { 0.0 } else { 2.0 };
        let top = cy - 5.0 - lift;
        let mut pts = vec![(cx - 3.0, cy - 2.0 - lift)];
        pts.extend(arc(
            cx,
            top,
            3.0,
            std::f64::consts::PI,
            std::f64::consts::TAU,
        ));
        pts.push((cx + 3.0, if secure { cy - 2.0 } else { top + 1.0 }));
        s.append_stroke(&polyline(&pts), &stroke, &colour);
    }

    pub(super) fn draw_beads(
        &self,
        s: &gtk::Snapshot,
        l: &Layout,
        info: &Info,
        hovered: Option<usize>,
        scroll: f64,
    ) {
        if l.beads.is_empty() {
            return;
        }
        let (lo, hi) = row_span(l, scroll);
        let shown = |c: &Circle| c.x >= lo - 0.5 && c.x <= hi + 0.5;
        let phase = self
            .frame_clock()
            .map(|f| f.frame_time() as f64 / 1e6 / SHIMMER_S * std::f64::consts::TAU);
        for (i, c) in l.beads.iter().enumerate().filter(|(_, c)| shown(c)) {
            let t = info.tabs.get(i).cloned().unwrap_or_default();
            let stops = bead_stops(t.colour, info.current == Some(i));
            self.draw_bead(s, c, stops, phase.filter(|_| t.loading));
        }
        if shown(&l.plus) {
            self.draw_bead(s, &l.plus, bead_stops(None, false), None);
            let slot = circle_rect(&l.plus);
            self.glyph(s, "+", 15.0, &slot, &gdk::RGBA::new(0.4, 0.4, 0.4, 1.0));
        }
        if let Some(p) = l.progress.filter(|p| shown(p)) {
            self.draw_bead(s, &p, bead_stops(None, false), None);
            let f = self
                .imp()
                .st
                .borrow()
                .download
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            let start = -std::f64::consts::FRAC_PI_2;
            if f > 0.0 {
                let ring = arc(
                    p.x,
                    p.y,
                    p.r - 3.5,
                    start,
                    start + f * std::f64::consts::TAU,
                );
                s.append_stroke(&polyline(&ring), &gsk::Stroke::new(2.0), &rgba(GREEN));
            }
        }
        if let Some(c) = hovered.and_then(|i| l.beads.get(i)).filter(|c| shown(c)) {
            let (x, y) = close_spot(c);
            let spot = Circle { x, y, r: CLOSE_R };
            s.append_outset_shadow(
                &rounded(&circle_rect(&spot), CLOSE_R),
                &gdk::RGBA::new(0.0, 0.0, 0.0, 0.2),
                0.0,
                1.0,
                0.0,
                2.0,
            );
            s.push_rounded_clip(&rounded(&circle_rect(&spot), CLOSE_R));
            s.append_color(
                &gdk::RGBA::new(0.3, 0.3, 0.3, 0.9),
                &grect(&circle_rect(&spot)),
            );
            s.pop();
            let k = 2.3;
            let stroke = gsk::Stroke::new(1.4);
            let white = gdk::RGBA::new(1.0, 1.0, 1.0, 1.0);
            s.append_stroke(
                &polyline(&[(x - k, y - k), (x + k, y + k)]),
                &stroke,
                &white,
            );
            s.append_stroke(
                &polyline(&[(x - k, y + k), (x + k, y - k)]),
                &stroke,
                &white,
            );
        }
    }

    /// A glass bead: highlight, middle and rim colours; `phase` turns the highlight (loading).
    pub(super) fn draw_bead(
        &self,
        s: &gtk::Snapshot,
        c: &Circle,
        stops: [[u8; 3]; 3],
        phase: Option<f64>,
    ) {
        let r = circle_rect(c);
        let rr = rounded(&r, c.r);
        s.append_outset_shadow(
            &rr,
            &gdk::RGBA::new(0.0, 0.0, 0.0, 0.18),
            0.0,
            2.0,
            0.0,
            5.0,
        );
        let (hx, hy) = match phase {
            Some(a) => (c.x + 0.45 * c.r * a.cos(), c.y + 0.45 * c.r * a.sin()),
            None => (c.x - 0.3 * c.r, c.y - 0.4 * c.r),
        };
        let reach = (1.91 * c.r) as f32;
        let colour_stops = [
            gsk::ColorStop::new(0.0, rgb8(stops[0])),
            gsk::ColorStop::new(0.18, rgb8(stops[0])),
            gsk::ColorStop::new(0.45, rgb8(stops[1])),
            gsk::ColorStop::new(1.0, rgb8(stops[2])),
        ];
        s.push_rounded_clip(&rr);
        s.append_radial_gradient(
            &grect(&r),
            &point(hx, hy),
            reach,
            reach,
            0.0,
            1.0,
            &colour_stops,
        );
        s.pop();
        s.append_border(&rr, &[1.0; 4], &[gdk::RGBA::new(0.0, 0.0, 0.0, 0.06); 4]);
    }

    /// The tab's name in a small glass pill above its bead.
    pub(super) fn draw_name(&self, s: &gtk::Snapshot, c: &Circle, name: &str, tone: Tone) {
        let tl = self.text_layout(&ellipsize(name, NAME_MAX), NAME_PX, None);
        let (tw, th) = tl.pixel_size();
        let (pw, ph) = (f64::from(tw) + 16.0, f64::from(th) + 6.0);
        let max_x = (f64::from(self.width()) - pw - 4.0).max(4.0);
        let r = Rect {
            x: (c.x - pw / 2.0).clamp(4.0, max_x),
            y: c.y - c.r - 3.0 - ph,
            w: pw,
            h: ph,
        };
        self.glass(s, &r, ph / 2.0, tone);
        self.label_at(s, &tl, r.x + 8.0, r.y + ph / 2.0, &rgba(ink(tone)));
    }
}
