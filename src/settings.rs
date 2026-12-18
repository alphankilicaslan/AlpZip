//! %LOCALAPPDATA%\AlpZip\settings.json
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Settings {
    pub open_folder: bool,
    pub recycle_archive: bool,
    pub verify_copy: bool,
    pub progress_delay_ms: u64,
    /// Deflate seviyesi: 1 = Hızlı (varsayılan), 6 = Dengeli, 9 = Maksimum sıkıştırma.
    pub compress_level: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { open_folder: true, recycle_archive: false, verify_copy: false, progress_delay_ms: 400, compress_level: 1 }
    }
}

pub fn path() -> PathBuf {
    alp_common::paths::app_data_dir("AlpZip").join("settings.json")
}

pub fn load() -> Settings {
    let mut s = Settings::default();
    if let Ok(txt) = std::fs::read_to_string(path()) {
        if let Ok(v) = serde_json::from_str::<Value>(txt.trim_start_matches('\u{feff}')) {
            if let Some(b) = v.get("open_folder").and_then(Value::as_bool) { s.open_folder = b; }
            if let Some(b) = v.get("recycle_archive").and_then(Value::as_bool) { s.recycle_archive = b; }
            if let Some(b) = v.get("verify_copy").and_then(Value::as_bool) { s.verify_copy = b; }
            if let Some(n) = v.get("progress_delay_ms").and_then(Value::as_u64) { s.progress_delay_ms = n.min(10_000); }
            if let Some(n) = v.get("compress_level").and_then(Value::as_u64) { s.compress_level = (n as u32).clamp(1, 9); }
        }
    }
    s
}

pub fn save(s: &Settings) {
    let v = json!({
        "open_folder": s.open_folder,
        "recycle_archive": s.recycle_archive,
        "verify_copy": s.verify_copy,
        "progress_delay_ms": s.progress_delay_ms,
        "compress_level": s.compress_level,
    });
    let _ = std::fs::write(path(), serde_json::to_string_pretty(&v).unwrap_or_default());
}

use std::sync::{Mutex, OnceLock};

fn cell() -> &'static Mutex<Settings> {
    static C: OnceLock<Mutex<Settings>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(load()))
}

/// Önbellekteki geçerli ayarlar.
pub fn get() -> Settings {
    cell().lock().map(|g| g.clone()).unwrap_or_default()
}

/// Ayarı değiştirir ve diske yazar.
pub fn update(f: impl FnOnce(&mut Settings)) {
    if let Ok(mut g) = cell().lock() {
        f(&mut g);
        save(&g);
    }
}
