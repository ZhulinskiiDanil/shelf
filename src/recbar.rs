//! Floating controls of a running recording: pause / resume and stop. A small topmost
//! window next to the recorded area that never takes focus and is excluded from capture,
//! so it is not in the video even when it has to sit inside the area.

use crate::geom::Rect;
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;
use windows_numerics::Vector2;

const CLASS: PCWSTR = w!("Shelf.RecBar");
const TIMER: usize = 1;
/// Buttons, left to right.
const N: i32 = 2;

struct Bar {
    hwnd: HWND,
    rt: ID2D1HwndRenderTarget,
    scale: f32,
    /// Button size and the padding around the row, px.
    b: i32,
    pad: i32,
}

thread_local! {
    static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) };
}

/// Shows the bar for a recording of `rect` (virtual-screen pixels). UI thread.
pub fn show(rect: Rect) {
    hide();
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let mons = crate::capture::monitors();
        let scale = crate::geom::scale_at(&mons, rect.l, rect.t);
        let px = |v: f32| (v * scale).round() as i32;
        let (b, pad, gap) = (px(34.0), px(4.0), px(12.0));
        let (w, h) = (N * b + 2 * pad, b + 2 * pad);
        let c = ((rect.l + rect.r) / 2, (rect.t + rect.b) / 2);
        let mon = crate::overlay::work_area(c.0, c.1).or_else(|| mons.iter().map(|m| m.0).find(|m| m.contains(c.0, c.1))).unwrap_or(rect);
        // Under the area, right-aligned; above it when there is no room; else inside.
        let y = if rect.b + gap + h <= mon.b {
            rect.b + gap
        } else if rect.t - gap - h >= mon.t {
            rect.t - gap - h
        } else {
            rect.b.min(mon.b) - gap - h
        };
        let x = (rect.r - w).max(mon.l).min(mon.r - w);
        let Ok(hwnd) = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, CLASS, w!("Shelf recording"), WS_POPUP, x, y, w, h, None, None, Some(hinst.into()), None) else {
            return;
        };
        // Not in the frames being recorded (nor in anyone else's capture).
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        // Rounded corners where Windows has them (11+).
        let round: i32 = 2;
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(hwnd, windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, 4);
        let Ok(factory) = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd, pixelSize: D2D_SIZE_U { width: w as u32, height: h as u32 }, presentOptions: D2D1_PRESENT_OPTIONS_NONE };
        let Ok(rt) = factory.CreateHwndRenderTarget(&props, &hprops) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        BAR.with(|c| *c.borrow_mut() = Some(Bar { hwnd, rt, scale, b, pad }));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        // The hover highlight follows the cursor without mouse tracking (and clears on leave).
        SetTimer(Some(hwnd), TIMER, 120, None);
    }
}

pub fn hide() {
    // Taken out first: DestroyWindow re-enters the window procedure.
    let bar = BAR.with(|c| c.borrow_mut().take());
    if let Some(b) = bar {
        unsafe {
            let _ = DestroyWindow(b.hwnd);
        }
    }
}

impl Bar {
    /// Button under a client point.
    fn hit(&self, x: i32, y: i32) -> Option<i32> {
        let i = (x - self.pad).div_euclid(self.b);
        (x >= self.pad && (0..N).contains(&i) && y >= self.pad && y < self.pad + self.b).then_some(i)
    }

    fn render(&self) {
        let s = self.scale;
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
            let _ = ScreenToClient(self.hwnd, &mut pt);
        }
        let hover = self.hit(pt.x, pt.y);
        let paused = crate::record::is_paused();
        let rt = &self.rt;
        let brush = |c: u32, a: f32| crate::ui::brush(rt, c, a);
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&crate::annot::rgba(crate::ui::PANEL, 1.0)));
            for i in 0..N {
                let l = (self.pad + i * self.b) as f32;
                let t = self.pad as f32;
                let b = self.b as f32;
                if hover == Some(i) {
                    if let Some(h) = brush(0xFFFFFF, 0.10) {
                        let r = D2D_RECT_F { left: l + 2.0 * s, top: t + 2.0 * s, right: l + b - 2.0 * s, bottom: t + b - 2.0 * s };
                        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: 7.0 * s, radiusY: 7.0 * s }, &h);
                    }
                }
                let (cx, cy) = (l + b / 2.0, t + b / 2.0);
                if i == 0 {
                    let Some(fg) = brush(crate::ui::TEXT, 1.0) else { continue };
                    if paused {
                        // Resume: a triangle.
                        if let Ok(fac) = rt.GetFactory() {
                            if let Ok(path) = fac.CreatePathGeometry() {
                                if let Ok(sink) = path.Open() {
                                    sink.BeginFigure(Vector2::new(cx - 4.0 * s, cy - 6.0 * s), D2D1_FIGURE_BEGIN_FILLED);
                                    sink.AddLine(Vector2::new(cx + 6.0 * s, cy));
                                    sink.AddLine(Vector2::new(cx - 4.0 * s, cy + 6.0 * s));
                                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                                    let _ = sink.Close();
                                }
                                rt.FillGeometry(&path, &fg, None);
                            }
                        }
                    } else {
                        // Pause: two bars.
                        for dx in [-4.5, 1.5] {
                            let r = D2D_RECT_F { left: cx + dx * s, top: cy - 6.0 * s, right: cx + (dx + 3.0) * s, bottom: cy + 6.0 * s };
                            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: 1.0 * s, radiusY: 1.0 * s }, &fg);
                        }
                    }
                } else if let Some(red) = brush(0xE53935, 1.0) {
                    // Stop: a red square.
                    let r = D2D_RECT_F { left: cx - 5.5 * s, top: cy - 5.5 * s, right: cx + 5.5 * s, bottom: cy + 5.5 * s };
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: 2.0 * s, radiusY: 2.0 * s }, &red);
                }
            }
            let _ = rt.EndDraw(None, None);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_PAINT => {
                BAR.with(|c| {
                    if let Ok(c) = c.try_borrow() {
                        if let Some(b) = c.as_ref() {
                            b.render();
                        }
                    }
                });
                let _ = ValidateRect(Some(hwnd), None);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_TIMER | WM_MOUSEMOVE => {
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
                let hit = BAR.with(|c| c.try_borrow().ok().and_then(|c| c.as_ref().and_then(|b| b.hit(x, y))));
                match hit {
                    Some(0) => {
                        crate::record::toggle_pause();
                        // The REC label shows "pause" at once.
                        crate::ink::with(|i| i.request_render());
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    // Stopping also closes this bar.
                    Some(_) => crate::stop_recording(),
                    None => {}
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
