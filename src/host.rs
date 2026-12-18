//! Çalışan örnek (host): boru hattından gelen işleri toplar, sıraya koyar ve çalıştırır.
use crate::copy::{self, ConflictFn, Decision};
use crate::extract::{self, Mode};
use crate::util::*;
use crate::{compress, settings, shell, ui};
use alp_common::log;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const INSTANCE_NAME: &str = "AlpZip";

#[derive(Debug, Clone)]
pub struct Msg {
    pub cmd: String,
    pub paths: Vec<PathBuf>,
}

pub fn encode_msg(m: &Msg) -> String {
    let mut s = m.cmd.clone();
    for p in &m.paths {
        s.push('\t');
        s.push_str(&p.to_string_lossy());
    }
    s
}

pub fn parse_msg(s: &str) -> Msg {
    let mut it = s.split('\t');
    let cmd = it.next().unwrap_or("").to_string();
    Msg { cmd, paths: it.filter(|p| !p.is_empty()).map(PathBuf::from).collect() }
}

static PENDING: AtomicUsize = AtomicUsize::new(0);
static MAIN_OPEN: AtomicBool = AtomicBool::new(false);
static LAST_ACTIVITY: Mutex<Option<Instant>> = Mutex::new(None);
static TX: OnceLock<Sender<Msg>> = OnceLock::new();
static CLIP: Mutex<Option<(bool, Vec<PathBuf>)>> = Mutex::new(None);

fn touch() {
    if let Ok(mut g) = LAST_ACTIVITY.lock() {
        *g = Some(Instant::now());
    }
}

/// Bir mesajı toplayıcıya gönderir.
pub fn submit(m: Msg) {
    touch();
    if m.cmd == "show" {
        ensure_main_window();
        return;
    }
    PENDING.fetch_add(1, Ordering::SeqCst);
    if let Some(tx) = TX.get() {
        let _ = tx.send(m);
    }
}

/// Ana pencereye bırakılan yollar: arşivler ayıklanır, diğerleri sıkıştırılır.
fn submit_dropped(paths: Vec<PathBuf>) {
    let (arch, other): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| p.is_file() && extract::is_archive_name(p));
    if !arch.is_empty() {
        submit(Msg { cmd: "ext-here".into(), paths: arch });
    }
    if !other.is_empty() {
        submit(Msg { cmd: "compress".into(), paths: other });
    }
}

fn ensure_main_window() {
    if MAIN_OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        ui::run_main_window(VERSION, Arc::new(submit_dropped));
        MAIN_OPEN.store(false, Ordering::SeqCst);
        touch();
    });
}

struct Job {
    cmd: String,
    paths: Vec<PathBuf>,
    count: usize,
}

pub fn run(initial: Vec<Msg>, show_main: bool) -> ! {
    let (tx, rx) = channel::<Msg>();
    let _ = TX.set(tx);
    let (job_tx, job_rx) = channel::<Job>();
    touch();

    // Toplayıcı: ~300 ms içinde gelen aynı türdeki mesajları tek işte birleştirir.
    std::thread::spawn(move || {
        let mut cur: Option<Job> = None;
        loop {
            let got = if cur.is_some() { rx.recv_timeout(Duration::from_millis(300)) } else { rx.recv().map_err(|_| RecvTimeoutError::Disconnected) };
            match got {
                Ok(m) => match cur.as_mut() {
                    Some(j) if j.cmd == m.cmd => {
                        j.paths.extend(m.paths);
                        j.count += 1;
                    }
                    _ => {
                        if let Some(j) = cur.take() {
                            let _ = job_tx.send(j);
                        }
                        cur = Some(Job { cmd: m.cmd, paths: m.paths, count: 1 });
                    }
                },
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(j) = cur.take() {
                        let _ = job_tx.send(j);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });

    // Çalıştırıcı
    std::thread::spawn(move || {
        while let Ok(job) = job_rx.recv() {
            let count = job.count;
            let cmd = job.cmd.clone();
            if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(job))) {
                log::error("HOST", &format!("iş çöktü: {cmd} {e:?}"), None);
            }
            PENDING.fetch_sub(count, Ordering::SeqCst);
            touch();
        }
    });

    alp_common::single_instance::listen(INSTANCE_NAME, |s| submit(parse_msg(&s)));
    for m in initial {
        submit(m);
    }
    if show_main {
        ensure_main_window();
    }
    alp_common::update::spawn_auto_update("alpzip", VERSION, false);

    loop {
        std::thread::sleep(Duration::from_millis(150));
        if MAIN_OPEN.load(Ordering::SeqCst) || PENDING.load(Ordering::SeqCst) > 0 {
            continue;
        }
        let idle = LAST_ACTIVITY.lock().ok().and_then(|g| *g).map(|t| t.elapsed()).unwrap_or_default();
        if idle > Duration::from_millis(4500) {
            log::info("HOST", "boşta, çıkılıyor");
            std::process::exit(0);
        }
    }
}

fn with_ui<R>(title: &str, allow_pause: bool, f: impl FnOnce(&Arc<Progress>) -> R) -> R {
    let p = Arc::new(Progress::new(title, allow_pause));
    let h = ui::spawn_progress(p.clone(), settings::get().progress_delay_ms);
    let r = f(&p);
    p.finished.store(true, Ordering::SeqCst);
    let _ = h.join();
    r
}

fn toast(title: &str, body: &str, on_click: Option<Box<dyn Fn() + Send>>) {
    alp_common::toast::show(title, body, on_click);
}

fn handle(job: Job) {
    log::info("HOST", &format!("iş: {} ({} yol)", job.cmd, job.paths.len()));
    match job.cmd.as_str() {
        "open" | "ext-here" => {
            for p in &job.paths {
                if p.is_dir() || !(extract::is_archive_name(p) || is_magic_archive(p)) {
                    // arşiv olmayan öğeleri sıkıştır
                    compress_job(std::slice::from_ref(p), false);
                } else {
                    extract_job(p, Mode::Smart);
                }
            }
        }
        "ext-folder" => {
            for p in job.paths.iter().filter(|p| p.is_file()) {
                extract_job(p, Mode::Folder);
            }
        }
        "compress" => compress_job(&job.paths, false),
        "compress7z" => compress_job(&job.paths, true),
        "copy" => mark_job(job.paths, false),
        "move" => mark_job(job.paths, true),
        "paste" => {
            for d in &job.paths {
                paste_job(d);
            }
        }
        other => log::warn("HOST", &format!("bilinmeyen komut: {other}")),
    }
}

fn is_magic_archive(p: &Path) -> bool {
    use std::io::Read;
    let mut h = [0u8; 6];
    let Ok(mut f) = std::fs::File::open(lp(p)) else { return false };
    let n = f.read(&mut h).unwrap_or(0);
    let h = &h[..n];
    h.starts_with(b"PK\x03\x04") || h.starts_with(b"7z\xbc\xaf") || h.starts_with(b"Rar!")
}

pub fn extract_job(archive: &Path, mode: Mode) {
    let name = file_name_str(archive);
    let opts_settings = settings::get();
    let res = with_ui(&format!("Ayıklanıyor: {name}"), false, |p| {
        let opts = extract::Opts {
            mode,
            password: None,
            ask_password: Some(Arc::new(|n, wrong| ui::ask_password(n, wrong))),
            progress: p.clone(),
        };
        extract::extract(archive, &opts)
    });
    match res {
        Ok(o) => {
            log::info("EXTRACT", &format!("{} -> {} ({} dosya)", display_path(archive), display_path(&o.item), o.files));
            if opts_settings.recycle_archive {
                if let Err(e) = shell::recycle(archive) {
                    log::warn("EXTRACT", &format!("arşiv geri dönüşüme taşınamadı: {e}"));
                }
            }
            if opts_settings.open_folder {
                if o.wrapper {
                    shell::open_folder(&o.item);
                } else {
                    shell::open_and_select(&o.item);
                }
            }
            if !opts_settings.open_folder || o.blocked > 0 || o.skipped > 0 {
                let mut body = format!("{} dosya ayıklandı ({}).", o.files, fmt_size(o.bytes));
                if o.blocked > 0 {
                    body.push_str(&format!(" {} güvensiz girdi engellendi.", o.blocked));
                }
                if o.skipped > 0 {
                    body.push_str(&format!(" {} öğe atlandı.", o.skipped));
                }
                let item = o.item.clone();
                toast("AlpZip", &body, Some(Box::new(move || shell::open_and_select(&item))));
            }
        }
        Err(e) => {
            if is_cancelled(&*e) {
                toast("AlpZip", "Ayıklama iptal edildi.", None);
            } else {
                log::error("EXTRACT", &format!("{} ayıklanamadı", display_path(archive)), Some(&*e));
                ui::message_box("AlpZip - Ayıklama hatası", &format!("'{name}' ayıklanamadı.\n\n{e}"), true);
            }
        }
    }
}

fn zip_output_for(paths: &[PathBuf], ext: &str) -> PathBuf {
    let first = &paths[0];
    let dir = first.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let name = if paths.len() == 1 {
        if first.is_dir() { file_name_str(first) } else { extract::archive_stem(first) }
    } else {
        dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Arşiv".into())
    };
    unique_path(&dir.join(format!("{}.{ext}", sanitize_component(&name))))
}

fn compress_job(paths: &[PathBuf], seven: bool) {
    let paths: Vec<PathBuf> = paths.iter().filter(|p| exists(p)).cloned().collect();
    if paths.is_empty() {
        return;
    }
    let out = zip_output_for(&paths, if seven { "7z" } else { "zip" });
    let name = file_name_str(&out);
    let res = with_ui(&format!("Sıkıştırılıyor: {name}"), false, |p| {
        if seven { compress::compress_7z(&out, &paths, p) } else { compress::compress_zip(&out, &paths, p) }
    });
    match res {
        Ok((n, bytes)) => {
            let size = std::fs::metadata(lp(&out)).map(|m| m.len()).unwrap_or(0);
            log::info("COMPRESS", &format!("{} ({} dosya, {} -> {})", display_path(&out), n, fmt_size(bytes), fmt_size(size)));
            let o2 = out.clone();
            toast("AlpZip", &format!("{name} hazır ({n} dosya, {})", fmt_size(size)), Some(Box::new(move || shell::open_and_select(&o2))));
        }
        Err(e) => {
            if is_cancelled(&*e) {
                toast("AlpZip", "Sıkıştırma iptal edildi.", None);
            } else {
                log::error("COMPRESS", "sıkıştırma başarısız", Some(&*e));
                ui::message_box("AlpZip - Sıkıştırma hatası", &format!("{e}"), true);
            }
        }
    }
}

// ---------------- Hızlı kopyala / taşı ----------------

fn clip_path() -> PathBuf {
    alp_common::paths::app_data_dir("AlpZip").join("clipboard.json")
}

fn save_clip(mv: bool, paths: &[PathBuf]) {
    let v = serde_json::json!({
        "move": mv,
        "paths": paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
    });
    let _ = std::fs::write(clip_path(), serde_json::to_string_pretty(&v).unwrap_or_default());
    if let Ok(mut g) = CLIP.lock() {
        *g = Some((mv, paths.to_vec()));
    }
}

fn load_clip() -> Option<(bool, Vec<PathBuf>)> {
    if let Ok(g) = CLIP.lock() {
        if let Some(c) = g.clone() {
            return Some(c);
        }
    }
    let txt = std::fs::read_to_string(clip_path()).ok()?;
    let v: serde_json::Value = serde_json::from_str(txt.trim_start_matches('\u{feff}')).ok()?;
    let mv = v.get("move")?.as_bool()?;
    let paths: Vec<PathBuf> = v.get("paths")?.as_array()?.iter().filter_map(|x| x.as_str()).map(PathBuf::from).collect();
    Some((mv, paths))
}

fn clear_clip() {
    let _ = std::fs::remove_file(clip_path());
    if let Ok(mut g) = CLIP.lock() {
        *g = None;
    }
}

fn mark_job(mut paths: Vec<PathBuf>, mv: bool) {
    paths.sort();
    paths.dedup();
    let n = paths.len();
    save_clip(mv, &paths);
    let what = if mv { "taşınmaya" } else { "kopyalanmaya" };
    toast("AlpZip", &format!("{n} öğe {what} hazır. Hedef klasörde sağ tık > AlpZip > Buraya yapıştır."), None);
}

pub fn conflict_fn(p: Arc<Progress>) -> Arc<ConflictFn> {
    let state: Arc<Mutex<Option<Decision>>> = Arc::new(Mutex::new(None));
    Arc::new(move |ci| {
        let mut g = state.lock().unwrap();
        if let Some(d) = *g {
            return d;
        }
        let a = ui::conflict_dialog(ci);
        match a.decision {
            Some(d) => {
                if a.apply_all {
                    *g = Some(d);
                }
                d
            }
            None => {
                p.cancel.store(true, Ordering::SeqCst);
                Decision::Skip
            }
        }
    })
}

fn paste_job(dest: &Path) {
    let Some((mv, sources)) = load_clip() else {
        toast("AlpZip", "Yapıştırılacak öğe yok. Önce 'Hızlı kopyala' ya da 'Hızlı taşı' kullanın.", None);
        return;
    };
    let sources: Vec<PathBuf> = sources.into_iter().filter(|p| exists(p)).collect();
    if sources.is_empty() {
        toast("AlpZip", "Kopyalanacak kaynak öğeler artık bulunamıyor.", None);
        clear_clip();
        return;
    }
    let verb = if mv { "Taşınıyor" } else { "Kopyalanıyor" };
    let verify = settings::get().verify_copy;
    let res = with_ui(&format!("{verb}: {} öğe", sources.len()), true, |p| {
        let opts = copy::Opts { move_mode: mv, verify, progress: p.clone(), conflict: conflict_fn(p.clone()) };
        copy::run(&sources, dest, &opts)
    });
    match res {
        Ok(r) => {
            log::info("COPY", &format!("{} dosya, {}, {:.1} sn, hata: {}", r.files, fmt_size(r.bytes), r.secs, r.errors.len()));
            let speed = if r.secs > 0.0 { r.bytes as f64 / r.secs } else { 0.0 };
            let done = if mv { "taşındı" } else { "kopyalandı" };
            let mut body = format!("{} dosya {done} · {} · {}/sn", r.files + r.instant, fmt_size(r.bytes), fmt_size(speed as u64));
            if r.skipped > 0 {
                body.push_str(&format!(" · {} atlandı", r.skipped));
            }
            if !r.errors.is_empty() {
                body.push_str(&format!(" · {} hata", r.errors.len()));
                let list: Vec<String> = r.errors.iter().take(6).cloned().collect();
                ui::message_box("AlpZip - Bazı öğeler işlenemedi", &list.join("\n"), true);
            } else if mv {
                clear_clip();
            }
            let d = dest.to_path_buf();
            toast("AlpZip", &body, Some(Box::new(move || shell::open_folder(&d))));
        }
        Err(e) => {
            if is_cancelled(&*e) {
                toast("AlpZip", "İşlem iptal edildi.", None);
            } else {
                log::error("COPY", "kopyalama başarısız", Some(&*e));
                ui::message_box("AlpZip - Kopyalama hatası", &format!("{e}"), true);
            }
        }
    }
}
