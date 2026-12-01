//! Capture overlay: one pre-created topmost window spanning the virtual screen.
//! It is only shown/hidden; while hidden it is also DWM-cloaked so that the new frame
//! can be rendered before the window becomes visible (no flash of the previous shot).

use crate::capture::{self, Frame};
use crate::clipboard::{self, Image};
use crate::geom::{self, Grip, Rect};
use crate::annot::{self, Kind, Shape, Tool};
use crate::{config, history};
use std::cell::RefCell;
use std::sync::Arc;
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;
use std::os::windows::ffi::OsStrExt;
use windows_numerics::Vector2;
use crate::lasso;

const CLASS: PCWSTR = w!("Shelf.Capture");
const DRAG_THRESHOLD: i32 = 3;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// No selection; hovering highlights the window under the cursor.
    Hover,
    /// Mouse is down, not yet moved past the drag threshold.
    Pressing { at: (i32, i32) },
    Drawing { anchor: (i32, i32) },
    Selected,
    Grabbing { grip: Grip, orig: Rect, at: (i32, i32) },
    /// Drawing a markup shape with the mouse.
    Annotating,
    /// Drawing a free-form (lasso) selection.
    Lasso,
    /// Dragging vertex `i` of the polygon selection.
    Vertex { i: usize },
    /// Moving the whole polygon selection.
    MovePoly { at: (i32, i32) },
}

#[derive(Clone, Copy, PartialEq)]
enum SelShape {
    Rect,
    Lasso,
}

pub enum Finish {
    Copy,
    CopyPath,
    Save,
    SaveAs,
    Drag,
    Ocr,
    Record,
    Scroll,
}

struct Gfx {
    rt: ID2D1HwndRenderTarget,
    bmp: Option<(ID2D1Bitmap, Rect)>,
    white: ID2D1SolidColorBrush,
    black: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    dim: ID2D1SolidColorBrush,
}

pub struct Overlay {
    hwnd: HWND,
    owner: HWND,
    factory: ID2D1Factory,
    gfx: Option<Gfx>,
    frame: Option<Frame>,
    bounds: Rect,
    monitors: Vec<(Rect, u32)>,
    windows: Vec<Rect>,
    mode: Mode,
    sel: Rect,
    cursor: (i32, i32),
    /// Last plain click (time, point) for double-click detection.
    last_click: Option<(std::time::Instant, (i32, i32))>,
    visible: bool,
    pub magnifier: bool,
    // Markup
    res: annot::Res,
    doc: annot::Doc,
    tool: Option<annot::Tool>,
    color: u32,
    width: f32,
    /// Shape being drawn with the mouse, or text being typed.
    pending: Option<annot::Shape>,
    /// Pixelated patches for on-screen preview of blur shapes.
    blur_bmps: Vec<(Rect, ID2D1Bitmap)>,
    /// M14 image mode: a large image (e.g. a scrolling capture) shown as a scaled preview.
    full: Option<FullImage>,
    /// M15 check-before-sending state.
    redact: Option<RedactUi>,
    /// How a new selection is drawn (rectangle or lasso).
    shape: SelShape,
    /// Polygon selection (lasso or edited points); `sel` is its bounding box.
    poly: Option<Vec<lasso::Pt>>,
    /// Polygon at the start of a move.
    poly_orig: Vec<lasso::Pt>,
    /// "Points" chosen before selecting: the next rectangle becomes an editable polygon.
    points_next: bool,
    /// The colour drop-down of the toolbar is open.
    palette_open: bool,
    /// The width was just changed (wheel or keys): show the size outline at the cursor.
    size_hint: bool,
    /// The direction list of the long-screenshot side button is open.
    dir_open: bool,
    /// Direction picked from that list for the scrolling capture about to start.
    scroll_dir: Option<crate::stitch::Dir>,
    /// Side button pressed: the action runs when the mouse button is released.
    armed_action: Option<Finish>,
    /// Selection (and its polygon) that a double click replaced with the whole monitor;
    /// the next double click brings it back.
    before_full: Option<(Rect, Option<Vec<lasso::Pt>>)>,
    /// Brush size being set with F: (centre of the circle, width before).
    brush_resize: Option<((i32, i32), f32)>,
    /// Pressure of the pen that is in range, 0..1 (None for the mouse).
    pen_pressure: Option<f32>,
}

/// Timer that hides the size outline a moment after the last width change.
const SIZE_HINT_TIMER: usize = 1;
const SIZE_HINT_MS: u32 = 900;

thread_local! {
    static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Overlay) -> R) -> Option<R> {
    OVERLAY.with(|o| o.try_borrow_mut().ok().and_then(|mut o| o.as_mut().map(f)))
}

fn rf(r: &Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r.l as f32, top: r.t as f32, right: r.r as f32, bottom: r.b as f32 }
}

fn color(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

pub fn init(owner: HWND, magnifier: bool) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let vs = capture::virtual_screen();
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS,
            w!("Shelf capture"),
            WS_POPUP,
            vs.l,
            vs.t,
            vs.w(),
            vs.h(),
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .unwrap();
        set_cloak(hwnd, true);
        let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap();
        let mut ov = Overlay {
            hwnd,
            owner,
            factory: factory.clone(),
            gfx: None,
            frame: None,
            bounds: vs,
            monitors: Vec::new(),
            windows: Vec::new(),
            mode: Mode::Hover,
            sel: Rect::default(),
            cursor: (0, 0),
            last_click: None,
            visible: false,
            magnifier,
            res: annot::Res::new(&factory),
            doc: annot::Doc::default(),
            tool: None,
            color: annot::PALETTE[0],
            width: 3.0,
            pending: None,
            blur_bmps: Vec::new(),
            full: None,
            redact: None,
            shape: SelShape::Rect,
            poly: None,
            poly_orig: Vec::new(),
            points_next: false,
            palette_open: false,
            size_hint: false,
            dir_open: false,
            scroll_dir: None,
            armed_action: None,
            before_full: None,
            brush_resize: None,
            pen_pressure: None,
        };
        // Warm up: device, brushes and the screen buffer are allocated now, not on first PrtScrn.
        ov.ensure_gfx();
        capture::grab(&mut ov.frame);
        ov.upload();
        // First present pays for shader/swap-chain setup; do it once while cloaked.
        let _ = ShowWindow(hwnd, SW_SHOWNA);
        ov.render();
        let _ = ShowWindow(hwnd, SW_HIDE);
        OVERLAY.with(|o| *o.borrow_mut() = Some(ov));
    }
}

pub fn set_magnifier(on: bool) {
    with(|o| o.magnifier = on);
}

fn set_cloak(hwnd: HWND, on: bool) {
    let v: BOOL = on.into();
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, &v as *const _ as _, 4);
    }
}

/// Entry point from the hotkey hook. `t0` is when the key was pressed.
pub fn show(t0: Instant) {
    with(|o| o.show(t0));
}

impl Overlay {
    fn ensure_gfx(&mut self) {
        if self.gfx.is_some() {
            return;
        }
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U { width: self.bounds.w() as u32, height: self.bounds.h() as u32 },
                presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
            };
            let Ok(rt) = self.factory.CreateHwndRenderTarget(&props, &hprops) else {
                log::error!("CreateHwndRenderTarget failed");
                return;
            };
            self.gfx = Some(Gfx {
                white: rt.CreateSolidColorBrush(&color(1.0, 1.0, 1.0, 1.0), None).unwrap(),
                black: rt.CreateSolidColorBrush(&color(0.0, 0.0, 0.0, 0.75), None).unwrap(),
                accent: rt.CreateSolidColorBrush(&color(0.15, 0.55, 1.0, 1.0), None).unwrap(),
                dim: rt.CreateSolidColorBrush(&color(0.0, 0.0, 0.0, 0.45), None).unwrap(),
                rt,
                bmp: None,
            });
        }
    }

    /// Copies the frozen frame to the GPU bitmap, (re)creating it on size change.
    fn upload(&mut self) {
        let (Some(g), Some(f)) = (self.gfx.as_mut(), self.frame.as_ref()) else { return };
        unsafe {
            if g.bmp.as_ref().map(|b| b.1) != Some(f.bounds) {
                let props = D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                    dpiX: 96.0,
                    dpiY: 96.0,
                };
                let size = D2D_SIZE_U { width: f.bounds.w() as u32, height: f.bounds.h() as u32 };
                g.bmp = g.rt.CreateBitmap(size, None, 0, &props).ok().map(|b| (b, f.bounds));
            }
            if let Some((b, _)) = &g.bmp {
                let _ = b.CopyFromMemory(None, f.pixels as _, f.stride() as u32);
            }
        }
    }

    fn show(&mut self, t0: Instant) {
        if self.visible {
            return;
        }
        self.full = None;
        // The grab (GDI readback, the slowest step) runs in parallel with showing the
        // still-cloaked window and taking focus. The cloaked window is not in the capture.
        struct SendFrame(Option<Frame>);
        unsafe impl Send for SendFrame {}
        let mut slot = SendFrame(self.frame.take());
        let hwnd = self.hwnd;
        let (ok, t_grab, t_fg) = std::thread::scope(|s| {
            let h = s.spawn(|| {
                let slot = &mut slot;
                let ok = capture::grab(&mut slot.0);
                (ok, t0.elapsed())
            });
            self.monitors = capture::monitors();
            self.windows = capture::window_rects(hwnd);
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                force_foreground(hwnd);
            }
            let t_fg = t0.elapsed();
            let (ok, t_grab) = h.join().unwrap();
            (ok, t_grab, t_fg)
        });
        self.frame = slot.0;
        if !ok {
            log::error!("screen grab failed");
            self.visible = true;
            self.hide();
            return;
        }
        let vs = self.frame.as_ref().unwrap().bounds;
        if vs != self.bounds {
            self.bounds = vs;
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), vs.l, vs.t, vs.w(), vs.h(), SWP_NOACTIVATE);
            }
            if let Some(g) = &self.gfx {
                unsafe {
                    let _ = g.rt.Resize(&D2D_SIZE_U { width: vs.w() as u32, height: vs.h() as u32 });
                }
            }
        }
        self.ensure_gfx();
        self.upload();
        let t_up = t0.elapsed();
        self.redact = None;
        self.mode = Mode::Hover;
        self.sel = Rect::default();
        self.shape = SelShape::Rect;
        self.poly = None;
        self.points_next = false;
        self.palette_open = false;
        self.size_hint = false;
        self.dir_open = false;
        self.scroll_dir = None;
        self.armed_action = None;
        self.before_full = None;
        self.brush_resize = None;
        self.pen_pressure = None;
        self.doc.clear();
        self.tool = None;
        self.pending = None;
        self.blur_bmps.clear();
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        self.cursor = (pt.x, pt.y);
        self.render();
        let t_render = t0.elapsed();
        set_cloak(self.hwnd, false);
        self.visible = true;
        unsafe {
            let _ = ValidateRect(Some(self.hwnd), None);
        }
        log::info!(
            "metric: hotkey->overlay {:.1} ms (grab {:.1} || show+focus {:.1}, upload {:.1}, render {:.1}; {}x{})",
            t0.elapsed().as_secs_f64() * 1000.0,
            t_grab.as_secs_f64() * 1000.0,
            t_fg.as_secs_f64() * 1000.0,
            t_up.as_secs_f64() * 1000.0,
            t_render.as_secs_f64() * 1000.0,
            vs.w(),
            vs.h()
        );
    }

    fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        set_cloak(self.hwnd, true);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn hovered_window(&self) -> Rect {
        let (x, y) = self.cursor;
        self.windows
            .iter()
            .find(|r| r.contains(x, y))
            .copied()
            .or_else(|| self.monitors.iter().map(|m| m.0).find(|r| r.contains(x, y)))
            .unwrap_or(self.bounds)
            .intersect(&self.bounds)
    }

    /// The rect that would be captured right now.
    fn target(&self) -> Rect {
        match self.mode {
            Mode::Hover | Mode::Pressing { .. } => self.hovered_window(),
            _ => self.sel,
        }
    }

    fn scale(&self) -> f32 {
        geom::scale_at(&self.monitors, self.cursor.0, self.cursor.1)
    }

    fn monitor_at(&self, x: i32, y: i32) -> Rect {
        self.monitors.iter().map(|m| m.0).find(|r| r.contains(x, y)).unwrap_or(self.bounds)
    }

    // ! --- Rendering --- !

    fn render(&mut self) {
        let Some(g) = self.gfx.as_ref() else { return };
        let Some((bmp, _)) = g.bmp.as_ref() else { return };
        let o = (self.bounds.l, self.bounds.t);
        let local = |r: &Rect| rf(&r.offset(-o.0, -o.1));
        let full = local(&self.bounds);
        let target = self.target();
        let scale = self.scale();
        unsafe {
            g.rt.BeginDraw();
            g.rt.DrawBitmap(bmp, Some(&full), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
            g.rt.FillRectangle(&full, &g.dim);
            let poly = self.poly.as_ref().filter(|p| p.len() >= 2 && self.mode != Mode::Hover);
            if !target.is_empty() {
                let t = local(&target);
                let geo = poly.filter(|p| p.len() >= 3).and_then(|p| poly_geometry(&self.factory, p, (o.0 as f32, o.1 as f32), true));
                match &geo {
                    // Free-form selection: the bright frame only inside the outline.
                    Some(geo) => {
                        let params = D2D1_LAYER_PARAMETERS {
                            contentBounds: t,
                            geometricMask: std::mem::ManuallyDrop::new(Some(geo.cast().unwrap())),
                            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                            maskTransform: windows_numerics::Matrix3x2::identity(),
                            opacity: 1.0,
                            opacityBrush: std::mem::ManuallyDrop::new(None),
                            layerOptions: D2D1_LAYER_OPTIONS_NONE,
                        };
                        g.rt.PushLayer(&params, None::<&ID2D1Layer>);
                        g.rt.DrawBitmap(bmp, Some(&full), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
                        g.rt.PopLayer();
                    }
                    None if poly.is_some() => {}
                    None => g.rt.DrawBitmap(bmp, Some(&t), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, Some(&t)),
                }
                // Markup is shown over the whole screen (as in Lightshot); the result keeps only the selection.
                self.draw_markup(g, &full);
                if let Some(p) = poly {
                    self.draw_outline(g, p, scale);
                } else {
                    let bw = (scale).max(1.0).round();
                    let border = D2D_RECT_F { left: t.left - bw / 2.0, top: t.top - bw / 2.0, right: t.right + bw / 2.0, bottom: t.bottom + bw / 2.0 };
                    g.rt.DrawRectangle(&border, &g.accent, bw, None);
                    if matches!(self.mode, Mode::Selected | Mode::Grabbing { .. } | Mode::Annotating) {
                        self.draw_handles(g, &t, scale);
                    }
                }
                if self.mode != Mode::Lasso {
                    self.draw_size_label(g, &target, scale);
                }
                if self.toolbar_visible() {
                    self.draw_toolbar(g, scale);
                }
                self.draw_redaction(g, scale);
            }
            let bar = self.shape_bar();
            if !bar.is_empty() {
                let o = (self.bounds.l, self.bounds.t);
                let key = config::current().scroll_capture.key;
                let side = crate::ui::SideActions { recording: crate::record::is_recording(), scroll_key: &key, menu_open: self.dir_open };
                // An open list (colours or directions) takes the hover.
                let hover = if self.palette_open { (i32::MIN, i32::MIN) } else { self.cursor };
                crate::ui::shape_bar(&g.rt, &self.res, &bar, o, self.shape_active(), hover, scale, &side);
                crate::ui::dir_menu(&g.rt, &self.res, &self.dir_rects(), o, self.cursor, scale);
            }
            if self.magnifier_visible() {
                self.draw_magnifier(g, bmp, scale);
            }
            self.draw_size_hint(g);
            if g.rt.EndDraw(None, None).is_err() {
                // Device lost: rebuild on next show.
                self.gfx = None;
            }
        }
    }

    fn draw_markup(&self, g: &Gfx, clip: &D2D_RECT_F) {
        if self.doc.shapes.is_empty() && self.pending.is_none() {
            return;
        }
        let o = (self.bounds.l as f32, self.bounds.t as f32);
        unsafe {
            g.rt.PushAxisAlignedClip(clip, D2D1_ANTIALIAS_MODE_ALIASED);
            for s in &self.doc.shapes {
                if let Some((r, _)) = annot::pixel_op(&s.kind) {
                    let r = &r;
                    if let Some((_, b)) = self.blur_bmps.iter().find(|(br, _)| br == r) {
                        let d = rf(&r.offset(-self.bounds.l, -self.bounds.t));
                        g.rt.DrawBitmap(b, Some(&d), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
                    }
                }
            }
            annot::draw(&g.rt, &self.res, &self.doc.shapes, o);
            if let Some(p) = &self.pending {
                if let Kind::Blur(r) = &p.kind {
                    g.rt.FillRectangle(&rf(&r.offset(-self.bounds.l, -self.bounds.t)), &g.black);
                } else {
                    annot::draw(&g.rt, &self.res, std::slice::from_ref(p), o);
                    if let Kind::Text(pos, _) = &p.kind {
                        // Caret hint: a thin box where typing goes.
                        let h = annot::font_size(p.width) * 1.3;
                        let r = D2D_RECT_F { left: pos.0 - o.0 - 2.0, top: pos.1 - o.1, right: pos.0 - o.0 - 1.0, bottom: pos.1 - o.1 + h };
                        g.rt.FillRectangle(&r, &g.white);
                    }
                }
            }
            g.rt.PopAxisAlignedClip();
        }
    }

    fn toolbar_visible(&self) -> bool {
        matches!(self.mode, Mode::Selected | Mode::Grabbing { .. } | Mode::Annotating | Mode::Vertex { .. } | Mode::MovePoly { .. })
    }

    fn toolbar(&self) -> Vec<Rect> {
        let c = ((self.sel.l + self.sel.r) / 2, (self.sel.t + self.sel.b) / 2);
        // Work area, so the bar of a full-screen selection does not sit on the taskbar.
        let mon = work_area(c.0, c.1).unwrap_or_else(|| self.monitor_at(c.0, c.1));
        // Tools and one colour button; the palette itself is a drop-down (`palette_rects`).
        annot::bar_layout(&self.sel, &mon, geom::scale_at(&self.monitors, c.0, c.1), 1)
    }

    /// Swatches of the open colour drop-down: a 4 × 2 grid under the colour button
    /// (above it when there is no room below).
    fn palette_rects(&self) -> Vec<Rect> {
        if !self.palette_open || !self.toolbar_visible() {
            return Vec::new();
        }
        let bar = self.toolbar();
        let Some(btn) = bar.last() else { return Vec::new() };
        let mon = self.monitor_at(btn.l, btn.t);
        let s = geom::scale_at(&self.monitors, btn.l, btn.t);
        let b = btn.w();
        let gap = (10.0 * s).round() as i32;
        let (cols, rows) = (4, annot::PALETTE.len() as i32 / 4);
        let x = (btn.r - cols * b).max(mon.l + gap).min(mon.r - cols * b - gap);
        let y = if btn.b + gap + rows * b + gap <= mon.b { btn.b + gap } else { btn.t - gap - rows * b };
        (0..annot::PALETTE.len() as i32).map(|i| Rect::new(x + i % cols * b, y + i / cols * b, x + (i % cols + 1) * b, y + (i / cols + 1) * b)).collect()
    }

    fn draw_toolbar(&self, g: &Gfx, scale: f32) {
        let o = (self.bounds.l, self.bounds.t);
        // An open list hides the tooltips under it.
        let hover = if self.palette_open || self.dir_open { (i32::MIN, i32::MIN) } else { self.cursor };
        crate::ui::toolbar(&g.rt, &self.res, &self.toolbar(), o, self.tool, self.color, hover, scale, &[]);
        crate::ui::palette(&g.rt, &self.palette_rects(), o, self.color, self.cursor, scale);
    }

    /// Outline of the size the current tool draws with, at the cursor.
    fn draw_size_hint(&self, g: &Gfx) {
        if !(self.size_hint || self.brush_resize.is_some()) || !self.toolbar_visible() || self.mode == Mode::Annotating || self.is_typing() {
            return;
        }
        // While resizing with F the circle stays where it was anchored.
        let at = self.brush_resize.map_or(self.cursor, |r| r.0);
        let (x, y) = ((at.0 - self.bounds.l) as f32 + 0.5, (at.1 - self.bounds.t) as f32 + 0.5);
        let fs = annot::font_size(self.width);
        let (d, caret) = match self.tool {
            Some(Tool::Blur) => return,
            Some(Tool::Marker) => (self.width * 4.0, None),
            Some(Tool::Number) => (fs * 1.7, None),
            Some(Tool::Text) => (0.0, Some((fs * 0.55, fs * 1.3))),
            _ => (self.width, None),
        };
        let scale = self.scale();
        crate::ui::size_hint(&g.rt, x, y, d, caret, scale);
        let r = d / 2.0 + 8.0 * scale;
        self.label(g, &format!("{}", self.width as i32), x + r, y + r, scale);
    }

    /// Polygon outline; while editing (no tool), round handles on points and small
    /// "+" handles on edge midpoints for adding points.
    fn draw_outline(&self, g: &Gfx, p: &[lasso::Pt], scale: f32) {
        let o = (self.bounds.l as f32, self.bounds.t as f32);
        let closed = self.mode != Mode::Lasso;
        unsafe {
            if let Some(geo) = poly_geometry(&self.factory, p, o, closed) {
                g.rt.DrawGeometry(&geo, &g.accent, 1.5 * scale, None);
            }
            let editing = self.tool.is_none() && matches!(self.mode, Mode::Selected | Mode::Vertex { .. } | Mode::MovePoly { .. });
            if !editing {
                return;
            }
            let tol = self.grip_tol() as f32 * 1.5;
            for (_, m) in lasso::midpoints(p, tol * 3.0) {
                let c = Vector2::new(m.0 - o.0, m.1 - o.1);
                let r = 3.5 * scale;
                if let Some(b) = crate::ui::brush(&g.rt, 0x1C1C1E, 0.85) {
                    g.rt.FillEllipse(&D2D1_ELLIPSE { point: c, radiusX: r, radiusY: r }, &b);
                }
                g.rt.DrawEllipse(&D2D1_ELLIPSE { point: c, radiusX: r, radiusY: r }, &g.accent, 1.2 * scale, None);
            }
            for v in p {
                crate::ui::handle(&g.rt, v.0 - o.0, v.1 - o.1, scale);
            }
        }
    }

    unsafe fn draw_handles(&self, g: &Gfx, t: &D2D_RECT_F, scale: f32) {
        let mx = (t.left + t.right) / 2.0;
        let my = (t.top + t.bottom) / 2.0;
        for (x, y) in [(t.left, t.top), (mx, t.top), (t.right, t.top), (t.left, my), (t.right, my), (t.left, t.bottom), (mx, t.bottom), (t.right, t.bottom)] {
            crate::ui::handle(&g.rt, x, y, scale);
        }
    }

    fn label(&self, g: &Gfx, text: &str, x: f32, y: f32, scale: f32) {
        crate::ui::pill(&g.rt, &self.res, text, x, y, scale, crate::ui::TEXT);
    }

    fn draw_size_label(&self, g: &Gfx, target: &Rect, scale: f32) {
        let text = format!("{} × {}", target.w(), target.h());
        let h = crate::ui::pill_size(&self.res, &text, scale).1 as i32;
        let mon = self.monitor_at(target.l, target.t);
        // Inside the selection when there is no room above or the toolbar sits there.
        let bar_above = matches!(self.mode, Mode::Selected | Mode::Grabbing { .. } | Mode::Annotating) && self.toolbar().first().is_some_and(|r| r.b <= target.t);
        let mut y = target.t - h - (4.0 * scale) as i32;
        if y < mon.t || bar_above {
            y = target.t + (6.0 * scale) as i32;
        }
        self.label(g, &text, (target.l.max(mon.l) + if y > target.t { (6.0 * scale) as i32 } else { 0 } - self.bounds.l) as f32, (y - self.bounds.t) as f32, scale);
    }

    fn magnifier_visible(&self) -> bool {
        self.magnifier && self.full.is_none() && matches!(self.mode, Mode::Hover | Mode::Pressing { .. } | Mode::Drawing { .. } | Mode::Grabbing { .. })
            && !matches!(self.mode, Mode::Grabbing { grip: Grip::Move, .. })
    }

    /// Copies the colour under the cursor and closes capture mode; the clipboard chip shows it.
    fn copy_color(&mut self, rgb: bool) {
        let Some((r, g, b)) = self.pixel(self.cursor.0, self.cursor.1) else { return };
        let text = if rgb { format!("rgb({r}, {g}, {b})") } else { format!("#{r:02X}{g:02X}{b:02X}") };
        self.hide();
        clipboard::set_text(self.owner, &text);
        log::info!("eyedropper: {text}");
    }

    fn draw_magnifier(&self, g: &Gfx, bmp: &ID2D1Bitmap, scale: f32) {
        const SRC: i32 = 15;
        let zoom = (8.0 * scale).round() as i32;
        let size = SRC * zoom;
        let (cx, cy) = self.cursor;
        let mon = self.monitor_at(cx, cy);
        let label_h = (30.0 * scale) as i32;
        let (px, py) = geom::place_near(cx, cy, size, size + label_h, (20.0 * scale) as i32, &mon);
        let (lx, ly) = ((px - self.bounds.l) as f32, (py - self.bounds.t) as f32);
        let dst = D2D_RECT_F { left: lx, top: ly, right: lx + size as f32, bottom: ly + size as f32 };
        let sx = (cx - self.bounds.l - SRC / 2) as f32;
        let sy = (cy - self.bounds.t - SRC / 2) as f32;
        let src = D2D_RECT_F { left: sx, top: sy, right: sx + SRC as f32, bottom: sy + SRC as f32 };
        unsafe {
            g.rt.FillRectangle(&dst, &g.black);
            g.rt.DrawBitmap(bmp, Some(&dst), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, Some(&src));
            // Crosshair around the centre pixel.
            let c0 = lx + (SRC / 2 * zoom) as f32;
            let c1 = ly + (SRC / 2 * zoom) as f32;
            let px_rect = D2D_RECT_F { left: c0, top: c1, right: c0 + zoom as f32, bottom: c1 + zoom as f32 };
            g.rt.DrawLine(Vector2::new(lx, c1 + zoom as f32 / 2.0), Vector2::new(c0, c1 + zoom as f32 / 2.0), &g.dim, 1.0, None);
            g.rt.DrawLine(Vector2::new(c0 + zoom as f32, c1 + zoom as f32 / 2.0), Vector2::new(dst.right, c1 + zoom as f32 / 2.0), &g.dim, 1.0, None);
            g.rt.DrawLine(Vector2::new(c0 + zoom as f32 / 2.0, ly), Vector2::new(c0 + zoom as f32 / 2.0, c1), &g.dim, 1.0, None);
            g.rt.DrawLine(Vector2::new(c0 + zoom as f32 / 2.0, c1 + zoom as f32), Vector2::new(c0 + zoom as f32 / 2.0, dst.bottom), &g.dim, 1.0, None);
            g.rt.DrawRectangle(&px_rect, &g.white, 1.0, None);
            g.rt.DrawRectangle(&dst, &g.white, 1.5 * scale, None);
        }
        let color = self.pixel(cx, cy).map(|(r, gg, b)| format!("  #{r:02X}{gg:02X}{b:02X}")).unwrap_or_default();
        self.label(g, &format!("{}, {}{}   ·   C — копировать цвет", cx, cy, color), lx, ly + size as f32 + 6.0 * scale, scale);
    }

    fn pixel(&self, x: i32, y: i32) -> Option<(u8, u8, u8)> {
        let f = self.frame.as_ref()?;
        if !f.bounds.contains(x, y) {
            return None;
        }
        let i = (y - f.bounds.t) as usize * f.stride() + (x - f.bounds.l) as usize * 4;
        let d = f.data();
        Some((d[i + 2], d[i + 1], d[i]))
    }

    // ! --- Input --- !

    fn grip_tol(&self) -> i32 {
        (6.0 * self.scale()).round() as i32
    }

    fn on_mouse_move(&mut self, x: i32, y: i32) {
        self.cursor = (x, y);
        if let Some((c, _)) = self.brush_resize {
            // The cursor is on the edge of the circle: its distance from the centre is the radius.
            let dist = (((x - c.0) as f32).powi(2) + ((y - c.1) as f32).powi(2)).sqrt();
            self.width = (2.0 * dist / self.hint_factor()).round().clamp(1.0, 40.0);
            self.redraw();
            return;
        }
        match self.mode {
            Mode::Pressing { at } if (x - at.0).abs() > DRAG_THRESHOLD || (y - at.1).abs() > DRAG_THRESHOLD => {
                self.mode = Mode::Drawing { anchor: at };
                self.sel = Rect::from_points(at, (x, y)).intersect(&self.bounds);
            }
            Mode::Drawing { anchor } => self.sel = Rect::from_points(anchor, (x + 1, y + 1)).intersect(&self.bounds),
            Mode::Grabbing { grip, orig, at } => self.sel = geom::apply_grip(&orig, grip, x - at.0, y - at.1, &self.bounds),
            Mode::Annotating => self.extend_pending(x, y),
            Mode::Lasso => {
                if let Some(p) = self.poly.as_mut() {
                    let q = (x as f32 + 0.5, y as f32 + 0.5);
                    if p.last().is_none_or(|l| (l.0 - q.0).abs() + (l.1 - q.1).abs() >= 2.0) {
                        p.push(q);
                    }
                }
                self.sync_poly();
            }
            Mode::Vertex { i } => {
                if let Some(p) = self.poly.as_mut() {
                    if let Some(v) = p.get_mut(i) {
                        *v = ((x.clamp(self.bounds.l, self.bounds.r)) as f32, (y.clamp(self.bounds.t, self.bounds.b)) as f32);
                    }
                }
                self.sync_poly();
            }
            Mode::MovePoly { at } => {
                let b = lasso::bounds(&self.poly_orig);
                // Keep the whole outline on screen.
                let dx = (x - at.0).clamp(self.bounds.l - b.l, self.bounds.r - b.r);
                let dy = (y - at.1).clamp(self.bounds.t - b.t, self.bounds.b - b.b);
                self.poly = Some(self.poly_orig.iter().map(|p| (p.0 + dx as f32, p.1 + dy as f32)).collect());
                self.sync_poly();
            }
            _ => {}
        }
        self.redraw();
    }

    /// `sel` follows the polygon's bounding box.
    fn sync_poly(&mut self) {
        if let Some(p) = &self.poly {
            self.sel = lasso::bounds(p).intersect(&self.bounds);
        }
    }

    /// Buttons of the open direction list: a row beside the long-screenshot button.
    fn dir_rects(&self) -> Vec<Rect> {
        if !self.dir_open {
            return Vec::new();
        }
        let bar = self.shape_bar();
        let Some(btn) = bar.get(crate::ui::SIDE_SCROLL) else { return Vec::new() };
        let mon = self.monitor_at(btn.l, btn.t);
        let s = geom::scale_at(&self.monitors, btn.l, btn.t);
        let (b, n) = (btn.w(), crate::stitch::Dir::ALL.len() as i32);
        let gap = (12.0 * s).round() as i32;
        let x = if btn.r + gap + n * b + gap <= mon.r { btn.r + gap } else { btn.l - gap - n * b };
        (0..n).map(|i| Rect::new(x + i * b, btn.t, x + (i + 1) * b, btn.b)).collect()
    }

    /// Side panel. Before a selection: the three shape buttons at the top of the monitor
    /// under the cursor. Afterwards: a vertical panel beside the selection (right, else
    /// left, else inside) with the shapes and, below a divider, record and long screenshot.
    fn shape_bar(&self) -> Vec<Rect> {
        // Not in image mode (a finished long screenshot) or while checking for personal data.
        if self.full.is_some() || self.redact.is_some() {
            return Vec::new();
        }
        let s = self.scale();
        let b = (34.0 * s).round() as i32;
        let gap = (14.0 * s).round() as i32;
        let n = 3;
        if matches!(self.mode, Mode::Selected | Mode::Annotating | Mode::Vertex { .. } | Mode::MovePoly { .. } | Mode::Grabbing { .. }) {
            // Shapes, a divider gap, then the two actions.
            let (n, sep) = (5, (8.0 * s).round() as i32);
            let bar = self.toolbar();
            let (Some(f), Some(l)) = (bar.first(), bar.last()) else { return Vec::new() };
            let c = ((self.sel.l + self.sel.r) / 2, (self.sel.t + self.sel.b) / 2);
            let mon = work_area(c.0, c.1).unwrap_or_else(|| self.monitor_at(c.0, c.1));
            let pad = (6.0 * s).round() as i32;
            // Keep clear of the markup toolbar (with its panel padding).
            let tb = Rect::new(f.l - gap, f.t - gap, l.r + gap, l.b + gap);
            let h = n * b + sep;
            let top = self.sel.t.max(mon.t + pad);
            let xs = [self.sel.r + gap, self.sel.l - gap - b, self.sel.r - gap - b];
            let ys = [top, tb.t - h, tb.b];
            let col = |x: i32, y: i32| Rect::new(x, y, x + b, y + h);
            let fits = |r: &Rect| r.l >= mon.l + pad && r.r <= mon.r - pad && r.t >= mon.t + pad && r.b <= mon.b - pad && r.intersect(&tb).is_empty();
            let (x, y) = xs
                .iter()
                .enumerate()
                // Inside the selection: step in from its top edge too.
                .flat_map(|(i, &x)| ys.iter().map(move |&y| (x, if i == 2 && y == top { y + gap } else { y })))
                .find(|&(x, y)| fits(&col(x, y)))
                .unwrap_or((xs[2].max(mon.l + pad), top + gap));
            return (0..n)
                .map(|i| {
                    let t = y + i * b + if i >= 3 { sep } else { 0 };
                    Rect::new(x, t, x + b, t + b)
                })
                .collect();
        }
        let (x, y) = if self.mode == Mode::Hover {
            let mon = self.monitor_at(self.cursor.0, self.cursor.1);
            (mon.l + (mon.w() - n * b) / 2, mon.t + (18.0 * s) as i32)
        } else {
            return Vec::new();
        };
        (0..n).map(|i| Rect::new(x + i * b, y, x + (i + 1) * b, y + b)).collect()
    }

    fn shape_active(&self) -> [bool; 3] {
        let points = self.poly.is_some() && self.shape == SelShape::Rect || self.points_next;
        [self.shape == SelShape::Rect && !points, self.shape == SelShape::Lasso, points]
    }

    /// Shape button or key: 0 rectangle, 1 lasso, 2 editable points.
    fn set_shape(&mut self, i: usize) {
        self.commit_text();
        let selected = matches!(self.mode, Mode::Selected);
        match i {
            0 => {
                self.shape = SelShape::Rect;
                self.points_next = false;
                self.poly = None;
            }
            1 => {
                self.shape = SelShape::Lasso;
                self.points_next = false;
                if selected && self.poly.is_none() {
                    // Lasso replaces a rectangle: draw again.
                    self.mode = Mode::Hover;
                    self.sel = Rect::default();
                }
            }
            _ => {
                if selected {
                    if self.poly.is_none() {
                        self.poly = Some(lasso::rect_poly(&self.sel));
                        self.shape = SelShape::Rect;
                    } else if self.shape == SelShape::Rect {
                        // Toggle back to a plain rectangle.
                        self.poly = None;
                    }
                } else {
                    self.shape = SelShape::Rect;
                    self.points_next = !self.points_next;
                }
                self.tool = None;
            }
        }
        self.redraw();
    }

    /// F with a markup tool: change the brush size by moving the mouse, as in Blender.
    /// The circle is anchored so that the cursor starts on its edge; a click or F again
    /// keeps the size, Esc or the right button restores it. Returns true if F was used.
    fn toggle_brush_resize(&mut self) -> bool {
        if self.brush_resize.take().is_some() {
            self.redraw();
            return true;
        }
        if self.tool.is_none() || self.tool == Some(Tool::Blur) || self.mode != Mode::Selected {
            return false;
        }
        let r = (self.width * self.hint_factor() / 2.0).round() as i32;
        self.brush_resize = Some(((self.cursor.0 - r, self.cursor.1), self.width));
        self.redraw();
        true
    }

    /// Esc / right button: back to the size before F. Returns true if a resize was on.
    fn cancel_brush_resize(&mut self) -> bool {
        let Some((_, width)) = self.brush_resize.take() else { return false };
        self.width = width;
        self.redraw();
        true
    }

    /// Diameter of the size outline per unit of width for the current tool.
    fn hint_factor(&self) -> f32 {
        if self.tool == Some(Tool::Marker) { 4.0 } else { 1.0 }
    }

    fn on_lbutton_down(&mut self, x: i32, y: i32) {
        self.cursor = (x, y);
        // A click confirms the size being set with F.
        if self.brush_resize.take().is_some() {
            self.last_click = None;
            self.redraw();
            return;
        }
        if self.redaction_click(x, y) {
            return;
        }
        if self.palette_open {
            // The open drop-down takes the click: pick a colour, or just close.
            if let Some(i) = self.palette_rects().iter().position(|r| r.contains(x, y)) {
                self.color = annot::PALETTE[i];
            }
            self.palette_open = false;
            self.last_click = None;
            self.redraw();
            return;
        }
        if self.dir_open {
            // Same for the direction list: a direction starts the long screenshot.
            if let Some(i) = self.dir_rects().iter().position(|r| r.contains(x, y)) {
                self.scroll_dir = Some(crate::stitch::Dir::ALL[i]);
                self.armed_action = Some(Finish::Scroll);
            }
            self.dir_open = false;
            self.last_click = None;
            self.redraw();
            return;
        }
        if let Some(i) = self.shape_bar().iter().position(|r| r.contains(x, y)) {
            match i {
                crate::ui::SIDE_RECORD => {
                    if crate::record::is_recording() {
                        crate::stop_recording();
                        self.redraw();
                    } else {
                        self.armed_action = Some(Finish::Record);
                    }
                }
                crate::ui::SIDE_SCROLL => {
                    self.commit_text();
                    self.dir_open = true;
                    self.redraw();
                }
                _ => self.set_shape(i),
            }
            self.last_click = None;
            return;
        }
        // Double click (no tool selected): the whole monitor under the cursor.
        if let Some((t, p)) = self.last_click.take() {
            let dbl = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() } as u128;
            let (cx, cy) = unsafe { (GetSystemMetrics(SM_CXDOUBLECLK), GetSystemMetrics(SM_CYDOUBLECLK)) };
            if self.tool.is_none() && t.elapsed().as_millis() <= dbl && (p.0 - x).abs() <= cx && (p.1 - y).abs() <= cy {
                self.commit_text();
                let mon = self.monitor_at(x, y);
                match self.before_full.take() {
                    // Already the whole monitor: back to the selection it replaced.
                    Some((sel, poly)) if self.sel == mon && self.poly.is_none() => {
                        self.sel = sel;
                        self.poly = poly;
                    }
                    _ => {
                        self.before_full = Some((self.sel, self.poly.take()));
                        self.sel = mon;
                    }
                }
                self.mode = Mode::Selected;
                self.redraw();
                return;
            }
        }
        if self.mode == Mode::Selected {
            if let Some(i) = self.toolbar().iter().position(|r| r.contains(x, y)) {
                self.commit_text();
                match annot::TOOLS.get(i) {
                    Some(&t) => self.tool = if self.tool == Some(t) { None } else { Some(t) },
                    None => self.palette_open = true,
                }
                self.redraw();
                return;
            }
            // Polygon selection without a tool: drag points, add points on edges, move it.
            if let (Some(poly), None) = (&self.poly, self.tool) {
                match lasso::hit(poly, (x as f32, y as f32), self.grip_tol() as f32 * 1.5) {
                    Some(lasso::Hit::Vertex(i)) => {
                        self.mode = Mode::Vertex { i };
                        return;
                    }
                    Some(lasso::Hit::Mid(i)) => {
                        if let Some(p) = self.poly.as_mut() {
                            p.insert(i + 1, (x as f32, y as f32));
                        }
                        self.mode = Mode::Vertex { i: i + 1 };
                        self.redraw();
                        return;
                    }
                    Some(lasso::Hit::Inside) => {
                        self.poly_orig = poly.clone();
                        self.mode = Mode::MovePoly { at: (x, y) };
                        return;
                    }
                    None => {}
                }
            }
            let grip = geom::hit_test(&self.sel, x, y, self.grip_tol());
            // With a tool, drag inside or outside the selection draws (as in Lightshot); only
            // the edge grips still resize. What is outside is not part of the result.
            if let (Some(tool), Some(Grip::Move) | None) = (self.tool, grip) {
                self.start_shape(tool, x, y);
                return;
            }
            self.commit_text();
            if let (Some(grip), None) = (grip, &self.poly) {
                self.mode = Mode::Grabbing { grip, orig: self.sel, at: (x, y) };
                return;
            }
        }
        if self.shape == SelShape::Lasso {
            self.poly = Some(vec![(x as f32 + 0.5, y as f32 + 0.5)]);
            self.mode = Mode::Lasso;
            self.redraw();
            return;
        }
        self.poly = None;
        self.mode = Mode::Pressing { at: (x, y) };
        self.redraw();
    }

    fn on_lbutton_up(&mut self) {
        match self.mode {
            Mode::Pressing { at } => {
                // Click without drag: take the highlighted window.
                self.last_click = Some((std::time::Instant::now(), at));
                self.sel = self.hovered_window();
                self.mode = Mode::Selected;
                self.points_after_rect();
            }
            Mode::Drawing { .. } | Mode::Grabbing { .. } => {
                // A click on the selection that did not change it can start a double click.
                if let Mode::Grabbing { orig, at, .. } = self.mode {
                    if orig == self.sel {
                        self.last_click = Some((std::time::Instant::now(), at));
                    }
                }
                self.mode = if self.sel.is_empty() { Mode::Hover } else { Mode::Selected };
                if self.mode == Mode::Selected {
                    self.points_after_rect();
                }
            }
            Mode::Lasso => {
                let s = self.scale();
                let pts = self.poly.take().unwrap_or_default();
                let simple = lasso::simplify(&pts, 1.5 * s);
                let b = lasso::bounds(&simple);
                if simple.len() >= 3 && b.w() > 4 && b.h() > 4 {
                    self.poly = Some(simple);
                    self.sync_poly();
                    self.mode = Mode::Selected;
                } else {
                    // A click with the lasso: the window under the cursor, as a rectangle.
                    self.sel = self.hovered_window();
                    self.mode = Mode::Selected;
                }
            }
            Mode::MovePoly { at } => {
                // The double-click test checks the position, so a real move does not count.
                self.last_click = Some((std::time::Instant::now(), at));
                self.mode = Mode::Selected;
            }
            Mode::Vertex { .. } => self.mode = Mode::Selected,
            Mode::Annotating => {
                self.mode = Mode::Selected;
                if let Some(s) = self.pending.take() {
                    self.commit_shape(s);
                }
            }
            _ => {}
        }
        self.redraw();
    }

    /// "Points" was chosen before selecting: the rectangle becomes an editable polygon.
    fn points_after_rect(&mut self) {
        if self.points_next && !self.sel.is_empty() {
            self.poly = Some(lasso::rect_poly(&self.sel));
            self.points_next = false;
        }
    }

    /// Right click on a point removes it (a polygon keeps at least 3).
    fn remove_point_at(&mut self, x: i32, y: i32) -> bool {
        let tol = self.grip_tol() as f32 * 1.5;
        let Some(p) = self.poly.as_mut() else { return false };
        match lasso::hit(p, (x as f32, y as f32), tol) {
            Some(lasso::Hit::Vertex(i)) => {
                if p.len() > 3 {
                    p.remove(i);
                }
                self.sync_poly();
                self.redraw();
                true
            }
            _ => false,
        }
    }

    // ! --- Markup --- !

    fn start_shape(&mut self, tool: Tool, x: i32, y: i32) {
        let p = (x as f32 + 0.5, y as f32 + 0.5);
        let kind = match tool {
            // A graphics-tablet pen: pressure drives the width and opacity along the stroke.
            Tool::Pen if self.pen_pressure.is_some() => Kind::Brush(vec![(p.0, p.1, self.pen_pressure.unwrap_or(1.0).max(0.05))]),
            Tool::Marker if self.pen_pressure.is_some() => Kind::MarkerBrush(vec![(p.0, p.1, self.pen_pressure.unwrap_or(1.0).max(0.05))]),
            Tool::Pen => Kind::Pen(vec![p]),
            Tool::Marker => Kind::Marker(vec![p]),
            Tool::Line => Kind::Line(p, p),
            Tool::Arrow => Kind::Arrow(p, p),
            Tool::Rect => Kind::Rect(Rect::new(x, y, x, y)),
            Tool::Ellipse => Kind::Ellipse(Rect::new(x, y, x, y)),
            Tool::Blur => Kind::Blur(Rect::new(x, y, x, y)),
            Tool::Number => {
                let n = self.doc.next_number();
                self.doc.push(Shape { kind: Kind::Number(p, n), color: self.color, width: self.width });
                self.redraw();
                return;
            }
            Tool::Text => {
                self.commit_text();
                self.pending = Some(Shape { kind: Kind::Text(p, String::new()), color: self.color, width: self.width });
                self.redraw();
                return;
            }
        };
        self.commit_text();
        self.pending = Some(Shape { kind, color: self.color, width: self.width });
        self.mode = Mode::Annotating;
        unsafe {
            SetCapture(self.hwnd);
        }
        self.redraw();
    }

    fn extend_pending(&mut self, x: i32, y: i32) {
        let pressure = self.pen_pressure;
        let Some(s) = self.pending.as_mut() else { return };
        let p = (x as f32 + 0.5, y as f32 + 0.5);
        let shift = key_down(VK_SHIFT);
        let is_blur = matches!(s.kind, Kind::Blur(_));
        match &mut s.kind {
            Kind::Pen(pts) | Kind::Marker(pts) => pts.push(p),
            Kind::Brush(pts) | Kind::MarkerBrush(pts) => {
                // Without a fresh reading (the pen left mid-stroke) keep the last pressure.
                let last = pts.last().map_or(1.0, |q| q.2);
                pts.push((p.0, p.1, pressure.map_or(last, |v| v.max(0.05))));
            }
            Kind::Line(a, b) | Kind::Arrow(a, b) => {
                *b = p;
                if shift {
                    // Snap to 45° steps.
                    let (dx, dy) = (p.0 - a.0, p.1 - a.1);
                    let ang = (dy.atan2(dx) / std::f32::consts::FRAC_PI_4).round() * std::f32::consts::FRAC_PI_4;
                    let len = (dx * dx + dy * dy).sqrt();
                    *b = (a.0 + len * ang.cos(), a.1 + len * ang.sin());
                }
            }
            Kind::Rect(r) | Kind::Ellipse(r) | Kind::Blur(r) => {
                // While dragging, l/t hold the start corner; normalised on commit.
                r.r = x;
                r.b = y;
                if shift && !is_blur {
                    let d = (r.r - r.l).abs().max((r.b - r.t).abs());
                    r.r = r.l + d * (r.r - r.l).signum();
                    r.b = r.t + d * (r.b - r.t).signum();
                }
            }
            _ => {}
        }
    }

    fn commit_shape(&mut self, mut s: Shape) {
        match &mut s.kind {
            Kind::Rect(r) | Kind::Ellipse(r) | Kind::Blur(r) => {
                *r = Rect::from_points((r.l, r.t), (r.r, r.b));
                if r.is_empty() {
                    return;
                }
            }
            Kind::Text(_, t) if t.is_empty() => return,
            _ => {}
        }
        if let Some((r, smear)) = annot::pixel_op(&s.kind) {
            self.make_blur_bitmap(r, smear);
        }
        self.doc.push(s);
    }

    fn commit_text(&mut self) {
        if matches!(self.pending.as_ref().map(|s| &s.kind), Some(Kind::Text(..))) {
            let s = self.pending.take().unwrap();
            self.commit_shape(s);
            self.redraw();
        }
    }

    fn is_typing(&self) -> bool {
        matches!(self.pending.as_ref().map(|s| &s.kind), Some(Kind::Text(..)))
    }

    fn type_char(&mut self, c: char) {
        if let Some(Shape { kind: Kind::Text(_, t), .. }) = self.pending.as_mut() {
            match c {
                '\u{8}' => {
                    t.pop();
                }
                '\r' => t.push('\n'),
                c if !c.is_control() => t.push(c),
                _ => {}
            }
            self.redraw();
        }
    }

    /// Blur radius for redaction: enough to wipe out letters of the box height.
    fn smear_radius(r: &Rect) -> usize {
        (r.h().min(r.w()) / 2).clamp(4, 40) as usize
    }

    fn block_size(r: &Rect) -> i32 {
        (r.w().min(r.h()) / 6).clamp(6, 16)
    }

    fn make_blur_bitmap(&mut self, r: Rect, smear: bool) {
        let (Some(f), Some(g)) = (self.frame.as_ref(), self.gfx.as_ref()) else { return };
        let r = r.intersect(&f.bounds);
        if r.is_empty() {
            return;
        }
        let mut patch = f.crop(&r);
        if smear {
            crate::redact::blur(&mut patch, r.w() as usize, r.h() as usize, (0, 0, r.w(), r.h()), Self::smear_radius(&r));
        } else {
            annot::pixelate(&mut patch, r.w() as usize * 4, (r.l, r.t), (r.w(), r.h()), &r, Self::block_size(&r));
        }
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            let size = D2D_SIZE_U { width: r.w() as u32, height: r.h() as u32 };
            if let Ok(b) = g.rt.CreateBitmap(size, Some(patch.as_ptr() as _), r.w() as u32 * 4, &props) {
                self.blur_bmps.push((r, b));
            }
        }
    }

    /// Also applies to the shape being drawn right now, so the wheel thickens a line
    /// mid-stroke (as in Lightshot).
    fn set_width(&mut self, delta: f32) {
        self.width = (self.width + delta).clamp(1.0, 40.0);
        if let Some(p) = self.pending.as_mut() {
            p.width = self.width;
        }
        // Show the size outline now; the timer hides it shortly after the last change.
        self.size_hint = true;
        unsafe {
            SetTimer(Some(self.hwnd), SIZE_HINT_TIMER, SIZE_HINT_MS, None);
        }
        self.redraw();
    }

    /// Returns true if the key was used by markup.
    fn markup_key(&mut self, vk: VIRTUAL_KEY, ctrl: bool) -> bool {
        if ctrl {
            let done = match vk {
                VK_Z => {
                    self.commit_text();
                    self.doc.undo()
                }
                VK_Y => self.doc.redo(),
                _ => return false,
            };
            if done {
                self.redraw();
            }
            return true;
        }
        if self.mode != Mode::Selected || self.is_typing() {
            return false;
        }
        let keys = &config::current().tools;
        if let Some(i) = keys.tool_keys().iter().position(|&k| k == vk.0 as u32) {
            let t = annot::TOOLS[i];
            self.tool = if self.tool == Some(t) { None } else { Some(t) };
        } else if (0x31..=0x38).contains(&vk.0) {
            self.color = annot::PALETTE[(vk.0 - 0x31) as usize];
        } else if vk == VK_OEM_4 || vk == VK_OEM_MINUS || vk == VK_SUBTRACT {
            self.set_width(-1.0);
        } else if vk == VK_OEM_6 || vk == VK_OEM_PLUS || vk == VK_ADD {
            self.set_width(1.0);
        } else {
            return false;
        }
        self.redraw();
        true
    }

    /// Selection pixels with markup burned in. Without markup this is a plain crop (the M1 path).
    fn render_output(&self, target: &Rect) -> Option<(u32, u32, Vec<u8>)> {
        if let Some(full) = &self.full {
            return self.render_output_full(full, target);
        }
        let dims = (target.w() as u32, target.h() as u32);
        let f = self.frame.as_ref()?;
        let mut px = f.crop(target);
        if self.doc.shapes.is_empty() {
            return Some((dims.0, dims.1, px));
        }
        let (w, h) = (target.w(), target.h());
        for s in &self.doc.shapes {
            if let Some((full_r, smear)) = annot::pixel_op(&s.kind) {
                let full = &full_r;
                // Same blocks as the preview: pixelate the whole patch, then copy the visible part.
                let r = full.intersect(target);
                if r.is_empty() {
                    continue;
                }
                let mut patch = f.crop(full);
                let fr = full.intersect(&f.bounds);
                if smear {
                    crate::redact::blur(&mut patch, fr.w() as usize, fr.h() as usize, (0, 0, fr.w(), fr.h()), Self::smear_radius(&fr));
                } else {
                    annot::pixelate(&mut patch, fr.w() as usize * 4, (fr.l, fr.t), (fr.w(), fr.h()), &fr, Self::block_size(&fr));
                }
                for y in r.t..r.b {
                    let src = (y - fr.t) as usize * fr.w() as usize * 4 + (r.l - fr.l) as usize * 4;
                    let dst = (y - target.t) as usize * w as usize * 4 + (r.l - target.l) as usize * 4;
                    let n = r.w() as usize * 4;
                    px[dst..dst + n].copy_from_slice(&patch[src..src + n]);
                }
            }
        }
        if self.doc.shapes.iter().all(|s| annot::pixel_op(&s.kind).is_some()) {
            return Some((dims.0, dims.1, px));
        }
        match wic_render(&self.factory, &self.res, &px, w, h, &self.doc.shapes, (target.l as f32, target.t as f32), 1.0) {
            Ok(out) => Some((dims.0, dims.1, out)),
            Err(e) => {
                log::error!("markup render failed: {e}");
                Some((dims.0, dims.1, px))
            }
        }
    }

    fn nudge(&mut self, dx: i32, dy: i32) {
        if self.mode == Mode::Selected {
            if let Some(p) = self.poly.as_mut() {
                let b = lasso::bounds(p);
                let (dx, dy) = (dx.clamp(self.bounds.l - b.l, self.bounds.r - b.r), dy.clamp(self.bounds.t - b.t, self.bounds.b - b.b));
                p.iter_mut().for_each(|v| *v = (v.0 + dx as f32, v.1 + dy as f32));
                self.sync_poly();
                self.redraw();
                return;
            }
            self.sel = self.sel.offset(dx, dy).clamp_move(&self.bounds);
        } else {
            // No selection yet: arrows move the cursor for pixel-precise starts.
            let (x, y) = (self.cursor.0 + dx, self.cursor.1 + dy);
            unsafe {
                let _ = SetCursorPos(x, y);
            }
            self.cursor = (x, y);
        }
        self.redraw();
    }

    fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn cursor_for(&self, x: i32, y: i32) -> PCWSTR {
        if self.palette_open {
            return if self.palette_rects().iter().any(|r| r.contains(x, y)) { IDC_HAND } else { IDC_ARROW };
        }
        if self.dir_open {
            return if self.dir_rects().iter().any(|r| r.contains(x, y)) { IDC_HAND } else { IDC_ARROW };
        }
        if self.shape_bar().iter().any(|r| r.contains(x, y)) || self.toolbar_visible() && self.toolbar().iter().any(|r| r.contains(x, y)) {
            return IDC_HAND;
        }
        // With a markup tool the selection is a canvas: no "move" cursor over it. Only the
        // edge grips of a rectangle still resize.
        if self.tool.is_some() && self.toolbar_visible() {
            return match geom::hit_test(&self.sel, x, y, self.grip_tol()) {
                Some(Grip::Edge { l, t, r, b }) if self.poly.is_none() && self.mode == Mode::Selected => match (l || r, t || b) {
                    (true, true) if (l && t) || (r && b) => IDC_SIZENWSE,
                    (true, true) => IDC_SIZENESW,
                    (true, false) => IDC_SIZEWE,
                    _ => IDC_SIZENS,
                },
                _ => IDC_CROSS,
            };
        }
        if let (Some(p), Mode::Selected, None) = (&self.poly, self.mode, self.tool) {
            return match lasso::hit(p, (x as f32, y as f32), self.grip_tol() as f32 * 1.5) {
                Some(lasso::Hit::Vertex(_)) | Some(lasso::Hit::Mid(_)) => IDC_HAND,
                Some(lasso::Hit::Inside) => IDC_SIZEALL,
                None => IDC_CROSS,
            };
        }
        if !matches!(self.mode, Mode::Selected) {
            return IDC_CROSS;
        }
        match geom::hit_test(&self.sel, x, y, self.grip_tol()) {
            Some(Grip::Move) => IDC_SIZEALL,
            Some(Grip::Edge { l, t, r, b }) => match (l || r, t || b) {
                (true, true) if (l && t) || (r && b) => IDC_SIZENWSE,
                (true, true) => IDC_SIZENESW,
                (true, false) => IDC_SIZEWE,
                _ => IDC_SIZENS,
            },
            None => IDC_CROSS,
        }
    }

    /// Hides the overlay and returns the follow-up work, which the caller runs after
    /// releasing the overlay borrow (dialogs and drag loops pump messages).
    fn finish(&mut self, action: Finish, t0: Instant) -> Option<Box<dyn FnOnce()>> {
        let target = self.target();
        if target.is_empty() {
            return None;
        }
        self.commit_text();
        let (w, h, mut bgra) = self.render_output(&target)?;
        // Free-form selection: outside the outline becomes transparent (white for apps
        // that ignore alpha).
        let masked = self.poly.as_ref().filter(|p| p.len() >= 3).map(|p| lasso::mask(&mut bgra, w as usize, h as usize, (target.l, target.t), p)).is_some();
        let img = Arc::new(Image { w, h, bgra });
        let t_crop = t0.elapsed();
        self.hide();
        let t_hide = t0.elapsed();
        let owner = self.owner;
        match action {
            Finish::Copy => {
                let ok = if clipboard::is_huge(&img) {
                    clipboard::set_png_only(owner, &img)
                } else if masked {
                    clipboard::set_image_alpha(owner, img.clone())
                } else {
                    clipboard::set_image(owner, img.clone())
                };
                log::info!(
                    "metric: ctrl+c->clipboard {:.1} ms (crop {:.1}, hide {:.1}; {}x{}, ok={ok})",
                    t0.elapsed().as_secs_f64() * 1000.0,
                    t_crop.as_secs_f64() * 1000.0,
                    t_hide.as_secs_f64() * 1000.0,
                    target.w(),
                    target.h()
                );
                if config::current().redaction.background {
                    background_check(img.clone());
                }
                history::add_async(img, "capture");
                None
            }
            Finish::CopyPath => Some(Box::new(move || {
                if let Some(p) = history::add(&img, "capture") {
                    clipboard::set_text(owner, &format!("\"{}\"", p.display()));
                }
            })),
            Finish::Save => {
                history::run_async(move || {
                    if let Some(p) = history::add(&img, "capture") {
                        let dir = config::current().save_dir();
                        match history::copy_to(&p, &dir) {
                            Some(d) => log::info!("saved {}", d.display()),
                            None => log::error!("save to {} failed", dir.display()),
                        }
                    }
                });
                None
            }
            Finish::SaveAs => Some(Box::new(move || {
                if let Some(path) = save_dialog(owner) {
                    let png = if masked { crate::imageio::encode_png_rgba(&img, png::Compression::Balanced) } else { crate::imageio::encode_png(&img, png::Compression::Balanced) };
                    if let Err(e) = std::fs::write(&path, png) {
                        log::error!("save {} failed: {e}", path.display());
                    }
                }
                history::add_async(img, "capture");
            })),
            Finish::Scroll => {
                // Picked from the side button's list, or the configured one for the key.
                let dir = self.scroll_dir.take().unwrap_or_else(|| crate::stitch::Dir::parse(&config::current().scroll_capture.direction));
                Some(Box::new(move || crate::scroll::start(target, dir)))
            }
            Finish::Record => {
                // The area, not the pixels: recording grabs live frames.
                let cfg = config::current().record;
                if let Some(r) = crate::record::start(target, cfg.fps, cfg.cursor, crate::record::AudioSources::parse(&cfg.audio)) {
                    crate::ink::with(|i| {
                        i.rec_rect = Some(r);
                        i.request_render();
                    });
                    // Pause / stop buttons next to the area.
                    crate::recbar::show(r);
                    // Tick the timer and blinking dot of the REC label.
                    std::thread::spawn(|| {
                        while crate::record::is_recording() {
                            std::thread::sleep(std::time::Duration::from_millis(200));
                            crate::run_on_main(|| {
                                crate::ink::with(|i| i.request_render());
                            });
                        }
                    });
                }
                None
            }
            Finish::Ocr => {
                crate::ocr_to_clipboard(img.clone());
                history::add_async(img, "capture");
                None
            }
            Finish::Drag => Some(Box::new(move || {
                if let Some(p) = history::add(&img, "capture") {
                    crate::dragdrop::drag_files(&[p], Some(&img), true);
                }
            })),
        }
    }
}

/// Path through `pts` (screen coordinates) in window coordinates.
fn poly_geometry(factory: &ID2D1Factory, pts: &[lasso::Pt], o: (f32, f32), closed: bool) -> Option<ID2D1PathGeometry> {
    unsafe {
        let geo = factory.CreatePathGeometry().ok()?;
        let sink = geo.Open().ok()?;
        let v = |p: &lasso::Pt| Vector2::new(p.0 - o.0, p.1 - o.1);
        sink.BeginFigure(v(pts.first()?), D2D1_FIGURE_BEGIN_FILLED);
        let rest: Vec<Vector2> = pts[1..].iter().map(v).collect();
        sink.AddLines(&rest);
        sink.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
        sink.Close().ok()?;
        Some(geo)
    }
}

/// SetForegroundWindow is refused unless we own the last input; attach to the
/// foreground thread's input queue for the call.
pub unsafe fn force_foreground(hwnd: HWND) {
    unsafe {
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        let attached = fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(me, fg_thread, false);
        }
    }
}

fn lparam_pt(hwnd: HWND, lp: LPARAM) -> (i32, i32) {
    let _ = hwnd;
    let x = (lp.0 & 0xFFFF) as i16 as i32;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
    let b = with(|o| (o.bounds.l, o.bounds.t)).unwrap_or((0, 0));
    (x + b.0, y + b.1)
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(vk.0 as i32) < 0 }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                with(|o| o.render());
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEMOVE => {
                let (x, y) = lparam_pt(hwnd, lp);
                with(|o| o.on_mouse_move(x, y));
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                SetCapture(hwnd);
                let (x, y) = lparam_pt(hwnd, lp);
                with(|o| o.on_lbutton_down(x, y));
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                with(|o| o.on_lbutton_up());
                // A side button (record, long screenshot) acts on release.
                if let Some(Some(action)) = with(|o| o.armed_action.take()) {
                    finish(action, Instant::now());
                }
                LRESULT(0)
            }
            // Pen (graphics tablet): remember its pressure, then let Windows turn the
            // event into the usual mouse messages, which do the drawing.
            WM_POINTERDOWN | WM_POINTERUPDATE => {
                if let Some(p) = annot::pen_pressure(wp) {
                    with(|o| o.pen_pressure = Some(p));
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_POINTERLEAVE => {
                with(|o| o.pen_pressure = None);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_RBUTTONUP => {
                // The right button cancels a size change started with F.
                if with(|o| o.cancel_brush_resize()) == Some(true) {
                    return LRESULT(0);
                }
                let (x, y) = lparam_pt(hwnd, lp);
                if with(|o| o.remove_point_at(x, y)) != Some(true) {
                    with(|o| o.hide());
                }
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let c = with(|o| o.cursor_for(pt.x, pt.y)).unwrap_or(IDC_CROSS);
                SetCursor(LoadCursorW(None, c).ok());
                LRESULT(1)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let t0 = Instant::now();
                let vk = VIRTUAL_KEY(wp.0 as u16);
                let ctrl = key_down(VK_CONTROL);
                let shift = key_down(VK_SHIFT);
                let step = if shift { 10 } else { 1 };
                // Esc closes the colour drop-down first.
                if vk == VK_ESCAPE && with(|o| std::mem::take(&mut o.palette_open) | std::mem::take(&mut o.dir_open) | o.cancel_brush_resize()).unwrap_or(false) {
                    with(|o| o.redraw());
                    return LRESULT(0);
                }
                let typing = with(|o| o.is_typing()).unwrap_or(false);
                if typing && !ctrl {
                    // Text tool: Esc and Enter finish the text; the rest arrives as WM_CHAR.
                    if vk == VK_ESCAPE || (vk == VK_RETURN && !shift) {
                        with(|o| o.commit_text());
                    }
                    return LRESULT(0);
                }
                let alt = key_down(VK_MENU);
                let cfg = config::current();
                if with(|o| o.redact.as_ref().is_some_and(|r| !r.busy)).unwrap_or(false) && (vk == VK_RETURN || vk == VK_ESCAPE) {
                    with(|o| {
                        if vk == VK_RETURN {
                            o.apply_redaction();
                        } else {
                            o.redact = None;
                            o.redraw();
                        }
                    });
                    return LRESULT(0);
                }
                if config::hotkey_is(&cfg.redaction.key, vk.0 as u32, ctrl, shift, alt) {
                    with(|o| o.start_redaction());
                    return LRESULT(0);
                }
                if config::hotkey_is(&cfg.scroll_capture.key, vk.0 as u32, ctrl, shift, alt) && with(|o| o.full.is_none()).unwrap_or(false) {
                    finish(Finish::Scroll, t0);
                    return LRESULT(0);
                }
                // Eyedropper: C copies the colour under the cursor as #RRGGBB, Shift+C as rgb(r, g, b).
                if vk == VK_C && !ctrl && !alt && with(|o| o.magnifier_visible()).unwrap_or(false) {
                    with(|o| o.copy_color(shift));
                    return LRESULT(0);
                }
                // F with a markup tool sets the brush size (without a tool it is the lasso).
                if vk == VK_F && !ctrl && !alt && with(|o| o.toggle_brush_resize()) == Some(true) {
                    return LRESULT(0);
                }
                if !ctrl && !alt && with(|o| o.full.is_none() && matches!(o.mode, Mode::Hover | Mode::Selected)).unwrap_or(false) {
                    let i = match vk {
                        VK_Q => Some(0),
                        VK_F => Some(1),
                        VK_V => Some(2),
                        _ => None,
                    };
                    if let Some(i) = i {
                        with(|o| o.set_shape(i));
                        return LRESULT(0);
                    }
                }
                if with(|o| o.markup_key(vk, ctrl)).unwrap_or(false) {
                    return LRESULT(0);
                }
                match vk {
                    VK_ESCAPE => {
                        with(|o| o.hide());
                    }
                    VK_LEFT => {
                        with(|o| o.nudge(-step, 0));
                    }
                    VK_RIGHT => {
                        with(|o| o.nudge(step, 0));
                    }
                    VK_UP => {
                        with(|o| o.nudge(0, -step));
                    }
                    VK_DOWN => {
                        with(|o| o.nudge(0, step));
                    }
                    VK_C if ctrl => finish(if shift { Finish::CopyPath } else { Finish::Copy }, t0),
                    VK_S if ctrl => finish(if shift { Finish::SaveAs } else { Finish::Save }, t0),
                    VK_D if ctrl => finish(Finish::Drag, t0),
                    VK_T if ctrl => finish(Finish::Ocr, t0),
                    VK_R if ctrl => finish(Finish::Record, t0),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CHAR => {
                if let Some(c) = char::from_u32(wp.0 as u32) {
                    // Enter without Shift is handled in WM_KEYDOWN as "finish text".
                    if !(c == '\r' && !key_down(VK_SHIFT)) {
                        with(|o| o.type_char(c));
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = (wp.0 >> 16) as u16 as i16;
                with(|o| o.set_width(if delta > 0 { 1.0 } else { -1.0 }));
                LRESULT(0)
            }
            WM_TIMER if wp.0 == SIZE_HINT_TIMER => {
                let _ = KillTimer(Some(hwnd), SIZE_HINT_TIMER);
                with(|o| {
                    o.size_hint = false;
                    o.redraw();
                });
                LRESULT(0)
            }
            WM_KILLFOCUS => LRESULT(0),
            WM_DPICHANGED => LRESULT(0), // keep spanning the virtual screen in physical pixels
            WM_DISPLAYCHANGE => {
                // Recreate the render target at the new size on next show.
                with(|o| o.gfx = None);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn finish(action: Finish, t0: Instant) {
    if let Some(Some(next)) = with(|o| o.finish(action, t0)) {
        next();
    }
}

fn save_dialog(owner: HWND) -> Option<std::path::PathBuf> {
    use windows::Win32::UI::Controls::Dialogs::*;
    let stem = crate::names::format_stem(&config::current().save.filename, &crate::names::now());
    let mut buf = [0u16; 1024];
    for (i, c) in format!("{stem}.png").encode_utf16().take(1000).enumerate() {
        buf[i] = c;
    }
    let dir: Vec<u16> = config::current().save_dir().as_os_str().encode_wide().chain(Some(0)).collect();
    let mut ofn = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: w!("PNG\0*.png\0"),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrInitialDir: PCWSTR(dir.as_ptr()),
        lpstrDefExt: w!("png"),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    unsafe {
        let _ = SetForegroundWindow(owner);
        if !GetSaveFileNameW(&mut ofn).as_bool() {
            return None;
        }
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

/// Renders `px` (top-down BGRA, w×h) plus vector markup into a new buffer, using a WIC
/// render target so the output matches the on-screen drawing.
/// `scale` maps markup coordinates (relative to `origin`) to output pixels; 1.0 except
/// for previews of larger images.
pub(crate) fn wic_render(factory: &ID2D1Factory, res: &annot::Res, px: &[u8], w: i32, h: i32, shapes: &[Shape], origin: (f32, f32), scale: f32) -> Result<Vec<u8>> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::*;
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let bmp = wic.CreateBitmap(w as u32, h as u32, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let rt = factory.CreateWicBitmapRenderTarget(&bmp, &props)?;
        let bprops = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let src = rt.CreateBitmap(D2D_SIZE_U { width: w as u32, height: h as u32 }, Some(px.as_ptr() as _), w as u32 * 4, &bprops)?;
        rt.BeginDraw();
        rt.DrawBitmap(&src, None, 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
        rt.SetTransform(&windows_numerics::Matrix3x2 { M11: scale, M12: 0.0, M21: 0.0, M22: scale, M31: 0.0, M32: 0.0 });
        annot::draw(&rt, res, shapes, origin);
        rt.EndDraw(None, None)?;
        let mut out = vec![0u8; (w * h * 4) as usize];
        bmp.CopyPixels(std::ptr::null(), w as u32 * 4, &mut out)?;
        Ok(out)
    }
}

// ! --- Image mode (M14) --- !

pub struct FullImage {
    img: Arc<Image>,
    /// Where the scaled preview sits on screen (virtual-screen pixels).
    rect: Rect,
}

/// Opens markup for a large image (scaled to fit the monitor under the cursor) with the
/// usual finish actions working on the full-resolution image.
pub fn show_image(img: Arc<Image>) {
    with(|o| o.show_image(img));
}

fn crop_image(img: &Image, r: &Rect) -> Vec<u8> {
    let mut out = Vec::with_capacity((r.w() * r.h() * 4) as usize);
    for y in r.t..r.b {
        let s = (y as usize * img.w as usize + r.l as usize) * 4;
        out.extend_from_slice(&img.bgra[s..s + r.w() as usize * 4]);
    }
    out
}

impl Overlay {
    fn show_image(&mut self, img: Arc<Image>) {
        if self.visible || img.w == 0 || img.h == 0 {
            return;
        }
        if !capture::grab(&mut self.frame) {
            return;
        }
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        self.monitors = capture::monitors();
        self.windows.clear();
        let f = self.frame.as_ref().unwrap();
        let vs = f.bounds;
        let mon = self.monitors.iter().map(|m| m.0).find(|r| r.contains(pt.x, pt.y)).unwrap_or(vs);
        let s = geom::scale_at(&self.monitors, pt.x, pt.y);
        let margin = (48.0 * s) as i32;
        let preview = crate::imageio::thumbnail(&img, (mon.w() - 2 * margin).max(64) as u32, (mon.h() - 2 * margin).max(64) as u32);
        let rect = Rect::new(mon.l + (mon.w() - preview.w as i32) / 2, mon.t + (mon.h() - preview.h as i32) / 2, 0, 0);
        let rect = Rect::new(rect.l, rect.t, rect.l + preview.w as i32, rect.t + preview.h as i32);
        // Synthetic frame: dark backdrop with the preview pasted in.
        unsafe {
            let px = std::slice::from_raw_parts_mut(f.pixels, f.stride() * vs.h() as usize);
            for p in px.chunks_exact_mut(4) {
                p.copy_from_slice(&[0x1A, 0x1A, 0x1A, 255]);
            }
            for y in 0..preview.h as usize {
                let dst = (rect.t - vs.t) as usize * f.stride() + y * f.stride() + (rect.l - vs.l) as usize * 4;
                let src = y * preview.w as usize * 4;
                px[dst..dst + preview.w as usize * 4].copy_from_slice(&preview.bgra[src..src + preview.w as usize * 4]);
            }
        }
        if vs != self.bounds {
            self.bounds = vs;
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), vs.l, vs.t, vs.w(), vs.h(), SWP_NOACTIVATE);
            }
            if let Some(g) = &self.gfx {
                unsafe {
                    let _ = g.rt.Resize(&D2D_SIZE_U { width: vs.w() as u32, height: vs.h() as u32 });
                }
            }
        }
        self.ensure_gfx();
        self.upload();
        self.full = Some(FullImage { img, rect });
        self.redact = None;
        self.mode = Mode::Selected;
        self.sel = rect;
        self.doc.clear();
        self.tool = None;
        self.pending = None;
        self.blur_bmps.clear();
        self.cursor = (pt.x, pt.y);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            force_foreground(self.hwnd);
        }
        self.render();
        set_cloak(self.hwnd, false);
        self.visible = true;
    }

    fn render_output_full(&self, full: &FullImage, target: &Rect) -> Option<(u32, u32, Vec<u8>)> {
        let img = &full.img;
        let sx = img.w as f32 / full.rect.w() as f32;
        let sy = img.h as f32 / full.rect.h() as f32;
        let bounds = Rect::new(0, 0, img.w as i32, img.h as i32);
        let map = |r: &Rect| {
            Rect::new(
                ((r.l - full.rect.l) as f32 * sx).floor() as i32,
                ((r.t - full.rect.t) as f32 * sy).floor() as i32,
                ((r.r - full.rect.l) as f32 * sx).ceil() as i32,
                ((r.b - full.rect.t) as f32 * sy).ceil() as i32,
            )
            .intersect(&bounds)
        };
        let t = map(target);
        if t.is_empty() {
            return None;
        }
        let mut px = crop_image(img, &t);
        for s in &self.doc.shapes {
            if let Some((r, smear)) = annot::pixel_op(&s.kind) {
                let br = map(&r).intersect(&t);
                if !br.is_empty() {
                    if smear {
                        crate::redact::blur(&mut px, t.w() as usize, t.h() as usize, (br.l - t.l, br.t - t.t, br.r - t.l, br.b - t.t), Self::smear_radius(&br));
                    } else {
                        annot::pixelate(&mut px, t.w() as usize * 4, (t.l, t.t), (t.w(), t.h()), &br, Self::block_size(&br));
                    }
                }
            }
        }
        let dims = (t.w() as u32, t.h() as u32);
        if self.doc.shapes.iter().all(|s| annot::pixel_op(&s.kind).is_some()) {
            return Some((dims.0, dims.1, px));
        }
        // Markup coordinates are preview pixels; map them onto the full image.
        let origin = (full.rect.l as f32 + t.l as f32 / sx, full.rect.t as f32 + t.t as f32 / sy);
        match wic_render(&self.factory, &self.res, &px, t.w(), t.h(), &self.doc.shapes, origin, sx) {
            Ok(out) => Some((dims.0, dims.1, out)),
            Err(e) => {
                log::error!("markup render failed: {e}");
                Some((dims.0, dims.1, px))
            }
        }
    }

}

// ! --- Check before sending (M15) --- !

pub struct RedactUi {
    busy: bool,
    seq: u32,
    /// Findings in overlay coordinates: box, kind, enabled.
    items: Vec<(Rect, crate::redact::Kind, bool)>,
}

static REDACT_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Last background check result: the copied image and what was found in it (image pixels).
static PENDING: std::sync::Mutex<Option<(Arc<Image>, Vec<crate::redact::Finding>)>> = std::sync::Mutex::new(None);

pub fn start_redaction() {
    with(|o| o.start_redaction());
}

fn ocr_findings(img: &Image) -> std::result::Result<Vec<crate::redact::Finding>, crate::ocr::OcrError> {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
    let t0 = Instant::now();
    let lines = crate::ocr::recognize_words(img)?;
    let found = crate::redact::find(&lines, &config::current().redaction.detectors());
    log::info!("redaction: {} finding(s) in {}x{} ({:.0} ms)", found.len(), img.w, img.h, t0.elapsed().as_secs_f64() * 1000.0);
    Ok(found)
}

fn no_ocr_notice() {
    crate::notify("Shelf: OCR недоступен", "Нет языкового пакета распознавания (ru/en). Параметры → Время и язык → Язык.");
}

impl Overlay {
    fn start_redaction(&mut self) {
        let target = self.target();
        if target.is_empty() || self.redact.as_ref().is_some_and(|r| r.busy) {
            return;
        }
        self.commit_text();
        // Analyse the pixels as they are now (full resolution in image mode).
        let (img, factor) = match &self.full {
            Some(f) => {
                let sx = f.img.w as f32 / f.rect.w() as f32;
                let t = Rect::new(
                    ((target.l - f.rect.l) as f32 * sx) as i32,
                    ((target.t - f.rect.t) as f32 * sx) as i32,
                    ((target.r - f.rect.l) as f32 * sx) as i32,
                    ((target.b - f.rect.t) as f32 * sx) as i32,
                )
                .intersect(&Rect::new(0, 0, f.img.w as i32, f.img.h as i32));
                (Image { w: t.w() as u32, h: t.h() as u32, bgra: crop_image(&f.img, &t) }, sx)
            }
            None => {
                let Some(fr) = self.frame.as_ref() else { return };
                (Image { w: target.w() as u32, h: target.h() as u32, bgra: fr.crop(&target) }, 1.0)
            }
        };
        let origin = (target.l as f32, target.t as f32);
        let seq = REDACT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        self.redact = Some(RedactUi { busy: true, seq, items: Vec::new() });
        self.redraw();
        let pad = config::current().redaction.padding as f32;
        std::thread::spawn(move || {
            let res = ocr_findings(&img);
            crate::run_on_main(move || {
                with(|o| o.redaction_result(seq, res, factor, origin, pad));
            });
        });
    }

    fn redaction_result(&mut self, seq: u32, res: std::result::Result<Vec<crate::redact::Finding>, crate::ocr::OcrError>, factor: f32, origin: (f32, f32), pad: f32) {
        if !self.visible || self.redact.as_ref().map(|r| r.seq) != Some(seq) {
            return;
        }
        let found = match res {
            Ok(f) => f,
            Err(crate::ocr::OcrError::NoLanguages) => {
                self.redact = None;
                no_ocr_notice();
                self.redraw();
                return;
            }
            Err(crate::ocr::OcrError::Failed(e)) => {
                log::error!("redaction OCR failed: {e}");
                self.redact = None;
                self.redraw();
                return;
            }
        };
        if found.is_empty() {
            self.redact = None;
            self.redraw();
            crate::chip::show(crate::chip::Content::Notice("ничего подозрительного".into()), self.cursor);
            return;
        }
        let items = found
            .iter()
            .map(|f| {
                let (l, t, r, b) = f.rect;
                let r = Rect::new(
                    (origin.0 + (l - pad) / factor).floor() as i32,
                    (origin.1 + (t - pad) / factor).floor() as i32,
                    (origin.0 + (r + pad) / factor).ceil() as i32,
                    (origin.1 + (b + pad) / factor).ceil() as i32,
                );
                (r, f.kind, true)
            })
            .collect();
        self.redact = Some(RedactUi { busy: false, seq, items });
        self.redraw();
    }

    /// Enter: burn the enabled findings into the markup (irreversible in the output pixels).
    fn apply_redaction(&mut self) {
        let Some(ui) = self.redact.take() else { return };
        let style = config::current().redaction.style.to_ascii_lowercase();
        for (r, _, on) in ui.items {
            if !on {
                continue;
            }
            let kind = match style.as_str() {
                "pixelate" => Kind::Blur(r),
                "blur" => Kind::Smear(r),
                _ => Kind::Fill(r),
            };
            self.commit_shape(Shape { kind, color: 0x000000, width: self.width });
        }
        self.redraw();
    }

    /// Click on a finding toggles it. Returns true if the click was used.
    fn redaction_click(&mut self, x: i32, y: i32) -> bool {
        let Some(ui) = self.redact.as_mut() else { return false };
        if let Some(item) = ui.items.iter_mut().find(|(r, _, _)| r.contains(x, y)) {
            item.2 = !item.2;
            self.redraw();
            return true;
        }
        false
    }

    fn draw_redaction(&self, g: &Gfx, scale: f32) {
        let Some(ui) = &self.redact else { return };
        let o = (self.bounds.l, self.bounds.t);
        let t = self.target();
        if ui.busy {
            self.label(g, "Проверка на личные данные…", (t.l - o.0) as f32, (t.t - o.1) as f32 + 4.0 * scale, scale);
            return;
        }
        unsafe {
            let on = g.rt.CreateSolidColorBrush(&annot::rgba(0xFF9100, 1.0), None).ok();
            let off = g.rt.CreateSolidColorBrush(&annot::rgba(0x9E9E9E, 0.9), None).ok();
            for (r, kind, enabled) in &ui.items {
                let d = rf(&r.offset(-o.0, -o.1));
                if let Some(b) = if *enabled { &on } else { &off } {
                    g.rt.DrawRectangle(&d, b, if *enabled { 2.0 * scale } else { 1.0 }, None);
                }
                let tag = if *enabled { kind.label().to_string() } else { format!("{} — не скрывать", kind.label()) };
                self.label(g, &tag, d.left, d.top - 19.0 * scale, scale * 0.85);
            }
        }
        let n = ui.items.iter().filter(|i| i.2).count();
        self.label(g, &format!("Найдено: {} · клик — отключить · Enter — скрыть {n} · Esc — отмена", ui.items.len()), (t.l - o.0) as f32, (t.b - o.1) as f32 + 6.0 * scale, scale);
    }
}

/// After a normal Ctrl+C (option `redaction.background`): check the copied image quietly.
fn background_check(img: Arc<Image>) {
    std::thread::spawn(move || {
        let Ok(found) = ocr_findings(&img) else { return };
        if found.is_empty() {
            *PENDING.lock().unwrap() = None;
            return;
        }
        *PENDING.lock().unwrap() = Some((img, found));
        let hk = config::current().redaction.hide_hotkey;
        crate::run_on_main(move || {
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
            }
            crate::chip::show(crate::chip::Content::Notice(format!("⚠ возможно личное, {hk} чтобы скрыть")), (pt.x, pt.y));
        });
    });
}

/// Hotkey after a background warning: replace the clipboard image with the hidden version.
pub fn hide_pending() {
    let Some((img, found)) = PENDING.lock().unwrap().take() else { return };
    let cfg = config::current().redaction;
    let mut px = img.bgra.clone();
    let (w, h) = (img.w as usize, img.h as usize);
    let pad = cfg.padding as f32;
    for f in &found {
        let (l, t, r, b) = f.rect;
        let rr = ((l - pad).floor() as i32, (t - pad).floor() as i32, (r + pad).ceil() as i32, (b + pad).ceil() as i32);
        let area = Rect::new(rr.0, rr.1, rr.2, rr.3);
        match cfg.style.to_ascii_lowercase().as_str() {
            "pixelate" => annot::pixelate(&mut px, w * 4, (0, 0), (w as i32, h as i32), &area, Overlay::block_size(&area)),
            "blur" => crate::redact::blur(&mut px, w, h, rr, Overlay::smear_radius(&area)),
            _ => crate::redact::fill(&mut px, w, h, rr, [0, 0, 0]),
        }
    }
    let out = Arc::new(Image { w: img.w, h: img.h, bgra: px });
    clipboard::set_image(crate::main_hwnd(), out.clone());
    history::add_async(out, "capture");
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    crate::chip::show(crate::chip::Content::Notice(format!("Скрыто: {}", found.len())), (pt.x, pt.y));
}

/// Work area (monitor minus taskbar) of the monitor containing a point, in screen pixels.
pub fn work_area(x: i32, y: i32) -> Option<Rect> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    unsafe {
        let h = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(h, &mut mi).as_bool().then(|| Rect::new(mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom))
    }
}
