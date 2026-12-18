//! Ortak yardımcılar: yol işlemleri, biçimlendirme, konsol çıktısı, ilerleme durumu.
use std::error::Error;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub type Res<T> = alp_common::Result<T>;

/// Kullanıcı işlemi iptal etti.
#[derive(Debug)]
pub struct Cancelled;
impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("İşlem iptal edildi")
    }
}
impl Error for Cancelled {}

pub fn is_cancelled(e: &(dyn Error + 'static)) -> bool {
    e.downcast_ref::<Cancelled>().is_some()
}

/// Basit metin hatası.
pub fn err<T>(msg: impl Into<String>) -> Res<T> {
    Err(msg.into().into())
}

/// Parola gerekiyor işareti.
#[derive(Debug)]
pub struct PasswordNeeded;
impl fmt::Display for PasswordNeeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Arşiv parola korumalı")
    }
}
impl Error for PasswordNeeded {}

/// Paylaşımlı ilerleme durumu (işçi iş parçacıkları + arayüz).
pub struct Progress {
    pub title: Mutex<String>,
    pub current: Mutex<String>,
    pub total_bytes: AtomicU64,
    pub done_bytes: AtomicU64,
    pub total_items: AtomicU64,
    pub done_items: AtomicU64,
    pub cancel: AtomicBool,
    pub pause: AtomicBool,
    pub finished: AtomicBool,
    pub allow_pause: bool,
    #[allow(dead_code)]
    pub start: Instant,
}

impl Progress {
    pub fn new(title: &str, allow_pause: bool) -> Self {
        Progress {
            title: Mutex::new(title.to_string()),
            current: Mutex::new(String::new()),
            total_bytes: AtomicU64::new(0),
            done_bytes: AtomicU64::new(0),
            total_items: AtomicU64::new(0),
            done_items: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            pause: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            allow_pause,
            start: Instant::now(),
        }
    }
    pub fn set_current(&self, s: &str) {
        if let Ok(mut g) = self.current.lock() {
            g.clear();
            g.push_str(s);
        }
    }
    pub fn add_bytes(&self, n: u64) {
        self.done_bytes.fetch_add(n, Ordering::Relaxed);
    }
    /// İptal ise Err(Cancelled); duraklatılmışsa bekler.
    pub fn check(&self) -> Result<(), Cancelled> {
        while self.pause.load(Ordering::Relaxed) {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(Cancelled);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if self.cancel.load(Ordering::Relaxed) { Err(Cancelled) } else { Ok(()) }
    }
}

pub fn fmt_size(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 4 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else { format!("{v:.1} {}", U[i]) }
}

pub fn fmt_dur(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "--".into();
    }
    let s = secs as u64;
    if s >= 3600 {
        format!("{} sa {} dk", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{} dk {} sn", s / 60, s % 60)
    } else {
        format!("{s} sn")
    }
}

/// `\\?\` önekli uzun yol (zaten önekliyse dokunmaz). Mutlak ve normalize eder.
pub fn lp(p: &Path) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if s.starts_with(r"\\?\") {
        return p.to_path_buf();
    }
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let a = abs.to_string_lossy().replace('/', "\\");
    if let Some(rest) = a.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{rest}"))
    } else {
        PathBuf::from(format!(r"\\?\{a}"))
    }
}

/// Görüntü için `\\?\` önekini kaldırır.
pub fn display_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{r}")
    } else if let Some(r) = s.strip_prefix(r"\\?\") {
        r.to_string()
    } else {
        s.into_owned()
    }
}

pub fn file_name_str(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| display_path(p))
}

/// "Ad (2).ext" biçiminde, var olmayan ilk yolu bulur.
pub fn unique_path(p: &Path) -> PathBuf {
    if !exists(p) {
        return p.to_path_buf();
    }
    let dir = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    let name = file_name_str(p);
    let (stem, ext) = if p.is_dir() {
        (name.clone(), String::new())
    } else {
        split_ext_for_unique(&name)
    };
    for i in 2..100000 {
        let cand = dir.join(format!("{stem} ({i}){ext}"));
        if !exists(&cand) {
            return cand;
        }
    }
    dir.join(format!("{stem} (kopya){ext}"))
}

fn split_ext_for_unique(name: &str) -> (String, String) {
    let lower = name.to_lowercase();
    for d in [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst"] {
        if lower.ends_with(d) {
            let n = name.len() - d.len();
            return (name[..n].to_string(), name[n..].to_string());
        }
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

pub fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(lp(p)).is_ok()
}

const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Tek bir yol bileşenini Windows için güvenli hale getirir.
pub fn sanitize_component(c: &str) -> String {
    let mut s: String = c
        .chars()
        .map(|ch| if matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (ch as u32) < 32 { '_' } else { ch })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    if s.is_empty() {
        return "_".into();
    }
    let stem = s.split('.').next().unwrap_or("").trim_end().to_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        s.insert(0, '_');
    }
    s
}

/// Arşiv girdi adını hedef klasör altında güvenli göreli yola çevirir.
/// `..` veya mutlak yol içeriyorsa None (girdi bloklanır).
pub fn safe_rel(name: &str) -> Option<PathBuf> {
    let n = name.replace('\\', "/");
    if n.starts_with('/') || n.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let mut out = PathBuf::new();
    for part in n.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        out.push(sanitize_component(part));
    }
    if out.as_os_str().is_empty() { None } else { Some(out) }
}

/// Güvenlik: sonuç yolu temel klasörün altında mı.
pub fn is_inside(base: &Path, child: &Path) -> bool {
    child.components().all(|c| !matches!(c, Component::ParentDir)) && child.starts_with(base)
}

pub fn free_space(dir: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;
    let mut d = dir.to_path_buf();
    while !d.exists() {
        if !d.pop() {
            return None;
        }
    }
    let w = alp_common::wide(&display_path(&d));
    let mut avail = 0u64;
    unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut avail), None, None).ok()?; }
    Some(avail)
}

pub fn unc_or_drive_root(p: &Path) -> String {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let s = display_path(&abs);
    s.chars().take(3).collect::<String>().to_uppercase()
}

// ---- Konsol çıktısı (GUI alt sistemi için) ----

static CONSOLE_INIT: std::sync::Once = std::sync::Once::new();

/// Üst konsola yazar. Yönlendirme varsa onu, yoksa ATTACH_PARENT_PROCESS konsolunu kullanır.
/// ALPZIP_OUT ortam değişkeni verilirse dosyaya da ekler.
pub fn out(s: &str) {
    use std::io::Write;
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS, GetStdHandle, STD_OUTPUT_HANDLE};
    CONSOLE_INIT.call_once(|| unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    });
    let line = format!("{s}\r\n");
    if let Ok(path) = std::env::var("ALPZIP_OUT") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = f.write_all(line.as_bytes());
        }
    }
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if let Ok(h) = h {
            if !h.is_invalid() && !h.0.is_null() {
                // Gerçek konsolsa Unicode yaz (Türkçe karakterler kod sayfasından bağımsız doğru görünür)
                let mut mode = windows::Win32::System::Console::CONSOLE_MODE(0);
                if windows::Win32::System::Console::GetConsoleMode(h, &mut mode).is_ok() {
                    let w: Vec<u16> = line.encode_utf16().collect();
                    let mut n = 0u32;
                    let _ = windows::Win32::System::Console::WriteConsoleW(h, &w, Some(&mut n), None);
                    return;
                }
                use std::os::windows::io::{FromRawHandle, IntoRawHandle};
                let mut f = std::fs::File::from_raw_handle(h.0 as _);
                let _ = f.write_all(line.as_bytes());
                let _ = f.into_raw_handle();
                return;
            }
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
            let _ = f.write_all(line.as_bytes());
        }
    }
}
