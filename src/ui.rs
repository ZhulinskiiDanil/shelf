//! Shared look of Shelf's own surfaces (capture toolbar, board, labels): one dark panel
//! style, vector icons drawn with Direct2D (crisp at any scale, no icon font needed),
//! hover tooltips. Everything here is cheap to draw: a few dozen primitives per frame.

use crate::annot::{self, Res, Tool};
use crate::geom::Rect;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows_numerics::Vector2;

pub const PANEL: u32 = 0x1C1C1E;
pub const ACCENT: u32 = 0x2F8CFF;
pub const TEXT: u32 = 0xF2F2F2;
pub const MUTED: u32 = 0x9A9AA0;

pub fn brush(rt: &ID2D1RenderTarget, c: u32, a: f32) -> Option<ID2D1SolidColorBrush> {
    unsafe { rt.CreateSolidColorBrush(&annot::rgba(c, a), None).ok() }
}

fn rr(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }
}

/// Dark rounded panel with a soft shadow and a hairline border.
pub fn panel(rt: &ID2D1RenderTarget, r: D2D_RECT_F, radius: f32, scale: f32) {
    unsafe {
        // Shadow: a few widening, fading rounded rects (no effects pipeline needed).
        for i in 1..=4 {
            let d = i as f32 * 1.5 * scale;
            if let Some(b) = brush(rt, 0, 0.10) {
                let s = D2D_RECT_F { left: r.left - d, top: r.top - d + 2.0 * scale, right: r.right + d, bottom: r.bottom + d + 2.0 * scale };
                rt.FillRoundedRectangle(&rr(s, radius + d), &b);
            }
        }
        if let Some(b) = brush(rt, PANEL, 0.98) {
            rt.FillRoundedRectangle(&rr(r, radius), &b);
        }
        if let Some(b) = brush(rt, 0xFFFFFF, 0.09) {
            rt.DrawRoundedRectangle(&rr(r, radius), &b, 1.0, None);
        }
    }
}

/// A small pill with text (size label, coordinates, tooltips). `x`,`y` = top-left.
/// Returns the pill rect.
pub fn pill(rt: &ID2D1RenderTarget, res: &Res, text: &str, x: f32, y: f32, scale: f32, fg: u32) -> D2D_RECT_F {
    let w16: Vec<u16> = text.encode_utf16().collect();
    let size = 12.0 * scale;
    let (tw, th) = measure(res, text, size);
    let (px, py) = (8.0 * scale, 3.0 * scale);
    let r = D2D_RECT_F { left: x, top: y, right: x + tw + 2.0 * px, bottom: y + th + 2.0 * py };
    unsafe {
        if let Some(b) = brush(rt, 0x111113, 0.88) {
            rt.FillRoundedRectangle(&rr(r, (r.bottom - r.top) / 2.0), &b);
        }
        if let (Some(f), Some(b)) = (res.text_format(size), brush(rt, fg, 1.0)) {
            let tr = D2D_RECT_F { left: x + px, top: y + py, right: r.right, bottom: r.bottom };
            rt.DrawText(&w16, &f, &tr, &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
    }
    r
}

pub fn pill_size(res: &Res, text: &str, scale: f32) -> (f32, f32) {
    let (tw, th) = measure(res, text, 12.0 * scale);
    (tw + 16.0 * scale, th + 6.0 * scale)
}

fn measure(res: &Res, text: &str, size: f32) -> (f32, f32) {
    let w16: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        res.text_format(size)
            .and_then(|f| res.dw.CreateTextLayout(&w16, &f, 4000.0, 1000.0).ok())
            .and_then(|l| {
                let mut m = DWRITE_TEXT_METRICS::default();
                l.GetMetrics(&mut m).ok().map(|_| (m.widthIncludingTrailingWhitespace.ceil(), m.height.ceil()))
            })
            .unwrap_or((text.chars().count() as f32 * size * 0.55, size * 1.3))
    }
}

pub fn tool_name(t: Tool) -> &'static str {
    match t {
        Tool::Pen => "Карандаш",
        Tool::Line => "Линия",
        Tool::Arrow => "Стрелка",
        Tool::Rect => "Прямоугольник",
        Tool::Ellipse => "Овал",
        Tool::Marker => "Маркер",
        Tool::Text => "Текст",
        Tool::Blur => "Пикселизация",
        Tool::Number => "Нумерация",
    }
}

pub fn tool_key(t: Tool) -> String {
    let k = crate::config::current().tools;
    match t {
        Tool::Pen => k.pen,
        Tool::Line => k.line,
        Tool::Arrow => k.arrow,
        Tool::Rect => k.rect,
        Tool::Ellipse => k.ellipse,
        Tool::Marker => k.marker,
        Tool::Text => k.text,
        Tool::Blur => k.blur,
        Tool::Number => k.number,
    }
}

/// Vector icon in a 16×16 design box centred in `r`.
pub fn icon(rt: &ID2D1RenderTarget, res: &Res, tool: Tool, r: D2D_RECT_F, fg: &ID2D1SolidColorBrush, scale: f32) {
    let k = scale * 1.15;
    let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
    let p = |x: f32, y: f32| Vector2::new(cx + (x - 8.0) * k, cy + (y - 8.0) * k);
    let w = 1.6 * scale;
    let st = &res.stroke_round;
    unsafe {
        match tool {
            Tool::Pen => {
                // Freehand squiggle.
                let pts: Vec<Vector2> = (0..=12).map(|i| { let t = i as f32 / 12.0; p(2.5 + 11.0 * t, 9.5 - 4.0 * t + 2.6 * (t * 9.0).sin()) }).collect();
                for s in pts.windows(2) {
                    rt.DrawLine(s[0], s[1], fg, w, st);
                }
            }
            Tool::Line => rt.DrawLine(p(3.0, 13.0), p(13.0, 3.0), fg, w, st),
            Tool::Arrow => {
                rt.DrawLine(p(3.0, 13.0), p(13.0, 3.0), fg, w, st);
                rt.DrawLine(p(7.5, 3.0), p(13.0, 3.0), fg, w, st);
                rt.DrawLine(p(13.0, 3.0), p(13.0, 8.5), fg, w, st);
            }
            Tool::Rect => {
                let a = p(2.5, 4.0);
                let b = p(13.5, 12.0);
                rt.DrawRoundedRectangle(&rr(D2D_RECT_F { left: a.X, top: a.Y, right: b.X, bottom: b.Y }, 1.5 * scale), fg, w, None);
            }
            Tool::Ellipse => {
                let e = D2D1_ELLIPSE { point: p(8.0, 8.0), radiusX: 5.8 * k, radiusY: 4.6 * k };
                rt.DrawEllipse(&e, fg, w, None);
            }
            Tool::Marker => {
                if let Some(b) = brush(rt, 0xFDD835, 0.75) {
                    rt.DrawLine(p(3.0, 11.0), p(13.0, 6.0), &b, 4.2 * scale, st);
                }
            }
            Tool::Text => {
                rt.DrawLine(p(3.5, 3.5), p(12.5, 3.5), fg, w, st);
                rt.DrawLine(p(8.0, 3.5), p(8.0, 13.0), fg, w, st);
            }
            Tool::Blur => {
                for (i, j) in [(0, 0), (1, 1), (2, 0), (0, 2), (2, 2)] {
                    let a = p(3.0 + i as f32 * 3.6, 3.0 + j as f32 * 3.6);
                    let b = p(6.2 + i as f32 * 3.6, 6.2 + j as f32 * 3.6);
                    rt.FillRectangle(&D2D_RECT_F { left: a.X, top: a.Y, right: b.X, bottom: b.Y }, fg);
                }
            }
            Tool::Number => {
                let e = D2D1_ELLIPSE { point: p(8.0, 8.0), radiusX: 5.8 * k, radiusY: 5.8 * k };
                rt.DrawEllipse(&e, fg, w, None);
                if let Some(f) = res.text_format(9.0 * k) {
                    let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                    let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    let a = p(2.0, 2.0);
                    let b = p(14.0, 14.5);
                    let t: Vec<u16> = "1".encode_utf16().collect();
                    rt.DrawText(&t, &f, &D2D_RECT_F { left: a.X, top: a.Y, right: b.X, bottom: b.Y }, fg, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
        }
    }
}

/// The markup toolbar: tools, a divider, colour dots. `rects` from `annot::toolbar_layout`
/// (screen coordinates, shifted by `o`); `hover` = cursor in the same coordinates.
#[allow(clippy::too_many_arguments)]
pub fn toolbar(rt: &ID2D1RenderTarget, res: &Res, rects: &[Rect], o: (i32, i32), active: Option<Tool>, color: u32, hover: (i32, i32), scale: f32, dimmed: &[Tool]) {
    let (Some(a), Some(z)) = (rects.first(), rects.last()) else { return };
    let f = |r: &Rect| D2D_RECT_F { left: (r.l - o.0) as f32, top: (r.t - o.1) as f32, right: (r.r - o.0) as f32, bottom: (r.b - o.1) as f32 };
    let pad = 4.0 * scale;
    let all = f(&Rect::new(a.l, a.t, z.r, z.b));
    panel(rt, D2D_RECT_F { left: all.left - pad, top: all.top - pad, right: all.right + pad, bottom: all.bottom + pad }, 10.0 * scale, scale);
    let (Some(white), Some(muted), Some(accent), Some(hov)) = (brush(rt, TEXT, 1.0), brush(rt, MUTED, 0.55), brush(rt, ACCENT, 1.0), brush(rt, 0xFFFFFF, 0.10)) else { return };
    let mut tip: Option<(String, D2D_RECT_F)> = None;
    // One button after the tools: the current colour, which opens the palette (`palette`).
    let compact = rects.len() == annot::TOOLS.len() + 1;
    unsafe {
        for (i, r) in rects.iter().enumerate() {
            let d = f(r);
            let inner = D2D_RECT_F { left: d.left + 2.0 * scale, top: d.top + 2.0 * scale, right: d.right - 2.0 * scale, bottom: d.bottom - 2.0 * scale };
            let hovered = r.contains(hover.0, hover.1);
            if let Some(&tool) = annot::TOOLS.get(i) {
                if active == Some(tool) {
                    rt.FillRoundedRectangle(&rr(inner, 7.0 * scale), &accent);
                } else if hovered {
                    rt.FillRoundedRectangle(&rr(inner, 7.0 * scale), &hov);
                }
                let fg = if dimmed.contains(&tool) { &muted } else { &white };
                icon(rt, res, tool, d, fg, scale);
                if hovered {
                    // A tool whose key is switched off has only its name.
                    let key = tool_key(tool);
                    tip = Some((if key.is_empty() { tool_name(tool).to_string() } else { format!("{}  ·  {key}", tool_name(tool)) }, d));
                }
            } else {
                if i == annot::TOOLS.len() {
                    // Divider between tools and colours.
                    let x = d.left - 3.0 * scale;
                    rt.DrawLine(Vector2::new(x, d.top + 7.0 * scale), Vector2::new(x, d.bottom - 7.0 * scale), &hov, 1.0 * scale, None);
                }
                if compact {
                    if hovered {
                        rt.FillRoundedRectangle(&rr(inner, 7.0 * scale), &hov);
                        tip = Some(("Цвет  ·  1–8".to_string(), d));
                    }
                    swatch(rt, d, color, false, false, scale);
                    // Small chevron: the button opens a list.
                    let (cx, cy) = (d.right - 7.0 * scale, d.bottom - 8.0 * scale);
                    rt.DrawLine(Vector2::new(cx - 2.5 * scale, cy - 1.2 * scale), Vector2::new(cx, cy + 1.2 * scale), &white, 1.2 * scale, &res.stroke_round);
                    rt.DrawLine(Vector2::new(cx, cy + 1.2 * scale), Vector2::new(cx + 2.5 * scale, cy - 1.2 * scale), &white, 1.2 * scale, &res.stroke_round);
                } else {
                    let c = annot::PALETTE[i - annot::TOOLS.len()];
                    swatch(rt, d, c, c == color, hovered, scale);
                }
            }
        }
    }
    // Tooltip above the bar (below if the bar is near the top of the screen).
    if let Some((text, d)) = tip {
        let (tw, th) = pill_size(res, &text, scale);
        let x = ((d.left + d.right) / 2.0 - tw / 2.0).max(all.left - pad);
        let above = all.top - pad - th - 6.0 * scale;
        let y = if above > 0.0 { above } else { all.bottom + pad + 6.0 * scale };
        pill(rt, res, &text, x, y, scale, TEXT);
    }
}

/// Scroll directions in `stitch::Dir::ALL` order.
pub const DIRS: [&str; 4] = ["Вниз", "Вверх", "Вправо", "Влево"];

/// The direction list of the long-screenshot button: four arrows in a row.
pub fn dir_menu(rt: &ID2D1RenderTarget, res: &Res, rects: &[Rect], o: (i32, i32), hover: (i32, i32), scale: f32) {
    let (Some(a), Some(z)) = (rects.first(), rects.last()) else { return };
    let f = |r: &Rect| D2D_RECT_F { left: (r.l - o.0) as f32, top: (r.t - o.1) as f32, right: (r.r - o.0) as f32, bottom: (r.b - o.1) as f32 };
    let pad = 4.0 * scale;
    let all = f(&Rect::new(a.l, a.t, z.r, z.b));
    panel(rt, D2D_RECT_F { left: all.left - pad, top: all.top - pad, right: all.right + pad, bottom: all.bottom + pad }, 10.0 * scale, scale);
    let (Some(white), Some(hov)) = (brush(rt, TEXT, 1.0), brush(rt, 0xFFFFFF, 0.10)) else { return };
    // Unit vectors: down, up, right, left.
    let units = [(0.0, 1.0), (0.0, -1.0), (1.0, 0.0), (-1.0, 0.0)];
    let mut tip = None;
    unsafe {
        for (i, r) in rects.iter().enumerate().take(4) {
            let d = f(r);
            if r.contains(hover.0, hover.1) {
                let inner = D2D_RECT_F { left: d.left + 2.0 * scale, top: d.top + 2.0 * scale, right: d.right - 2.0 * scale, bottom: d.bottom - 2.0 * scale };
                rt.FillRoundedRectangle(&rr(inner, 7.0 * scale), &hov);
                tip = Some((format!("Прокрутка: {}", DIRS[i].to_lowercase()), d));
            }
            let (cx, cy) = ((d.left + d.right) / 2.0, (d.top + d.bottom) / 2.0);
            let (ux, uy): (f32, f32) = units[i];
            let (len, head, w) = (6.0 * scale, 4.0 * scale, 1.6 * scale);
            let tipp = Vector2::new(cx + ux * len, cy + uy * len);
            rt.DrawLine(Vector2::new(cx - ux * len, cy - uy * len), tipp, &white, w, &res.stroke_round);
            // Head: two strokes back from the tip, 45° either side.
            for side in [-1.0f32, 1.0] {
                let back = Vector2::new(tipp.X - ux * head + uy * head * side, tipp.Y - uy * head + ux * head * side);
                rt.DrawLine(tipp, back, &white, w, &res.stroke_round);
            }
        }
    }
    if let Some((text, d)) = tip {
        let (tw, th) = pill_size(res, &text, scale);
        let x = ((d.left + d.right) / 2.0 - tw / 2.0).max(0.0);
        let above = all.top - pad - th - 6.0 * scale;
        let y = if above > 0.0 { above } else { all.bottom + pad + 6.0 * scale };
        pill(rt, res, &text, x, y, scale, TEXT);
    }
}

/// A colour dot centred in `d`; `current` adds a white ring.
fn swatch(rt: &ID2D1RenderTarget, d: D2D_RECT_F, c: u32, current: bool, hovered: bool, scale: f32) {
    let center = Vector2::new((d.left + d.right) / 2.0, (d.top + d.bottom) / 2.0);
    let rad = if hovered { 7.5 } else { 6.5 } * scale;
    unsafe {
        if current {
            if let Some(w) = brush(rt, TEXT, 1.0) {
                let ring = D2D1_ELLIPSE { point: center, radiusX: 10.0 * scale, radiusY: 10.0 * scale };
                rt.DrawEllipse(&ring, &w, 1.6 * scale, None);
            }
        }
        if let Some(b) = brush(rt, c, 1.0) {
            rt.FillEllipse(&D2D1_ELLIPSE { point: center, radiusX: rad, radiusY: rad }, &b);
        }
        // Hairline so black and white dots read on any panel.
        if let Some(b) = brush(rt, 0xFFFFFF, 0.28) {
            rt.DrawEllipse(&D2D1_ELLIPSE { point: center, radiusX: rad, radiusY: rad }, &b, 1.0, None);
        }
    }
}

/// The colour drop-down of the capture toolbar: `rects` are the swatches in `annot::PALETTE` order.
pub fn palette(rt: &ID2D1RenderTarget, rects: &[Rect], o: (i32, i32), color: u32, hover: (i32, i32), scale: f32) {
    let Some(a) = rects.first() else { return };
    let all = rects.iter().fold(*a, |u, r| Rect::new(u.l.min(r.l), u.t.min(r.t), u.r.max(r.r), u.b.max(r.b)));
    let f = |r: &Rect| D2D_RECT_F { left: (r.l - o.0) as f32, top: (r.t - o.1) as f32, right: (r.r - o.0) as f32, bottom: (r.b - o.1) as f32 };
    let pad = 4.0 * scale;
    let d = f(&all);
    panel(rt, D2D_RECT_F { left: d.left - pad, top: d.top - pad, right: d.right + pad, bottom: d.bottom + pad }, 10.0 * scale, scale);
    for (r, &c) in rects.iter().zip(annot::PALETTE.iter()) {
        swatch(rt, f(r), c, c == color, r.contains(hover.0, hover.1), scale);
    }
}

/// Brush-size preview at the cursor (shown while the wheel changes the width): an outline
/// of the size the tool will draw with. `caret` = (width, height) for text instead of a circle.
pub fn size_hint(rt: &ID2D1RenderTarget, x: f32, y: f32, diameter: f32, caret: Option<(f32, f32)>, scale: f32) {
    let (Some(dark), Some(light)) = (brush(rt, 0, 0.75), brush(rt, 0xFFFFFF, 1.0)) else { return };
    let w = (1.2 * scale).max(1.0);
    unsafe {
        match caret {
            Some((cw, ch)) => {
                let r = D2D_RECT_F { left: x, top: y, right: x + cw, bottom: y + ch };
                rt.DrawRectangle(&r, &dark, w * 3.0, None);
                rt.DrawRectangle(&r, &light, w, None);
            }
            None => {
                let rad = (diameter / 2.0).max(1.0);
                let e = D2D1_ELLIPSE { point: Vector2::new(x, y), radiusX: rad, radiusY: rad };
                rt.DrawEllipse(&e, &dark, w * 3.0, None);
                rt.DrawEllipse(&e, &light, w, None);
            }
        }
    }
}

/// Selection handle: white dot with an accent ring.
pub fn handle(rt: &ID2D1RenderTarget, x: f32, y: f32, scale: f32) {
    let r = 4.5 * scale;
    unsafe {
        if let Some(b) = brush(rt, 0, 0.35) {
            rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2::new(x, y + 0.8 * scale), radiusX: r + 1.0, radiusY: r + 1.0 }, &b);
        }
        if let Some(b) = brush(rt, 0xFFFFFF, 1.0) {
            rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2::new(x, y), radiusX: r, radiusY: r }, &b);
        }
        if let Some(b) = brush(rt, ACCENT, 1.0) {
            rt.DrawEllipse(&D2D1_ELLIPSE { point: Vector2::new(x, y), radiusX: r, radiusY: r }, &b, 1.5 * scale, None);
        }
    }
}

/// UTF-16 ranges of the keys in a hint like "Ctrl+C — копировать · Del — удалить":
/// in each `·`-separated part, the text before " — ".
pub fn key_spans(text: &str) -> Vec<(u32, u32)> {
    let mut spans = Vec::new();
    let mut pos = 0u32;
    for (i, part) in text.split('·').enumerate() {
        if i > 0 {
            pos += 1; // the '·'
        }
        if let Some(k) = part.find(" — ") {
            let lead = part.len() - part.trim_start().len();
            let key = &part[lead..k];
            let start = pos + part[..lead].encode_utf16().count() as u32;
            spans.push((start, key.encode_utf16().count() as u32));
        }
        pos += part.encode_utf16().count() as u32;
    }
    spans
}

/// Draws a key hint line: keys in semibold and brighter than their descriptions.
pub fn hint(rt: &ID2D1RenderTarget, dw: &IDWriteFactory, fmt: &IDWriteTextFormat, text: &str, r: D2D_RECT_F, base: &ID2D1SolidColorBrush) {
    use windows::core::Interface;
    let u: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let Ok(layout) = dw.CreateTextLayout(&u, fmt, r.right - r.left, r.bottom - r.top) else { return };
        let key = brush(rt, TEXT, 1.0);
        for (start, length) in key_spans(text) {
            let range = DWRITE_TEXT_RANGE { startPosition: start, length };
            let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT_SEMI_BOLD, range);
            if let Some(k) = &key {
                if let Ok(unk) = k.cast::<windows::core::IUnknown>() {
                    let _ = layout.SetDrawingEffect(&unk, range);
                }
            }
        }
        rt.DrawTextLayout(Vector2::new(r.left, r.top), &layout, base, D2D1_DRAW_TEXT_OPTIONS_CLIP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_in_hints() {
        let t = "Enter, Ctrl+C — копировать   ·   перетащите наружу   ·   Del — удалить";
        let s = key_spans(t);
        let u: Vec<u16> = t.encode_utf16().collect();
        let get = |(a, l): (u32, u32)| String::from_utf16(&u[a as usize..(a + l) as usize]).unwrap();
        assert_eq!(s.len(), 2);
        assert_eq!(get(s[0]), "Enter, Ctrl+C");
        assert_eq!(get(s[1]), "Del");
        let s = key_spans("Enter — вставить · Shift+Enter — в буфер");
        let u2: Vec<u16> = "Enter — вставить · Shift+Enter — в буфер".encode_utf16().collect();
        assert_eq!(String::from_utf16(&u2[s[1].0 as usize..(s[1].0 + s[1].1) as usize]).unwrap(), "Shift+Enter");
        assert!(key_spans("Выбрано: 2").is_empty());
    }
}

/// Selection shape buttons (rectangle, lasso, editable points), a separate small panel.
pub const SHAPES: [(&str, &str); 3] = [("Прямоугольник", "Q"), ("Лассо", "F"), ("Точки фигуры", "V")];

fn shape_icon(rt: &ID2D1RenderTarget, res: &Res, i: usize, r: D2D_RECT_F, fg: &ID2D1SolidColorBrush, scale: f32) {
    let k = scale * 1.15;
    let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
    let p = |x: f32, y: f32| Vector2::new(cx + (x - 8.0) * k, cy + (y - 8.0) * k);
    let w = 1.5 * scale;
    let st = &res.stroke_round;
    unsafe {
        match i {
            0 => {
                // Dashed-looking rectangle: corners only.
                for (a, b, c) in [((2.5, 6.0), (2.5, 3.0), (5.5, 3.0)), ((10.5, 3.0), (13.5, 3.0), (13.5, 6.0)), ((13.5, 10.0), (13.5, 13.0), (10.5, 13.0)), ((5.5, 13.0), (2.5, 13.0), (2.5, 10.0))] {
                    rt.DrawLine(p(a.0, a.1), p(b.0, b.1), fg, w, st);
                    rt.DrawLine(p(b.0, b.1), p(c.0, c.1), fg, w, st);
                }
            }
            1 => {
                // Lasso loop with a tail.
                let pts: Vec<Vector2> = (0..=24).map(|j| { let t = j as f32 / 24.0 * std::f32::consts::TAU; p(8.5 + 5.5 * t.cos(), 6.5 + 3.8 * t.sin()) }).collect();
                for s in pts.windows(2) {
                    rt.DrawLine(s[0], s[1], fg, w, st);
                }
                rt.DrawLine(p(5.0, 9.5), p(4.0, 12.0), fg, w, st);
                rt.DrawLine(p(4.0, 12.0), p(6.0, 14.0), fg, w, st);
            }
            _ => {
                // Polygon with vertex dots.
                let v = [p(3.0, 5.0), p(10.0, 2.5), p(13.5, 9.0), p(7.0, 13.5)];
                for j in 0..4 {
                    rt.DrawLine(v[j], v[(j + 1) % 4], fg, w * 0.8, st);
                }
                for c in v {
                    rt.FillEllipse(&D2D1_ELLIPSE { point: c, radiusX: 2.1 * scale, radiusY: 2.1 * scale }, fg);
                }
            }
        }
    }
}

/// State of the two action buttons that follow the shapes in the side panel.
pub struct SideActions<'a> {
    /// A recording is running: the record button stops it.
    pub recording: bool,
    /// Key that starts a long screenshot, for the tooltip ("" = none).
    pub scroll_key: &'a str,
    /// The direction list of the long-screenshot button is open.
    pub menu_open: bool,
}

/// Index of the action buttons in the side panel, after the three shapes.
pub const SIDE_RECORD: usize = 3;
pub const SIDE_SCROLL: usize = 4;

/// Record / stop, and "long screenshot".
fn action_icon(rt: &ID2D1RenderTarget, res: &Res, i: usize, r: D2D_RECT_F, fg: &ID2D1SolidColorBrush, side: &SideActions, scale: f32) {
    let k = scale * 1.15;
    let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
    let p = |x: f32, y: f32| Vector2::new(cx + (x - 8.0) * k, cy + (y - 8.0) * k);
    let w = 1.5 * scale;
    let st = &res.stroke_round;
    unsafe {
        if i == SIDE_RECORD {
            let Some(red) = brush(rt, 0xE53935, 1.0) else { return };
            if side.recording {
                let (a, b) = (p(3.5, 3.5), p(12.5, 12.5));
                rt.FillRoundedRectangle(&rr(D2D_RECT_F { left: a.X, top: a.Y, right: b.X, bottom: b.Y }, 2.0 * scale), &red);
            } else {
                rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2::new(cx, cy), radiusX: 5.5 * k, radiusY: 5.5 * k }, &red);
            }
        } else {
            // A tall page with an arrow running down it.
            let (a, b) = (p(3.5, 1.5), p(12.5, 14.5));
            rt.DrawRoundedRectangle(&rr(D2D_RECT_F { left: a.X, top: a.Y, right: b.X, bottom: b.Y }, 1.8 * scale), fg, w, None);
            rt.DrawLine(p(8.0, 4.5), p(8.0, 11.5), fg, w, st);
            rt.DrawLine(p(5.6, 9.1), p(8.0, 11.5), fg, w, st);
            rt.DrawLine(p(8.0, 11.5), p(10.4, 9.1), fg, w, st);
        }
    }
}

/// Draws the shape panel; `active` per shape button. With more than three rects the
/// rest are the action buttons (`SIDE_RECORD`, `SIDE_SCROLL`).
#[allow(clippy::too_many_arguments)]
pub fn shape_bar(rt: &ID2D1RenderTarget, res: &Res, rects: &[Rect], o: (i32, i32), active: [bool; 3], hover: (i32, i32), scale: f32, side: &SideActions) {
    let (Some(a), Some(z)) = (rects.first(), rects.last()) else { return };
    let f = |r: &Rect| D2D_RECT_F { left: (r.l - o.0) as f32, top: (r.t - o.1) as f32, right: (r.r - o.0) as f32, bottom: (r.b - o.1) as f32 };
    let pad = 4.0 * scale;
    let all = f(&Rect::new(a.l, a.t, z.r, z.b));
    panel(rt, D2D_RECT_F { left: all.left - pad, top: all.top - pad, right: all.right + pad, bottom: all.bottom + pad }, 10.0 * scale, scale);
    let (Some(white), Some(accent), Some(hov)) = (brush(rt, TEXT, 1.0), brush(rt, ACCENT, 1.0), brush(rt, 0xFFFFFF, 0.10)) else { return };
    let mut tip = None;
    unsafe {
        for (i, r) in rects.iter().enumerate() {
            let d = f(r);
            let inner = D2D_RECT_F { left: d.left + 2.0 * scale, top: d.top + 2.0 * scale, right: d.right - 2.0 * scale, bottom: d.bottom - 2.0 * scale };
            let hovered = r.contains(hover.0, hover.1);
            let on = if i < 3 { active[i] } else { i == SIDE_SCROLL && side.menu_open };
            if on {
                rt.FillRoundedRectangle(&rr(inner, 7.0 * scale), &accent);
            } else if hovered {
                rt.FillRoundedRectangle(&rr(inner, 7.0 * scale), &hov);
            }
            if i < 3 {
                shape_icon(rt, res, i, d, &white, scale);
            } else {
                if i == SIDE_RECORD {
                    // Divider between the shapes and the actions.
                    let y = d.top - (d.top - f(&rects[i - 1]).bottom) / 2.0;
                    rt.DrawLine(Vector2::new(d.left + 7.0 * scale, y), Vector2::new(d.right - 7.0 * scale, y), &hov, 1.0 * scale, None);
                }
                action_icon(rt, res, i, d, &white, side, scale);
            }
            if hovered && !side.menu_open {
                let text = match i {
                    SIDE_RECORD if side.recording => "Остановить запись".to_string(),
                    SIDE_RECORD => "Запись области  ·  Ctrl+R".to_string(),
                    SIDE_SCROLL if side.scroll_key.is_empty() => "Длинный скриншот".to_string(),
                    SIDE_SCROLL => format!("Длинный скриншот  ·  {}", side.scroll_key),
                    _ => format!("{}  ·  {}", SHAPES[i].0, SHAPES[i].1),
                };
                tip = Some((text, d));
            }
        }
    }
    if let Some((text, d)) = tip {
        let (tw, th) = pill_size(res, &text, scale);
        if rects.len() > 1 && a.l == z.l {
            // Vertical bar (beside the selection): the tooltip goes to its free side.
            let right = all.right + pad + 6.0 * scale;
            let fits = unsafe { right + tw <= rt.GetSize().width };
            let x = if fits { right } else { all.left - pad - 6.0 * scale - tw };
            pill(rt, res, &text, x.max(0.0), (d.top + d.bottom) / 2.0 - th / 2.0, scale, TEXT);
            return;
        }
        let x = (d.left + d.right) / 2.0 - tw / 2.0;
        let above = all.top - pad - th - 6.0 * scale;
        let y = if above > 0.0 { above } else { all.bottom + pad + 6.0 * scale };
        pill(rt, res, &text, x.max(0.0), y, scale, TEXT);
    }
}
