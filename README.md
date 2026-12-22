# Shelf

A fast, offline screenshot tool for Windows 10/11: a Lightshot replacement with a capture shelf, on-screen drawing for calls, OCR, dictation and area recording. No accounts, no telemetry; the only network use is the update check against GitHub Releases, which can be switched off.

- **Capture** — `PrtScrn` freezes all monitors in ~40 ms; select, mark up, then copy, save, copy the path, drag the file out, recognize text or record the area.
- **Shelf** — a grid of recent captures and copied images; drag files out, copy images, paths or text, pin.
- **Screen ink** — draw over everything while holding `Caps Lock`; the ink fades and is visible in screen sharing. Laser pointer, spotlight, zoom, click rings, pressed-keys overlay.
- **Board** — a translucent canvas for sketching; saved to the shelf.
- **Dictation** — hold a key, speak, get text (local Whisper model).
- **Recording** — any area to MP4 with system sound and/or microphone, automatically shrunk to fit Discord's 10 MB limit (or as a GIF) and copied as a file — `Ctrl+V` in a chat attaches it.
- **Long screenshots** — scroll and stitch any area (fixed headers and footers appear once).
- **Check before sending** — find emails, phones, IPs, card numbers, tokens and secret links in a capture (OCR) and hide them irreversibly.
- **Clipboard chip** — whatever you copy anywhere briefly shows next to the cursor as a tiny comment-style pin with one letter for its kind (T text, I image, F files, L link, J JSON, C code; a colour fills the pin). `clipboard_chip.style = "full"` shows a preview instead (colour, link, file, JSON, image, text, code); secrets are masked.
- **Clipboard history** — every copied text and image (plus your captures and recordings) in a Win+V-style picker with thumbnails; text is searchable, pinned entries can be templates with `{fields}`. Stored encrypted (DPAPI).

## Install

Shelf is a single portable executable with no dependencies. Download the latest `shelf.exe` from [Releases](https://github.com/ZhulinskiiDanil/shelf/releases) and run it; it lives in the system tray. Starting a newer build replaces the running one.

- Updates: Shelf checks GitHub Releases in the background (30 s after start, then every 6 hours), downloads a newer `shelf.exe`, verifies its SHA-256 and replaces itself; the new version runs after a restart (tray → **Restart**, or Settings → **Обновления**, where you can also check by hand). Switch it off with `[update] auto = false`. Nothing but the request itself is sent.
- Settings: tray → **Settings…** (or edit `%APPDATA%\Shelf\config.toml`; changes apply on save).
- History: `%APPDATA%\Shelf\history\`. Log with timing metrics: `%APPDATA%\Shelf\logs\shelf.log`.
- Dictation needs a ggml Whisper model you download yourself (the tray menu explains where to get it and where to put it).

## Hotkeys

All hotkeys are defaults and can be changed in Settings, which also reports conflicts. Every hotkey has a switch next to it: switched off, it is not registered at all.

### Global

| Keys | Action | Config |
|---|---|---|
| `PrtScrn` | Capture screen | `hotkeys.capture` |
| `Ctrl+Shift+Space` | Open / close the shelf | `hotkeys.shelf` |
| Hold `Caps Lock` (or a mouse side button) | Draw on screen; strokes fade after 2.5 s | `ink.hold` |
| Hold `Ctrl` + `Caps Lock` | Laser pointer | `ink.hold` |
| `Ctrl+Alt+D` | Sticky draw mode (left button draws, `Esc` exits) | `ink.sticky` |
| `Ctrl+Alt+Backspace` | Clear screen ink and markers | `ink.clear` |
| `Ctrl+Alt+S` | Spotlight (wheel: radius, `Esc` exits) | `ink.spotlight` |
| `Ctrl+Alt+Z` | Zoom (wheel: level, `Esc` or right click exits) | `ink.zoom` |
| `Ctrl+Alt+C` | Toggle click rings | `ink.click_rings_toggle` |
| `Ctrl+Alt+K` | Toggle pressed-keys overlay | `ink.keys_toggle` |
| `Ctrl+Alt+B` | Thinking board | `board.hotkey` |
| Hold `Ctrl+Alt+V` | Dictation: record while held, text to the clipboard on release | `dictation.hold` |
| `Ctrl+Alt+R` | Stop area recording (a small bar under the recorded area also has pause / resume and stop buttons) | `record.stop` |
| `Ctrl+Alt+X` | Toggle the clipboard chip (what was just copied, shown next to the cursor; a copied folder path stays put — click it to open the folder) | `clipboard_chip.toggle` |
| `Ctrl+Shift+V` | Clipboard history picker: copied text and images (type to filter, `Enter` or click pastes, `Shift+Enter` copies, drag a row out to drop text or the file anywhere, `Ctrl+P` pins, `Del` deletes). With `text_history.replace_win_v = true` it opens on `Win+V` instead of the Windows clipboard history | `text_history.picker` |
| `Ctrl+Alt+P` | Pause / resume text history | `text_history.pause` |
| `Ctrl+Alt+H` | After a background warning: replace the copied image with the redacted one | `redaction.hide_hotkey` |

### Capture mode (after `PrtScrn`)

| Keys | Action |
|---|---|
| Drag · click · double click | Select area · select the window under the cursor · select the whole monitor (double click the selection again to return to its previous size) |
| `C` · `Shift+C` (before selecting) | Eyedropper: copy the colour under the cursor as `#RRGGBB` · `rgb(r, g, b)` |
| `Q` · `F` · `V` (or the side panel) | Rectangle · lasso (free-form; outside becomes transparent) · editable points: drag a point, drag an edge midpoint to add one, right-click a point to remove it, drag inside to move |
| Drag edges, corners, inside | Resize / move the selection |
| `←` `↑` `→` `↓` (`Shift` ×10) | Nudge the selection by 1 px |
| `Ctrl+C` | Copy image and close |
| `Ctrl+Shift+C` | Save to history and copy the quoted path |
| `Ctrl+S` · `Ctrl+Shift+S` | Quick save to the configured folder · save as… |
| `Ctrl+D` | Attach the file to the cursor; click to drop (`Esc` cancels) |
| `Ctrl+T` | Recognize text (OCR) and copy it |
| `Ctrl+R` (or the side panel) | Record the selected area to MP4 |
| `Ctrl+L` (or the side panel, which lets you pick one of four scroll directions first) | Scrolling (long) screenshot of the selection: scroll yourself, then `Ctrl+C` copies the result or `Enter` opens it for markup (`scroll_capture.key`, `scroll_capture.mode`, `scroll_capture.direction`) |
| `Ctrl+P` | Check for personal data (OCR): click a box to keep it, `Enter` hides the rest, `Esc` cancels (`redaction.key`) |
| `Esc`, right click | Cancel |
| `P` `L` `A` `R` `E` `M` `T` `B` `N` | Pen, line, arrow, rectangle, ellipse, marker, text, pixelate, numbered marker (`[tools]`) |
| `1`–`8` (or the colour drop-down) · `[` `]`, mouse wheel | Color · stroke width (an outline shows the new size) |
| `F` with a drawing tool active | Resize the brush like in Blender: move the mouse, click to confirm, `Esc` / right click to cancel |
| Graphics tablet pen | Pen and marker follow pressure (width and opacity); needs Windows Ink enabled in the tablet driver |
| `Shift` while drawing | Snap to 45° / square / circle |
| `Ctrl+Z` · `Ctrl+Y` | Undo · redo markup |
| `Enter`, `Esc` · `Shift+Enter` (text tool) | Finish text · new line |

### Shelf

| Keys | Action |
|---|---|
| Click, `Ctrl`/`Shift`+click, `Ctrl+A`, arrows | Select |
| Drag | Drag files out (the shelf hides while you drag and closes after a drop) |
| `Ctrl+C` · `Ctrl+Shift+C` · `T` | Copy image (recordings and GIFs: as a file) · copy quoted paths · copy text (OCR) |
| `R` | Check the capture for personal data and redact it |
| `G` | Convert the selected recording to a GIF (added to the shelf and copied as a file) |
| `P` · `Del` · `O` · `Enter`, double click | Pin · delete · show in folder · open |
| `Esc`, click outside | Close |
| `Tab`, click the header | Switch between Captures and Text (text: type to search, `Enter` / `Ctrl+C` copy, `Ctrl+P` pin, `Del` delete, drag a row out) |

### Screen ink

| Keys | Action |
|---|---|
| Hold `Shift` while drawing | Keep the stroke until cleared |
| `1`–`8` while drawing | Color |
| Click while holding `Caps Lock` (sticky mode: `Ctrl`+click) | Numbered marker |

### Board

| Keys | Action |
|---|---|
| Same tool, color and width keys as capture mode (pen pressure too); `Ctrl+Z` · `Ctrl+Y` | Draw · undo · redo |
| Middle button drag, `Space`+drag | Pan |
| `Esc` | Save to the shelf (if not empty) and close |

## Build

Requirements: Rust (MSVC toolchain), CMake and LLVM (`LIBCLANG_PATH` pointing to its `bin`) for whisper.cpp.

```
cargo build --release
cargo test
```

Development tools: `tools/bench.ps1` compares capture-path latency between builds; `examples/dda_grab.rs` captures the screen via Desktop Duplication (what screen sharing sees); `examples/transcribe.rs` runs a Whisper model on a WAV file.
