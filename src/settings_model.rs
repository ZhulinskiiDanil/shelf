//! Pure part of the settings window: the field schema, value validation, writing
//! values back into config.toml without losing comments, and hotkey conflict checks.

use crate::config::{self, Hotkey};
use toml_edit::{DocumentMut, Item, Table, value};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// Global hotkey (modifiers + key).
    Hotkey,
    /// Capture-mode single key (no modifiers).
    Key,
    /// Key or mouse side button held down (ink hold).
    Hold,
    Text,
    Path,
    Bool,
    Int,
    Float,
    Color,
    /// Comma-separated list stored as a TOML array of strings.
    List,
    /// Shortcut inside capture mode (checked against the built-in capture shortcuts).
    CaptureKey,
    /// One of a fixed set, shown as a drop-down: (value in config.toml, label).
    Enum(&'static [(&'static str, &'static str)]),
}

impl Kind {
    /// Kinds edited as a key combination; each has an on/off switch next to it.
    pub fn is_hotkey(&self) -> bool {
        matches!(self, Kind::Hotkey | Kind::Key | Kind::Hold | Kind::CaptureKey)
    }
}

const LOG_LEVELS: Kind = Kind::Enum(&[("error", "Только ошибки"), ("warn", "Предупреждения"), ("info", "Обычный"), ("debug", "Подробный"), ("trace", "Всё подряд")]);
const SCROLL_MODES: Kind = Kind::Enum(&[("manual", "Вручную — прокручиваю сам"), ("auto", "Авто — Shelf прокручивает")]);
pub const SCROLL_DIRS: Kind = Kind::Enum(&[("down", "Вниз"), ("up", "Вверх"), ("right", "Вправо"), ("left", "Влево")]);
const KEEP_MODS: Kind = Kind::Enum(&[("Shift", "Shift"), ("Ctrl", "Ctrl"), ("Alt", "Alt")]);
const LANGUAGES: Kind = Kind::Enum(&[("auto", "Определять автоматически"), ("ru", "Русский"), ("en", "Английский")]);
const AUDIO: Kind = Kind::Enum(&[("system", "Системный звук"), ("mic", "Микрофон"), ("both", "Система и микрофон"), ("none", "Без звука")]);
const FORMATS: Kind = Kind::Enum(&[("mp4", "MP4"), ("gif", "GIF (без звука)")]);
const CHIP_STYLES: Kind = Kind::Enum(&[("pin", "Метка с буквой (T — текст, I — картинка…)"), ("full", "Подробная подсказка")]);
const REDACT_STYLES: Kind = Kind::Enum(&[("fill", "Заливка"), ("pixelate", "Пикселизация"), ("blur", "Размытие")]);

/// "section.key" as used in `disabled_hotkeys`.
pub fn hotkey_id(fl: &Field) -> String {
    format!("{}.{}", fl.section, fl.key)
}

/// The picker key is ignored while Win+V replaces it (shown locked in the settings).
pub fn is_win_v_locked(fl: &Field) -> bool {
    fl.section == "text_history" && fl.key == "picker"
}

pub const WIN_V_LOCK_HINT: &str = "Не используется: список открывается по Win+V («Буфер» → замена буфера Windows)";

pub struct Field {
    pub page: &'static str,
    pub section: &'static str, // "" = top level
    pub key: &'static str,
    pub label: &'static str,
    pub kind: Kind,
}

const fn f(page: &'static str, section: &'static str, key: &'static str, label: &'static str, kind: Kind) -> Field {
    Field { page, section, key, label, kind }
}

/// Page with the update controls (the window adds a status text and a button to it).
pub const UPDATE_PAGE: &str = "Обновления";

pub const PAGES: [&str; 10] = ["Общие", "Хоткеи", "Захват", "Инструменты", "Рисование", "Диктовка", "Запись", "Буфер", "Приватность", UPDATE_PAGE];

pub const FIELDS: &[Field] = &[
    f("Общие", "", "autostart", "Запускать вместе с Windows", Kind::Bool),
    f("Общие", "", "log_level", "Уровень лога", LOG_LEVELS),
    f("Общие", "history", "watch_clipboard", "Сохранять картинки из буфера обмена", Kind::Bool),
    f("Общие", "history", "max_items", "Лимит истории, снимков", Kind::Int),
    f("Общие", "history", "max_mb", "Лимит истории, МБ", Kind::Int),
    f("Хоткеи", "hotkeys", "capture", "Захват экрана", Kind::Hotkey),
    f("Хоткеи", "hotkeys", "shelf", "Полка", Kind::Hotkey),
    f("Хоткеи", "ink", "hold", "Рисовать (удерживать; или XButton1/XButton2)", Kind::Hold),
    f("Хоткеи", "ink", "sticky", "Рисование без удержания", Kind::Hotkey),
    f("Хоткеи", "ink", "clear", "Стереть рисунки", Kind::Hotkey),
    f("Хоткеи", "ink", "spotlight", "Прожектор", Kind::Hotkey),
    f("Хоткеи", "ink", "zoom", "Лупа", Kind::Hotkey),
    f("Хоткеи", "ink", "click_rings_toggle", "Подсветка кликов", Kind::Hotkey),
    f("Хоткеи", "ink", "keys_toggle", "Показ клавиш", Kind::Hotkey),
    f("Хоткеи", "board", "hotkey", "Доска", Kind::Hotkey),
    f("Хоткеи", "dictation", "hold", "Диктовка (удерживать)", Kind::Hotkey),
    f("Хоткеи", "record", "stop", "Остановить запись", Kind::Hotkey),
    f("Хоткеи", "clipboard_chip", "toggle", "Чип буфера вкл/выкл", Kind::Hotkey),
    f("Хоткеи", "text_history", "picker", "История буфера (текст и картинки)", Kind::Hotkey),
    f("Хоткеи", "text_history", "pause", "История текста: пауза", Kind::Hotkey),
    f("Хоткеи", "scroll_capture", "key", "Длинный скриншот (в режиме выделения)", Kind::CaptureKey),
    f("Хоткеи", "redaction", "key", "Проверка перед отправкой (в режиме выделения)", Kind::CaptureKey),
    f("Хоткеи", "redaction", "hide_hotkey", "Скрыть найденное после фоновой проверки", Kind::Hotkey),
    f("Захват", "capture", "magnifier", "Лупа у курсора", Kind::Bool),
    f("Захват", "save", "dir", "Папка для Ctrl+S (пусто = Изображения\\Shelf)", Kind::Path),
    f("Захват", "save", "filename", "Шаблон имени (%Y %m %d %H %M %S)", Kind::Text),
    f("Захват", "scroll_capture", "mode", "Длинный скриншот: режим", SCROLL_MODES),
    f("Захват", "scroll_capture", "direction", "Длинный скриншот: направление по клавише", SCROLL_DIRS),
    f("Захват", "scroll_capture", "step", "Длинный скриншот: шаг колеса, щелчков", Kind::Int),
    f("Захват", "scroll_capture", "settle_ms", "Длинный скриншот: пауза после шага, мс", Kind::Int),
    f("Захват", "scroll_capture", "max_height", "Длинный скриншот: макс. высота, px", Kind::Int),
    f("Захват", "scroll_capture", "restore_scroll", "Длинный скриншот: вернуть прокрутку", Kind::Bool),
    f("Инструменты", "tools", "pen", "Карандаш", Kind::Key),
    f("Инструменты", "tools", "line", "Линия", Kind::Key),
    f("Инструменты", "tools", "arrow", "Стрелка", Kind::Key),
    f("Инструменты", "tools", "rect", "Прямоугольник", Kind::Key),
    f("Инструменты", "tools", "ellipse", "Эллипс", Kind::Key),
    f("Инструменты", "tools", "marker", "Маркер", Kind::Key),
    f("Инструменты", "tools", "text", "Текст", Kind::Key),
    f("Инструменты", "tools", "blur", "Пикселизация", Kind::Key),
    f("Инструменты", "tools", "number", "Номера", Kind::Key),
    f("Рисование", "ink", "color", "Цвет чернил", Kind::Color),
    f("Рисование", "ink", "width", "Толщина", Kind::Float),
    f("Рисование", "ink", "fade_ms", "Таяние через, мс", Kind::Int),
    f("Рисование", "ink", "keep_modifier", "Не таять с модификатором", KEEP_MODS),
    f("Рисование", "ink", "click_rings", "Подсветка кликов при запуске", Kind::Bool),
    f("Рисование", "ink", "show_keys", "Показ клавиш при запуске", Kind::Bool),
    f("Рисование", "board", "opacity", "Непрозрачность доски (0.1–1)", Kind::Float),
    f("Рисование", "board", "background", "Фон доски", Kind::Color),
    f("Диктовка", "dictation", "model", "Файл модели (пусто = models\\ggml-base.bin)", Kind::Path),
    f("Диктовка", "dictation", "language", "Язык", LANGUAGES),
    f("Диктовка", "dictation", "paste", "Сразу вставлять текст", Kind::Bool),
    f("Диктовка", "dictation", "unload_after_min", "Выгружать модель через, мин", Kind::Int),
    f("Запись", "record", "fps", "Кадров в секунду", Kind::Int),
    f("Запись", "record", "cursor", "Показывать курсор", Kind::Bool),
    f("Запись", "record", "audio", "Звук", AUDIO),
    f("Запись", "record", "max_mb", "Сжимать до, МБ (0 — без лимита)", Kind::Float),
    f("Запись", "record", "format", "Формат", FORMATS),
    f("Буфер", "clipboard_chip", "enabled", "Показывать чип при копировании", Kind::Bool),
    f("Буфер", "clipboard_chip", "style", "Вид чипа", CHIP_STYLES),
    f("Буфер", "clipboard_chip", "duration_ms", "Сколько показывать, мс", Kind::Int),
    f("Буфер", "clipboard_chip", "fade_ms", "Затухание, мс (0 — без него)", Kind::Int),
    f("Буфер", "clipboard_chip", "show_own", "Показывать для копий из Shelf", Kind::Bool),
    f("Буфер", "clipboard_chip", "ignore_processes", "Не показывать для программ (через запятую)", Kind::List),
    f("Буфер", "text_history", "enabled", "Сохранять историю скопированного текста", Kind::Bool),
    f("Буфер", "text_history", "replace_win_v", "Заменить буфер Windows: история (текст и картинки) по Win+V", Kind::Bool),
    f("Буфер", "text_history", "max_items", "История текста: записей", Kind::Int),
    f("Буфер", "text_history", "max_age_days", "История текста: хранить дней (0 — всегда)", Kind::Int),
    f("Буфер", "text_history", "max_entry_kb", "История текста: макс. размер записи, КБ", Kind::Int),
    f("Буфер", "text_history", "ignore_processes", "История текста: не сохранять из программ", Kind::List),
    f("Приватность", "redaction", "style", "Как скрывать", REDACT_STYLES),
    f("Приватность", "redaction", "padding", "Запас вокруг слова, px", Kind::Int),
    f("Приватность", "redaction", "background", "Фоновая проверка после Ctrl+C", Kind::Bool),
    f("Приватность", "redaction", "email", "Искать email", Kind::Bool),
    f("Приватность", "redaction", "phone", "Искать телефоны", Kind::Bool),
    f("Приватность", "redaction", "ip", "Искать IP-адреса", Kind::Bool),
    f("Приватность", "redaction", "card", "Искать номера карт", Kind::Bool),
    f("Приватность", "redaction", "token", "Искать токены и ключи", Kind::Bool),
    f("Приватность", "redaction", "url_secret", "Искать секреты в ссылках", Kind::Bool),
    f(UPDATE_PAGE, "update", "auto", "Обновлять автоматически в фоне", Kind::Bool),
];

/// Current value of a field from the effective config, as text for the editor.
pub fn read(c: &config::Config, fl: &Field) -> String {
    let b = |v: bool| if v { "1" } else { "0" }.to_string();
    match (fl.section, fl.key) {
        ("", "autostart") => b(c.autostart),
        ("", "log_level") => c.log_level.clone(),
        ("history", "watch_clipboard") => b(c.history.watch_clipboard),
        ("history", "max_items") => c.history.max_items.to_string(),
        ("history", "max_mb") => c.history.max_mb.to_string(),
        ("hotkeys", "capture") => c.hotkeys.capture.clone(),
        ("hotkeys", "shelf") => c.hotkeys.shelf.clone(),
        ("ink", "hold") => c.ink.hold.clone(),
        ("ink", "sticky") => c.ink.sticky.clone(),
        ("ink", "clear") => c.ink.clear.clone(),
        ("ink", "spotlight") => c.ink.spotlight.clone(),
        ("ink", "zoom") => c.ink.zoom.clone(),
        ("ink", "click_rings_toggle") => c.ink.click_rings_toggle.clone(),
        ("ink", "keys_toggle") => c.ink.keys_toggle.clone(),
        ("ink", "color") => c.ink.color.clone(),
        ("ink", "width") => c.ink.width.to_string(),
        ("ink", "fade_ms") => c.ink.fade_ms.to_string(),
        ("ink", "keep_modifier") => c.ink.keep_modifier.clone(),
        ("ink", "click_rings") => b(c.ink.click_rings),
        ("ink", "show_keys") => b(c.ink.show_keys),
        ("board", "hotkey") => c.board.hotkey.clone(),
        ("board", "opacity") => c.board.opacity.to_string(),
        ("board", "background") => c.board.background.clone(),
        ("dictation", "hold") => c.dictation.hold.clone(),
        ("dictation", "model") => c.dictation.model.clone(),
        ("dictation", "language") => c.dictation.language.clone(),
        ("dictation", "paste") => b(c.dictation.paste),
        ("dictation", "unload_after_min") => c.dictation.unload_after_min.to_string(),
        ("record", "stop") => c.record.stop.clone(),
        ("record", "fps") => c.record.fps.to_string(),
        ("record", "cursor") => b(c.record.cursor),
        ("record", "audio") => c.record.audio.clone(),
        ("record", "max_mb") => c.record.max_mb.to_string(),
        ("record", "format") => c.record.format.clone(),
        ("clipboard_chip", "enabled") => b(c.clipboard_chip.enabled),
        ("clipboard_chip", "style") => c.clipboard_chip.style.clone(),
        ("clipboard_chip", "toggle") => c.clipboard_chip.toggle.clone(),
        ("clipboard_chip", "duration_ms") => c.clipboard_chip.duration_ms.to_string(),
        ("clipboard_chip", "fade_ms") => c.clipboard_chip.fade_ms.to_string(),
        ("clipboard_chip", "show_own") => b(c.clipboard_chip.show_own),
        ("clipboard_chip", "ignore_processes") => c.clipboard_chip.ignore_processes.join(", "),
        ("text_history", "enabled") => b(c.text_history.enabled),
        ("text_history", "replace_win_v") => b(c.text_history.replace_win_v),
        ("scroll_capture", "direction") => c.scroll_capture.direction.clone(),
        ("scroll_capture", "key") => c.scroll_capture.key.clone(),
        ("redaction", "key") => c.redaction.key.clone(),
        ("redaction", "hide_hotkey") => c.redaction.hide_hotkey.clone(),
        ("redaction", "style") => c.redaction.style.clone(),
        ("redaction", "padding") => c.redaction.padding.to_string(),
        ("redaction", "background") => b(c.redaction.background),
        ("redaction", "email") => b(c.redaction.email),
        ("redaction", "phone") => b(c.redaction.phone),
        ("redaction", "ip") => b(c.redaction.ip),
        ("redaction", "card") => b(c.redaction.card),
        ("redaction", "token") => b(c.redaction.token),
        ("redaction", "url_secret") => b(c.redaction.url_secret),
        ("scroll_capture", "mode") => c.scroll_capture.mode.clone(),
        ("scroll_capture", "step") => c.scroll_capture.step.to_string(),
        ("scroll_capture", "settle_ms") => c.scroll_capture.settle_ms.to_string(),
        ("scroll_capture", "max_height") => c.scroll_capture.max_height.to_string(),
        ("scroll_capture", "restore_scroll") => b(c.scroll_capture.restore_scroll),
        ("text_history", "picker") => c.text_history.picker.clone(),
        ("text_history", "pause") => c.text_history.pause.clone(),
        ("text_history", "max_items") => c.text_history.max_items.to_string(),
        ("text_history", "max_age_days") => c.text_history.max_age_days.to_string(),
        ("text_history", "max_entry_kb") => c.text_history.max_entry_kb.to_string(),
        ("text_history", "ignore_processes") => c.text_history.ignore_processes.join(", "),
        ("update", "auto") => b(c.update.auto),
        ("capture", "magnifier") => b(c.capture.magnifier),
        ("save", "dir") => c.save.dir.clone(),
        ("save", "filename") => c.save.filename.clone(),
        ("tools", k) => {
            let t = &c.tools;
            match k {
                "pen" => &t.pen,
                "line" => &t.line,
                "arrow" => &t.arrow,
                "rect" => &t.rect,
                "ellipse" => &t.ellipse,
                "marker" => &t.marker,
                "text" => &t.text,
                "blur" => &t.blur,
                _ => &t.number,
            }
            .clone()
        }
        _ => String::new(),
    }
}

/// Validates editor text for a field and converts it to a TOML value.
pub fn parse(fl: &Field, text: &str) -> Result<Item, String> {
    let t = text.trim();
    let err = |m: &str| Err(format!("{}: {m}", fl.label));
    match fl.kind {
        Kind::Bool => Ok(value(t == "1" || t.eq_ignore_ascii_case("true"))),
        Kind::Int => t.parse::<i64>().ok().filter(|v| *v >= 0).map(value).map_or_else(|| err("нужно целое число ≥ 0"), Ok),
        Kind::Float => t.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0).map(value).map_or_else(|| err("нужно число"), Ok),
        Kind::Color => match config::parse_color(t) {
            Some(_) => Ok(value(format!("#{}", t.trim_start_matches('#').to_ascii_uppercase()))),
            None => err("цвет в виде #RRGGBB"),
        },
        Kind::Hotkey | Kind::CaptureKey => match config::parse_hotkey(t) {
            Ok(_) => Ok(value(t)),
            Err(e) => err(&e),
        },
        Kind::Key => match config::parse_hotkey(t) {
            Ok(h) if h.mods == 0 => Ok(value(t)),
            Ok(_) => err("одна клавиша без модификаторов"),
            Err(e) => err(&e),
        },
        Kind::Hold => {
            let l = t.to_ascii_lowercase();
            if matches!(l.as_str(), "xbutton1" | "xbutton2" | "mouse4" | "mouse5") {
                return Ok(value(t));
            }
            match config::parse_hotkey(t) {
                Ok(h) if h.mods == 0 => Ok(value(t)),
                Ok(_) => err("одна клавиша без модификаторов"),
                Err(e) => err(&e),
            }
        }
        Kind::List => {
            let mut a = toml_edit::Array::new();
            for item in t.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                a.push(item);
            }
            Ok(value(a))
        }
        Kind::Text | Kind::Path => Ok(value(t)),
        Kind::Enum(opts) => match opts.iter().find(|o| o.0.eq_ignore_ascii_case(t)) {
            Some(o) => Ok(value(o.0)),
            None => err("нет такого варианта"),
        },
    }
}

/// Index of `val` among the options of an enum field (case-insensitive).
pub fn enum_index(opts: &[(&str, &str)], val: &str) -> Option<usize> {
    opts.iter().position(|o| o.0.eq_ignore_ascii_case(val.trim()))
}

/// Writes values into the TOML document, creating sections as needed and keeping comments.
pub fn apply(doc: &mut DocumentMut, updates: &[(&Field, Item)]) {
    for (fl, v) in updates {
        if fl.section.is_empty() {
            doc[fl.key] = v.clone();
        } else {
            if !doc.contains_table(fl.section) {
                doc[fl.section] = Item::Table(Table::new());
            }
            doc[fl.section][fl.key] = v.clone();
        }
    }
}

/// Writes the list of switched-off hotkeys (top level, before the sections).
pub fn apply_disabled(doc: &mut DocumentMut, ids: &[String]) {
    let mut a = toml_edit::Array::new();
    for id in ids {
        a.push(id.as_str());
    }
    doc["disabled_hotkeys"] = value(a);
}

/// Human-readable conflicts among the given (label, hotkey) pairs and among capture keys.
pub fn conflicts(global: &[(&str, Option<Hotkey>)], capture_keys: &[(&str, u32)]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, (a, ha)) in global.iter().enumerate() {
        for (b, hb) in &global[i + 1..] {
            if let (Some(x), Some(y)) = (ha, hb) {
                if x == y {
                    out.push(format!("«{a}» и «{b}» — одно и то же сочетание"));
                }
            }
        }
    }
    for (i, (a, ka)) in capture_keys.iter().enumerate() {
        if *ka == 0 {
            continue;
        }
        if (0x31..=0x38).contains(ka) {
            out.push(format!("«{a}»: цифры 1–8 заняты выбором цвета"));
        }
        if matches!(*ka, 0x1B | 0x0D | 0x25..=0x28) {
            out.push(format!("«{a}»: клавиша занята в режиме захвата"));
        }
        for (b, kb) in &capture_keys[i + 1..] {
            if ka == kb {
                out.push(format!("«{a}» и «{b}» — одна клавиша"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(section: &str, key: &str) -> &'static Field {
        FIELDS.iter().find(|f| f.section == section && f.key == key).unwrap()
    }

    #[test]
    fn every_field_reads_a_value() {
        let c = config::Config::default();
        for fl in FIELDS {
            let v = read(&c, fl);
            if !matches!(fl.kind, Kind::Path) {
                assert!(!v.is_empty(), "{}.{} has no value", fl.section, fl.key);
            }
            // Defaults must pass validation.
            assert!(parse(fl, &v).is_ok(), "{}.{} = {v:?} rejected", fl.section, fl.key);
        }
        assert!(FIELDS.iter().all(|f| PAGES.contains(&f.page)));
    }

    #[test]
    fn validation() {
        assert!(parse(field("hotkeys", "shelf"), "Ctrl+Shift+").is_err());
        assert!(parse(field("tools", "pen"), "Ctrl+P").is_err());
        assert!(parse(field("ink", "hold"), "XButton2").is_ok());
        assert!(parse(field("history", "max_items"), "-3").is_err());
        assert_eq!(parse(field("board", "background"), "#1e2a3b").unwrap().as_str(), Some("#1E2A3B"));
        assert!(parse(field("board", "background"), "red").is_err());
    }

    #[test]
    fn apply_keeps_comments_and_creates_sections() {
        let mut doc: DocumentMut = "# my comment\nautostart = false\n\n[hotkeys]\n# keep me\nshelf = \"Alt+S\"\n".parse().unwrap();
        let ups = vec![
            (field("hotkeys", "shelf"), value("Ctrl+Alt+S")),
            (field("", "autostart"), value(true)),
            (field("record", "fps"), value(60i64)),
        ];
        apply(&mut doc, &ups);
        let s = doc.to_string();
        assert!(s.contains("# my comment") && s.contains("# keep me"));
        assert!(s.contains("shelf = \"Ctrl+Alt+S\""));
        assert!(s.contains("autostart = true"));
        let back = config::parse(&s).unwrap();
        assert_eq!(back.record.fps, 60);
    }

    #[test]
    fn switched_off_hotkeys_round_trip() {
        // A config written before this option existed: the key is added at the top level.
        let mut doc: DocumentMut = "autostart = false\n\n[hotkeys]\nshelf = \"Alt+S\"\n\n[ink]\nzoom = \"Ctrl+Alt+Z\"\n".parse().unwrap();
        apply_disabled(&mut doc, &["ink.zoom".to_string(), "hotkeys.shelf".to_string()]);
        let back = config::parse(&doc.to_string()).unwrap();
        assert_eq!(back.disabled_hotkeys, ["ink.zoom", "hotkeys.shelf"]);
        assert_eq!(back.hotkeys.shelf, "Alt+S");
        let eff = back.effective();
        assert_eq!((eff.hotkeys.shelf.as_str(), eff.ink.zoom.as_str()), ("", ""));
        // Every switchable field has an id the config understands.
        let all: Vec<String> = FIELDS.iter().filter(|f| f.kind.is_hotkey()).map(hotkey_id).collect();
        let mut c = config::Config::default();
        c.disabled_hotkeys = all.clone();
        let e = c.effective();
        for fl in FIELDS.iter().filter(|f| f.kind.is_hotkey()) {
            assert_eq!(read(&e, fl), "", "{} is not switched off", hotkey_id(fl));
        }
        assert!(global_conflicts(&e).is_empty());
    }

    #[test]
    fn enums() {
        let fl = field("record", "audio");
        assert_eq!(parse(fl, "Both").unwrap().as_str(), Some("both"));
        assert!(parse(fl, "loud").is_err());
        let Kind::Enum(opts) = fl.kind else { panic!() };
        assert_eq!(enum_index(opts, " MIC "), Some(1));
        assert_eq!(enum_index(opts, "x"), None);
    }

    #[test]
    fn conflict_detection() {
        let hk = |s: &str| config::parse_hotkey(s).ok();
        let c = conflicts(&[("Полка", hk("Ctrl+Alt+S")), ("Прожектор", hk("ctrl+alt+s")), ("Доска", hk("Ctrl+Alt+B"))], &[("Карандаш", b'P' as u32), ("Линия", b'P' as u32), ("Номера", b'3' as u32)]);
        assert_eq!(c.len(), 3, "{c:?}");
        let defaults = config::Config::default();
        assert!(global_conflicts(&defaults).is_empty(), "{:?}", global_conflicts(&defaults));
    }
}

/// Conflicts in a whole config (used by the settings window and at start-up).
pub fn global_conflicts(c: &config::Config) -> Vec<String> {
    let globals: Vec<(&str, Option<Hotkey>)> = FIELDS
        .iter()
        .filter(|f| f.kind == Kind::Hotkey)
        .map(|f| (f.label, config::parse_hotkey(&read(c, f)).ok()))
        .collect();
    let names = ["Карандаш", "Линия", "Стрелка", "Прямоугольник", "Эллипс", "Маркер", "Текст", "Пикселизация", "Номера"];
    let keys: Vec<(&str, u32)> = names.iter().copied().zip(c.tools.tool_keys()).collect();
    let mut out = conflicts(&globals, &keys);
    // Capture-mode shortcuts: against the built-in ones and each other.
    let builtin = ["Ctrl+C", "Ctrl+Shift+C", "Ctrl+S", "Ctrl+Shift+S", "Ctrl+D", "Ctrl+T", "Ctrl+R", "Ctrl+Z", "Ctrl+Y"];
    let custom: Vec<(&str, Option<Hotkey>)> = FIELDS.iter().filter(|f| f.kind == Kind::CaptureKey).map(|f| (f.label, config::parse_hotkey(&read(c, f)).ok())).collect();
    for (i, (label, hk)) in custom.iter().enumerate() {
        let Some(hk) = hk else { continue };
        if let Some(b) = builtin.iter().find(|b| config::parse_hotkey(b).ok().as_ref() == Some(hk)) {
            out.push(format!("«{label}»: {b} уже занят в режиме выделения"));
        }
        if hk.mods == 0 {
            out.push(format!("«{label}»: нужна клавиша с модификатором (одиночные — инструменты)"));
        }
        for (other, h2) in &custom[i + 1..] {
            if h2.as_ref() == Some(hk) {
                out.push(format!("«{label}» и «{other}» — одно и то же сочетание"));
            }
        }
    }
    out
}
