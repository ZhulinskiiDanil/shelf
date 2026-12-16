//! M13: compact clipboard-history picker near the cursor (like Win+V): copied text and
//! images (copied ones and captures, from the shelf's history), with a small form for
//! templates. Pre-created hidden window, Direct2D drawing, no animations.

use crate::history;
use crate::texthist::{self, Entry};
use std::collections::HashMap;
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const CLASS: PCWSTR = w!("Shelf.TextPick");
const ROWS: usize = 8;
/// Row heights in 96-dpi pixels: an image row is two text rows tall.
const ROW_H: f32 = 42.0;
const IMG_ROW_H: f32 = 84.0;

/// One row of the list.
#[derive(Debug, Clone, PartialEq)]
enum Item {
    Text(Entry),
    /// A file of the shelf's history: a PNG, or a recording (MP4 / GIF).
    Image(history::Entry),
}

impl Item {
    fn pinned(&self) -> bool {
        match self {
            Item::Text(e) => e.pinned,
            Item::Image(e) => e.pinned,
        }
    }

    fn time(&self) -> u64 {
        match self {
            Item::Text(e) => e.time,
            Item::Image(e) => e.created,
        }
    }

    fn height(&self) -> f32 {
        match self {
            Item::Text(_) => ROW_H,
            Item::Image(_) => IMG_ROW_H,
        }
    }
}

fn image_kind(file: &str) -> &'static str {
    if file.ends_with(".mp4") {
        "Видео"
    } else if file.ends_with(".gif") {
        "GIF"
    } else {
        "Картинка"
    }
}

fn source_label(source: &str) -> &str {
    match source {
        "clipboard" => "скопировано",
        "capture" => "снимок",
        "board" => "доска",
        "" => "—",
        s => s,
    }
}

/// Images have no text to search in: they match their kind and origin
/// ("картинка", "видео", "снимок", "скопировано"…).
fn image_matches(e: &history::Entry, query: &str) -> bool {
    let hay = format!("{} {} {} image", image_kind(&e.file), source_label(&e.source), e.source).to_lowercase();
    query.split_whitespace().all(|w| hay.contains(&w.to_lowercase()))
}

/// Text (already filtered by `query`) and images in one list: pinned first, then newest.
fn merge(texts: Vec<Entry>, images: Vec<history::Entry>, query: &str) -> Vec<Item> {
    let mut v: Vec<Item> = texts.into_iter().map(Item::Text).collect();
    v.extend(images.into_iter().filter(|e| image_matches(e, query)).map(Item::Image));
    v.sort_by(|a, b| b.pinned().cmp(&a.pinned()).then(b.time().cmp(&a.time())));
    v
}

/// First row to show so that row `sel` fits into `avail` pixels of list height.
fn scroll_top(heights: &[f32], top: usize, sel: usize, avail: f32) -> usize {
    let mut top = top.min(sel);
    while top < sel && heights[top..=sel].iter().sum::<f32>() > avail {
        top += 1;
    }
    top
}

enum Mode {
    List,
    /// Filling `{fields}` of a template before pasting.
    Form { template: String, fields: Vec<(String, String)>, cur: usize },
}

struct Picker {
    hwnd: HWND,
    factory: ID2D1Factory,
    dw: IDWriteFactory,
    rt: Option<ID2D1HwndRenderTarget>,
    size: (i32, i32),
    scale: f32,
    /// Window that was active before the picker opened: Enter pastes into it.
    prev: HWND,
    query: String,
    items: Vec<Item>,
    /// Thumbnails of image rows, by history file name (GPU bitmaps of `rt`).
    thumbs: HashMap<String, Option<ID2D1Bitmap>>,
    sel: usize,
    top: usize,
    mode: Mode,
    visible: bool,
    /// Where the left button went down on a row: a move past a few pixels drags the row
    /// out, a release in place picks it.
    press: Option<(i32, i32, usize)>,
    /// A row is being dragged out: losing focus must not close the picker.
    dragging: bool,
}

thread_local! {
    static PICK: RefCell<Option<Picker>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Picker) -> R) -> Option<R> {
    PICK.with(|p| p.try_borrow_mut().ok().and_then(|mut p| p.as_mut().map(f)))
}

pub fn init() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, CLASS, w!("Shelf text"), WS_POPUP, 0, 0, 10, 10, None, None, Some(hinst.into()), None).unwrap();
        let p = Picker {
            hwnd,
            factory: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).unwrap(),
            dw: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).unwrap(),
            rt: None,
            size: (0, 0),
            scale: 1.0,
            prev: HWND::default(),
            query: String::new(),
            items: Vec::new(),
            thumbs: HashMap::new(),
            sel: 0,
            top: 0,
            mode: Mode::List,
            visible: false,
            press: None,
            dragging: false,
        };
        PICK.with(|c| *c.borrow_mut() = Some(p));
        // Warm up the render target and fonts while hidden, so the first open is instant.
        with(|p| {
            let mons = crate::capture::monitors();
            let s = crate::geom::scale_at(&mons, 0, 0);
            p.scale = s;
            p.size = ((480.0 * s) as i32, (44.0 * s + ROWS as f32 * 42.0 * s + 28.0 * s) as i32);
            p.render();
        });
        // Decrypting the history file takes a few ms: do it now, off the UI thread.
        crate::history::run_async(|| {
            let _ = texthist::view("");
        });
    }
}

pub fn toggle() {
    if with(|p| p.visible) == Some(true) {
        with(|p| p.hide());
        return;
    }
    let t0 = std::time::Instant::now();
    with(|p| p.open());
    log::info!("metric: text picker open {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
}

fn ago(t: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let d = now.saturating_sub(t);
    match d {
        0..60 => "сейчас".into(),
        60..3600 => format!("{} мин", d / 60),
        3600..86400 => format!("{} ч", d / 3600),
        _ => format!("{} дн", d / 86400),
    }
}

impl Picker {
    fn open(&mut self) {
        self.prev = unsafe { GetForegroundWindow() };
        self.query.clear();
        self.mode = Mode::List;
        self.refresh();
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let mons = crate::capture::monitors();
        self.scale = crate::geom::scale_at(&mons, pt.x, pt.y);
        let s = self.scale;
        let (w, h) = ((480.0 * s) as i32, (44.0 * s + ROWS as f32 * 42.0 * s + 28.0 * s) as i32);
        let mon = mons.iter().map(|m| m.0).find(|r| r.contains(pt.x, pt.y)).unwrap_or(crate::geom::Rect::new(0, 0, 1920, 1080));
        let (x, y) = crate::geom::place_near(pt.x, pt.y, w, h, (12.0 * s) as i32, &mon);
        if self.size != (w, h) {
            self.size = (w, h);
            if let Some(rt) = &self.rt {
                unsafe {
                    let _ = rt.Resize(&D2D_SIZE_U { width: w as u32, height: h as u32 });
                }
            }
        }
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_SHOWWINDOW);
            crate::overlay::force_foreground(self.hwnd);
        }
        self.visible = true;
        self.render();
    }

    fn hide(&mut self) {
        self.visible = false;
        self.press = None;
        // Free GPU bitmaps; thumbnails reload quickly from disk.
        self.thumbs.clear();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    fn refresh(&mut self) {
        self.items = merge(texthist::view(&self.query), history::list(), &self.query);
        self.sel = self.sel.min(self.items.len().saturating_sub(1));
        self.keep_sel_visible();
    }

    /// Height of the list area in window pixels.
    fn list_height(&self) -> f32 {
        ROWS as f32 * ROW_H * self.scale
    }

    fn keep_sel_visible(&mut self) {
        let heights: Vec<f32> = self.items.iter().map(|i| i.height() * self.scale).collect();
        self.top = scroll_top(&heights, self.top, self.sel, self.list_height());
    }

    fn thumb(&mut self, rt: &ID2D1HwndRenderTarget, file: &str) -> Option<ID2D1Bitmap> {
        if let Some(b) = self.thumbs.get(file) {
            return b.clone();
        }
        let bmp = history::load_thumb(file).and_then(|img| unsafe {
            let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE }, dpiX: 96.0, dpiY: 96.0 };
            rt.CreateBitmap(D2D_SIZE_U { width: img.w, height: img.h }, Some(img.bgra.as_ptr() as _), img.w * 4, &props).ok()
        });
        self.thumbs.insert(file.to_string(), bmp.clone());
        bmp
    }

    fn move_sel(&mut self, d: i32) {
        if self.items.is_empty() {
            return;
        }
        self.sel = (self.sel as i32 + d).clamp(0, self.items.len() as i32 - 1) as usize;
        self.keep_sel_visible();
        self.render();
    }

    /// Enter on an entry: templates go to the form, plain text is delivered.
    fn choose(&mut self, paste: bool) {
        let e = match self.items.get(self.sel).cloned() {
            Some(Item::Text(e)) => e,
            Some(Item::Image(e)) => return self.deliver_image(&e.file, paste),
            None => return,
        };
        let fields = texthist::template_fields(&e.text);
        if e.pinned && !fields.is_empty() {
            self.mode = Mode::Form { template: e.text, fields: fields.into_iter().map(|f| (f, String::new())).collect(), cur: 0 };
            self.render();
            return;
        }
        self.deliver(e.text, paste);
    }

    fn deliver(&mut self, text: String, paste: bool) {
        let prev = self.prev;
        self.hide();
        texthist::touch(&text);
        crate::clipboard::set_text(crate::main_hwnd(), &text);
        self.paste_into(prev, paste);
    }

    /// Images go to the clipboard as an image, recordings as a file (a chat attaches it).
    fn deliver_image(&mut self, file: &str, paste: bool) {
        let prev = self.prev;
        self.hide();
        let path = history::path_of(file);
        let ok = if file.ends_with(".png") {
            match std::fs::read(&path).ok().and_then(|b| crate::imageio::decode_png(&b)) {
                Some(img) => crate::clipboard::set_image(crate::main_hwnd(), std::sync::Arc::new(img)),
                None => false,
            }
        } else {
            crate::clipboard::set_files(crate::main_hwnd(), &[path])
        };
        if !ok {
            log::warn!("picker: could not copy {file}");
            return;
        }
        self.paste_into(prev, paste);
    }

    fn paste_into(&self, prev: HWND, paste: bool) {
        if paste && !prev.is_invalid() {
            unsafe {
                crate::overlay::force_foreground(prev);
            }
            // Give the target window a moment to take focus before Ctrl+V.
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(60));
                crate::run_on_main(crate::send_paste);
            });
        }
    }

    fn type_char(&mut self, c: char) {
        match &mut self.mode {
            Mode::List => {
                match c {
                    '\u{8}' => {
                        self.query.pop();
                    }
                    c if !c.is_control() => self.query.push(c),
                    _ => return,
                }
                self.sel = 0;
                self.top = 0;
                self.refresh();
            }
            Mode::Form { fields, cur, .. } => {
                let v = &mut fields[*cur].1;
                match c {
                    '\u{8}' => {
                        v.pop();
                    }
                    c if !c.is_control() => v.push(c),
                    _ => return,
                }
            }
        }
        self.render();
    }

    fn key(&mut self, vk: VIRTUAL_KEY, shift: bool, ctrl: bool) {
        if let Mode::Form { template, fields, cur } = &mut self.mode {
            match vk {
                VK_ESCAPE => self.mode = Mode::List,
                VK_TAB | VK_DOWN if !(vk == VK_TAB && shift) => *cur = (*cur + 1) % fields.len(),
                VK_TAB | VK_UP => *cur = (*cur + fields.len() - 1) % fields.len(),
                VK_RETURN => {
                    let text = texthist::fill_template(template, fields);
                    self.mode = Mode::List;
                    self.deliver(text, !shift);
                    return;
                }
                _ => return,
            }
            self.render();
            return;
        }
        match vk {
            VK_ESCAPE => self.hide(),
            VK_UP => self.move_sel(-1),
            VK_DOWN => self.move_sel(1),
            VK_PRIOR => self.move_sel(-(ROWS as i32)),
            VK_NEXT => self.move_sel(ROWS as i32),
            VK_RETURN => self.choose(!shift),
            VK_P if ctrl => {
                match self.items.get(self.sel) {
                    Some(Item::Text(e)) => texthist::set_pinned(&e.text, !e.pinned),
                    Some(Item::Image(e)) => history::set_pinned(&[e.file.clone()], !e.pinned),
                    None => return,
                }
                self.refresh();
                self.render();
            }
            VK_DELETE => {
                match self.items.get(self.sel) {
                    Some(Item::Text(e)) => texthist::delete(&e.text),
                    Some(Item::Image(e)) => {
                        let file = e.file.clone();
                        self.thumbs.remove(&file);
                        history::delete(&[file]);
                    }
                    None => return,
                }
                self.refresh();
                self.render();
            }
            _ => {}
        }
    }

    fn row_at(&self, y: i32) -> Option<usize> {
        let s = self.scale;
        let mut row_top = 44.0 * s;
        let bottom = row_top + self.list_height();
        for (i, it) in self.items.iter().enumerate().skip(self.top) {
            let row_bottom = row_top + it.height() * s;
            if row_bottom > bottom + 0.5 {
                break;
            }
            if (y as f32) >= row_top && (y as f32) < row_bottom {
                return Some(i);
            }
            row_top = row_bottom;
        }
        None
    }

    // ! --- Drawing --- !

    fn render(&mut self) {
        if self.rt.is_none() {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES { hwnd: self.hwnd, pixelSize: D2D_SIZE_U { width: self.size.0 as u32, height: self.size.1 as u32 }, presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY };
            self.rt = unsafe { self.factory.CreateHwndRenderTarget(&props, &hp).ok() };
            // Bitmaps belong to the render target that made them.
            self.thumbs.clear();
        }
        let Some(rt) = self.rt.clone() else { return };
        let s = self.scale;
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        unsafe {
            let brush = |c: u32, a: f32| rt.CreateSolidColorBrush(&crate::annot::rgba(c, a), None).ok();
            let fmt = |size: f32, mono: bool| {
                self.dw
                    .CreateTextFormat(if mono { w!("Consolas") } else { w!("Segoe UI") }, None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size * s, w!(""))
                    .ok()
                    .inspect(|f| {
                        let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                    })
            };
            let text = |t: &str, f: &Option<IDWriteTextFormat>, r: D2D_RECT_F, b: &Option<ID2D1SolidColorBrush>| {
                if let (Some(f), Some(b)) = (f, b) {
                    let u: Vec<u16> = t.encode_utf16().collect();
                    rt.DrawText(&u, f, &r, b, D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, DWRITE_MEASURING_MODE_NATURAL);
                }
            };
            let (main, dim, accent, sel_bg) = (brush(0xF0F0F0, 1.0), brush(0x9A9A9A, 1.0), brush(0x2F8CFF, 1.0), brush(0x2F8CFF, 0.25));
            let (f13, f11) = (fmt(13.0, false), fmt(11.0, false));
            rt.BeginDraw();
            rt.Clear(Some(&crate::annot::rgba(0x1F1F1F, 1.0)));
            if let Some(b) = brush(0x3A3A3A, 1.0) {
                rt.DrawRectangle(&D2D_RECT_F { left: 0.5, top: 0.5, right: w - 0.5, bottom: h - 0.5 }, &b, 1.0, None);
            }
            let pad = 12.0 * s;
            match &self.mode {
                Mode::List => {
                    let q = if self.query.is_empty() { "Поиск…".to_string() } else { format!("{}▏", self.query) };
                    text(&q, &fmt(14.0, false), D2D_RECT_F { left: pad, top: 11.0 * s, right: w - pad, bottom: 40.0 * s }, if self.query.is_empty() { &dim } else { &main });
                    if let Some(b) = brush(0x3A3A3A, 1.0) {
                        rt.DrawLine(windows_numerics::Vector2::new(0.0, 43.0 * s), windows_numerics::Vector2::new(w, 43.0 * s), &b, 1.0, None);
                    }
                    if self.items.is_empty() {
                        text(if self.query.is_empty() { "История буфера пуста" } else { "Ничего не найдено" }, &f13, D2D_RECT_F { left: pad, top: 56.0 * s, right: w, bottom: 80.0 * s }, &dim);
                    }
                    let list_bottom = 44.0 * s + self.list_height();
                    let mut y = 44.0 * s;
                    let items = self.items.clone();
                    for (row, item) in items.iter().enumerate().skip(self.top) {
                        let rh = item.height() * s;
                        if y + rh > list_bottom + 0.5 {
                            break;
                        }
                        if row == self.sel {
                            if let Some(b) = &sel_bg {
                                rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: y, right: w, bottom: y + rh }, b);
                            }
                        }
                        let e = match item {
                            Item::Text(e) => e,
                            Item::Image(e) => {
                                // Thumbnail fitted into a box on the left, details next to it.
                                let frame = D2D_RECT_F { left: pad, top: y + 6.0 * s, right: pad + 120.0 * s, bottom: y + rh - 6.0 * s };
                                if let Some(b) = brush(0x2A2A2A, 1.0) {
                                    rt.FillRectangle(&frame, &b);
                                }
                                if let Some(bmp) = self.thumb(&rt, &e.file) {
                                    let sz = bmp.GetSize();
                                    let k = ((frame.right - frame.left) / sz.width).min((frame.bottom - frame.top) / sz.height);
                                    let (tw, th) = (sz.width * k, sz.height * k);
                                    let (cx, cy) = ((frame.left + frame.right) / 2.0, (frame.top + frame.bottom) / 2.0);
                                    rt.DrawBitmap(&bmp, Some(&D2D_RECT_F { left: cx - tw / 2.0, top: cy - th / 2.0, right: cx + tw / 2.0, bottom: cy + th / 2.0 }), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                                }
                                let tx = frame.right + 12.0 * s;
                                let pin = if e.pinned { "★ " } else { "" };
                                let dims = if e.w > 0 && e.h > 0 { format!(" {}×{}", e.w, e.h) } else { String::new() };
                                text(&format!("{pin}{}{dims}", image_kind(&e.file)), &f13, D2D_RECT_F { left: tx, top: y + 20.0 * s, right: w - pad, bottom: y + 40.0 * s }, if e.pinned { &accent } else { &main });
                                let meta = format!("{} · {} · {}", ago(e.created), source_label(&e.source), crate::shelf::human_size(e.bytes));
                                text(&meta, &f11, D2D_RECT_F { left: tx, top: y + 41.0 * s, right: w - pad, bottom: y + 58.0 * s }, &dim);
                                y += rh;
                                continue;
                            }
                        };
                        let first = e.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
                        let pin = if e.pinned { "★ " } else { "" };
                        let fields = if e.pinned && !texthist::template_fields(&e.text).is_empty() { " · шаблон" } else { "" };
                        text(&format!("{pin}{}", crate::clipkind::clip_chars(first, 70)), &f13, D2D_RECT_F { left: pad, top: y + 4.0 * s, right: w - pad, bottom: y + 24.0 * s }, if e.pinned { &accent } else { &main });
                        let lines = e.text.lines().count();
                        let meta = format!("{} · {} · {} симв.{}{fields}", ago(e.time), if e.source.is_empty() { "—" } else { &e.source }, e.text.chars().count(), if lines > 1 { format!(" · {lines} стр.") } else { String::new() });
                        text(&meta, &f11, D2D_RECT_F { left: pad, top: y + 23.0 * s, right: w - pad, bottom: y + 40.0 * s }, &dim);
                        y += rh;
                    }
                    if let (Some(f), Some(d)) = (&f11, &dim) {
                        crate::ui::hint(&rt, &self.dw, f, "Enter — вставить · перетащите наружу · Ctrl+P — закрепить · Del — удалить", D2D_RECT_F { left: pad, top: h - 22.0 * s, right: w, bottom: h }, d);
                    }
                }
                Mode::Form { template, fields, cur } => {
                    text("Шаблон — заполните поля", &fmt(14.0, false), D2D_RECT_F { left: pad, top: 11.0 * s, right: w - pad, bottom: 40.0 * s }, &main);
                    for (i, (name, val)) in fields.iter().enumerate().take(ROWS - 2) {
                        let y = 48.0 * s + i as f32 * 34.0 * s;
                        let box_r = D2D_RECT_F { left: pad + 120.0 * s, top: y, right: w - pad, bottom: y + 28.0 * s };
                        text(name, &f13, D2D_RECT_F { left: pad, top: y + 5.0 * s, right: pad + 115.0 * s, bottom: y + 28.0 * s }, &dim);
                        if let Some(b) = brush(if i == *cur { 0x2F8CFF } else { 0x3A3A3A }, 1.0) {
                            rt.DrawRectangle(&box_r, &b, 1.0, None);
                        }
                        let shown = if i == *cur { format!("{val}▏") } else { val.clone() };
                        text(&shown, &f13, D2D_RECT_F { left: box_r.left + 6.0 * s, top: y + 5.0 * s, right: box_r.right - 4.0 * s, bottom: y + 26.0 * s }, &main);
                    }
                    let preview = texthist::fill_template(template, fields);
                    let first = preview.lines().next().unwrap_or("");
                    text(&crate::clipkind::clip_chars(first, 80), &fmt(12.0, true), D2D_RECT_F { left: pad, top: h - 48.0 * s, right: w - pad, bottom: h - 26.0 * s }, &dim);
                    if let (Some(f), Some(d)) = (&f11, &dim) {
                        crate::ui::hint(&rt, &self.dw, f, "Tab — следующее поле · Enter — вставить · Shift+Enter — в буфер · Esc — назад", D2D_RECT_F { left: pad, top: h - 22.0 * s, right: w, bottom: h }, d);
                    }
                }
            }
            if rt.EndDraw(None, None).is_err() {
                self.rt = None;
            }
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                with(|p| p.render());
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_ACTIVATE => {
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    with(|p| {
                        if !p.dragging {
                            p.hide();
                        }
                    });
                }
                LRESULT(0)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                with(|p| p.key(VIRTUAL_KEY(wp.0 as u16), shift, ctrl));
                LRESULT(0)
            }
            WM_CHAR => {
                let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                if let Some(c) = char::from_u32(wp.0 as u32) {
                    if !ctrl && c != '\r' && c != '\t' && c != '\u{1b}' {
                        with(|p| p.type_char(c));
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (x, y) = ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
                let pressed = with(|p| match (&p.mode, p.row_at(y)) {
                    (Mode::List, Some(i)) => {
                        p.sel = i;
                        p.press = Some((x, y, i));
                        p.render();
                        true
                    }
                    _ => false,
                });
                if pressed == Some(true) {
                    SetCapture(hwnd);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (x, y) = ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
                let item = with(|p| match p.press {
                    Some((px, py, i)) if (x - px).abs() > 4 || (y - py).abs() > 4 => {
                        p.press = None;
                        p.items.get(i).cloned()
                    }
                    _ => None,
                })
                .flatten();
                if let Some(item) = item {
                    let _ = ReleaseCapture();
                    drag_out(hwnd, &item);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
                with(|p| {
                    // Only a click that started on the same row picks it (not the end of a drag).
                    if let (Some((_, _, i)), Some(j)) = (p.press.take(), p.row_at(y)) {
                        if i == j {
                            p.sel = i;
                            p.choose(true);
                        }
                    }
                });
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let up = (wp.0 >> 16) as u16 as i16 > 0;
                with(|p| p.move_sel(if up { -1 } else { 1 }));
                LRESULT(0)
            }
            WM_DPICHANGED => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Drags a row out of the picker: text as text, images and recordings as files (a chat
/// attaches them, Explorer copies them). The picker hides while the item is dragged so it
/// does not cover the target; a cancelled drag brings it back. Runs outside the picker
/// borrow: the drag loop pumps messages.
fn drag_out(hwnd: HWND, item: &Item) {
    with(|p| p.dragging = true);
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    let dropped = match item {
        Item::Text(e) => crate::dragdrop::drag_text(&e.text),
        Item::Image(e) => crate::dragdrop::drag_files(&[history::path_of(&e.file)], None, false),
    };
    with(|p| {
        p.dragging = false;
        if dropped {
            if let Item::Text(e) = item {
                texthist::touch(&e.text);
            }
            p.hide();
        } else {
            p.visible = true;
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNA);
                crate::overlay::force_foreground(hwnd);
            }
            p.render();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str, time: u64, pinned: bool) -> Entry {
        Entry { text: t.into(), time, source: String::new(), pinned }
    }

    fn image(file: &str, created: u64, pinned: bool, source: &str) -> history::Entry {
        history::Entry { file: file.into(), created, pinned, source: source.into(), bytes: 1, w: 10, h: 10 }
    }

    #[test]
    fn text_and_images_share_one_list() {
        let texts = vec![text("old pinned", 1, true), text("new", 50, false)];
        let images = vec![image("a.png", 60, false, "clipboard"), image("b.mp4", 40, false, "record"), image("c.png", 2, true, "capture")];
        let v = merge(texts.clone(), images.clone(), "");
        let names: Vec<String> = v
            .iter()
            .map(|i| match i {
                Item::Text(e) => e.text.clone(),
                Item::Image(e) => e.file.clone(),
            })
            .collect();
        // Pinned first (newest of them first), then everything by time.
        assert_eq!(names, ["c.png", "old pinned", "a.png", "new", "b.mp4"]);
        // A search keeps the given (already filtered) text and images of a matching kind.
        let only = |q: &str| merge(Vec::new(), images.clone(), q).len();
        assert_eq!((only("картинка"), only("видео"), only("снимок"), only("скопировано"), only("invoice")), (2, 1, 1, 1, 0));
    }

    #[test]
    fn scrolling_keeps_the_selection_in_view() {
        // Text, image, text, text, image, text; room for 126 px = three text rows.
        let h = [42.0, 84.0, 42.0, 42.0, 84.0, 42.0];
        assert_eq!(scroll_top(&h, 0, 0, 126.0), 0);
        assert_eq!(scroll_top(&h, 0, 1, 126.0), 0);
        assert_eq!(scroll_top(&h, 0, 2, 126.0), 1);
        assert_eq!(scroll_top(&h, 1, 4, 126.0), 3);
        // Moving up shows the selected row first.
        assert_eq!(scroll_top(&h, 3, 1, 126.0), 1);
        // A row taller than the list still becomes the top one.
        assert_eq!(scroll_top(&h, 0, 4, 60.0), 4);
    }
}
