//! Hızlı kopyalama / taşıma motoru.
use crate::util::*;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::{FileTimesExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};
use xxhash_rust::xxh3::Xxh3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decision {
    Overwrite,
    Skip,
    KeepBoth,
}

pub struct ConflictInfo {
    #[allow(dead_code)]
    pub src: PathBuf,
    pub dst: PathBuf,
    pub src_size: u64,
    pub dst_size: u64,
    pub src_time: Option<SystemTime>,
    pub dst_time: Option<SystemTime>,
}

pub type ConflictFn = dyn Fn(&ConflictInfo) -> Decision + Send + Sync;

pub struct Opts {
    pub move_mode: bool,
    pub verify: bool,
    pub progress: Arc<Progress>,
    pub conflict: Arc<ConflictFn>,
}

#[derive(Default, Debug)]
pub struct Report {
    pub files: u64,
    pub bytes: u64,
    pub skipped: u64,
    #[allow(dead_code)]
    pub renamed: u64,
    pub instant: u64,
    pub errors: Vec<String>,
    pub secs: f64,
}

struct FileJob {
    src: PathBuf,
    dst: PathBuf,
    size: u64,
}

const NO_BUFFERING: u32 = 0x2000_0000;
const SEQ_SCAN: u32 = 0x0800_0000;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const DIRECT_THRESHOLD: u64 = 256 << 20;
const SECTOR: usize = 4096;

fn volume_root(p: &Path) -> String {
    use windows::Win32::Storage::FileSystem::GetVolumePathNameW;
    use windows::core::PCWSTR;
    let mut probe = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    while !probe.exists() {
        if !probe.pop() {
            break;
        }
    }
    let w = alp_common::wide(&display_path(&probe));
    let mut buf = [0u16; 520];
    unsafe {
        if GetVolumePathNameW(PCWSTR(w.as_ptr()), &mut buf).is_ok() {
            let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
            return String::from_utf16_lossy(&buf[..n]).to_uppercase();
        }
    }
    unc_or_drive_root(p)
}

pub fn same_volume(a: &Path, b: &Path) -> bool {
    volume_root(a) == volume_root(b)
}

struct Aligned {
    v: Vec<u8>,
    off: usize,
    len: usize,
}
impl Aligned {
    fn new(len: usize) -> Self {
        let len = len.div_ceil(SECTOR) * SECTOR;
        let v = vec![0u8; len + SECTOR];
        let addr = v.as_ptr() as usize;
        let off = (SECTOR - addr % SECTOR) % SECTOR;
        Aligned { v, off, len }
    }
    fn slice(&mut self) -> &mut [u8] {
        let o = self.off;
        let l = self.len;
        &mut self.v[o..o + l]
    }
}

fn is_disk_full(e: &(dyn std::error::Error + 'static)) -> bool {
    e.downcast_ref::<std::io::Error>().and_then(|e| e.raw_os_error()).map(|c| c == 112 || c == 39).unwrap_or(false)
}

static BIG_ACTIVE: AtomicUsize = AtomicUsize::new(0);

struct Engine<'a> {
    opts: &'a Opts,
    same_vol: bool,
    errors: Mutex<Vec<String>>,
    files: AtomicU64,
    bytes: AtomicU64,
    skipped: AtomicU64,
    renamed: AtomicU64,
    instant: AtomicU64,
    abort: AtomicBool,
}

pub fn run(sources: &[PathBuf], dest_dir: &Path, opts: &Opts) -> Res<Report> {
    let started = Instant::now();
    let p = &opts.progress;
    fs::create_dir_all(lp(dest_dir))?;
    let first_src = sources.first().ok_or("Kaynak yok")?;
    let same_vol = std::env::var_os("ALPZIP_NO_RENAME").is_none() && same_volume(first_src, dest_dir) && sources.iter().all(|s| same_volume(s, dest_dir));
    let eng = Engine {
        opts,
        same_vol,
        errors: Mutex::new(Vec::new()),
        files: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        skipped: AtomicU64::new(0),
        renamed: AtomicU64::new(0),
        instant: AtomicU64::new(0),
        abort: AtomicBool::new(false),
    };

    // ---- Planlama ----
    let mut dirs: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut jobs: Vec<FileJob> = Vec::new();
    for s in sources {
        let name = s.file_name().ok_or_else(|| format!("Geçersiz kaynak: {}", display_path(s)))?;
        let mut dst = dest_dir.join(name);
        let abs_s = std::path::absolute(s).unwrap_or_else(|_| s.clone());
        let abs_d = std::path::absolute(&dst).unwrap_or_else(|_| dst.clone());
        let is_dir = fs::symlink_metadata(lp(s)).map(|m| m.is_dir()).unwrap_or(false);
        if is_dir && abs_d.starts_with(&abs_s) && abs_d != abs_s {
            return err(format!("'{}' klasörü kendi içine kopyalanamaz.", file_name_str(s)));
        }
        if abs_s == abs_d {
            if opts.move_mode {
                continue; // aynı yere taşıma: işlem yok
            }
            let stem = file_name_str(s);
            dst = unique_path(&dest_dir.join(format!("{stem} - Kopya")));
        }
        // Aynı birimde taşıma: hedef yoksa tek hamlede yeniden adlandır
        if opts.move_mode && same_vol && !exists(&dst) {
            match fs::rename(lp(s), lp(&dst)) {
                Ok(()) => {
                    eng.instant.fetch_add(1, Ordering::Relaxed);
                    p.done_items.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                Err(e) => alp_common::log::warn("COPY", &format!("Yeniden adlandırma başarısız, kopyalamaya geçiliyor: {e}")),
            }
        }
        if is_dir {
            walk(s, &dst, &mut dirs, &mut jobs)?;
        } else if let Ok(md) = fs::metadata(lp(s)) {
            jobs.push(FileJob { src: s.clone(), dst, size: md.len() });
        } else {
            eng.errors.lock().unwrap().push(format!("Kaynak bulunamadı: {}", display_path(s)));
        }
    }
    let total: u64 = jobs.iter().map(|j| j.size).sum();
    p.total_bytes.store(total.max(1), Ordering::Relaxed);
    p.total_items.store((jobs.len() + eng.instant.load(Ordering::Relaxed) as usize) as u64, Ordering::Relaxed);
    if !opts.move_mode || !same_vol {
        if let Some(free) = free_space(dest_dir) {
            if total > free {
                return err(format!("Hedefte yeterli boş alan yok. Gerekli: {}, boş: {}.", fmt_size(total), fmt_size(free)));
            }
        }
    }
    for (_, d) in &dirs {
        p.check()?;
        fs::create_dir_all(lp(d))?;
    }

    // ---- Yürütme ----
    jobs.sort_by_key(|j| std::cmp::Reverse(j.size));
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8);
    let nthreads = cpus.clamp(8, 16).min(jobs.len().max(1));
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..nthreads {
            s.spawn(|| {
                let mut small = vec![0u8; 256 * 1024];
                loop {
                    if eng.abort.load(Ordering::Relaxed) {
                        return;
                    }
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= jobs.len() {
                        return;
                    }
                    if let Err(e) = eng.do_file(&jobs[k], &mut small) {
                        if is_cancelled(&*e) {
                            eng.abort.store(true, Ordering::Relaxed);
                            return;
                        }
                        let full = is_disk_full(&*e);
                        eng.errors.lock().unwrap().push(format!("{}: {e}", display_path(&jobs[k].src)));
                        if full {
                            eng.abort.store(true, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    if p.cancel.load(Ordering::Relaxed) {
        return Err(Box::new(Cancelled));
    }

    // ---- Klasör zaman damgaları / taşıma temizliği ----
    let had_errors = !eng.errors.lock().unwrap().is_empty();
    for (s, d) in dirs.iter().rev() {
        copy_dir_meta(s, d);
        if opts.move_mode && !had_errors {
            let _ = fs::remove_dir(lp(s)); // yalnızca boşsa silinir
        }
    }
    for s in sources {
        if opts.move_mode && !had_errors && fs::symlink_metadata(lp(s)).map(|m| m.is_dir()).unwrap_or(false) {
            let _ = fs::remove_dir(lp(s));
        }
    }
    Ok(Report {
        files: eng.files.load(Ordering::Relaxed),
        bytes: eng.bytes.load(Ordering::Relaxed),
        skipped: eng.skipped.load(Ordering::Relaxed),
        renamed: eng.renamed.load(Ordering::Relaxed),
        instant: eng.instant.load(Ordering::Relaxed),
        errors: eng.errors.into_inner().unwrap(),
        secs: started.elapsed().as_secs_f64(),
    })
}

fn walk(src: &Path, dst: &Path, dirs: &mut Vec<(PathBuf, PathBuf)>, jobs: &mut Vec<FileJob>) -> Res<()> {
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
    while let Some((s, d)) = stack.pop() {
        dirs.push((s.clone(), d.clone()));
        let rd = match fs::read_dir(lp(&s)) {
            Ok(r) => r,
            Err(e) => {
                alp_common::log::warn("COPY", &format!("Klasör okunamadı {}: {e}", display_path(&s)));
                continue;
            }
        };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name();
            if ft.is_dir() {
                stack.push((e.path(), d.join(&name)));
            } else if ft.is_symlink() {
                // symlink/junction: hedefi dosya ise veri kopyalanır, klasörse atlanır
                if let Ok(md) = fs::metadata(e.path()) {
                    if md.is_file() {
                        jobs.push(FileJob { src: e.path(), dst: d.join(&name), size: md.len() });
                    }
                }
            } else if let Ok(md) = e.metadata() {
                jobs.push(FileJob { src: e.path(), dst: d.join(&name), size: md.len() });
            }
        }
    }
    // dizinler ebeveyn -> çocuk sırasıyla oluşturulsun
    dirs.sort_by_key(|(_, d)| d.components().count());
    Ok(())
}

fn copy_dir_meta(src: &Path, dst: &Path) {
    let Ok(md) = fs::metadata(lp(src)) else { return };
    let mut t = fs::FileTimes::new();
    if let Ok(m) = md.modified() { t = t.set_modified(m); }
    if let Ok(a) = md.accessed() { t = t.set_accessed(a); }
    if let Ok(c) = md.created() { t = t.set_created(c); }
    if let Ok(f) = OpenOptions::new().write(true).custom_flags(BACKUP_SEMANTICS).open(lp(dst)) {
        let _ = f.set_times(t);
    }
    set_attrs(dst, md.file_attributes() & !0x10);
}

fn set_attrs(p: &Path, attrs: u32) {
    use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_FLAGS_AND_ATTRIBUTES};
    use windows::core::PCWSTR;
    let w = alp_common::wide(&lp(p).to_string_lossy());
    // Yalnızca değiştirilebilir bitler: salt okunur, gizli, sistem, arşiv
    let keep = attrs & 0x27;
    unsafe {
        let _ = SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(if keep == 0 { 0x80 } else { keep }));
    }
}

fn clear_readonly(p: &Path) {
    if let Ok(md) = fs::metadata(lp(p)) {
        if md.file_attributes() & 1 != 0 {
            set_attrs(p, md.file_attributes() & !1);
        }
    }
}

impl Engine<'_> {
    fn do_file(&self, j: &FileJob, small: &mut Vec<u8>) -> Res<()> {
        let o = self.opts;
        let p = &o.progress;
        p.check()?;
        let mut dst = j.dst.clone();
        if let Ok(dm) = fs::symlink_metadata(lp(&dst)) {
            let sm = fs::metadata(lp(&j.src)).ok();
            let decision = if dm.is_dir() {
                Decision::KeepBoth
            } else {
                (o.conflict)(&ConflictInfo {
                    src: j.src.clone(),
                    dst: dst.clone(),
                    src_size: j.size,
                    dst_size: dm.len(),
                    src_time: sm.and_then(|m| m.modified().ok()),
                    dst_time: dm.modified().ok(),
                })
            };
            match decision {
                Decision::Skip => {
                    self.skipped.fetch_add(1, Ordering::Relaxed);
                    p.add_bytes(j.size);
                    p.done_items.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
                Decision::KeepBoth => {
                    dst = unique_path(&dst);
                    self.renamed.fetch_add(1, Ordering::Relaxed);
                }
                Decision::Overwrite => clear_readonly(&dst),
            }
        }
        p.set_current(&file_name_str(&j.src));
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(lp(parent));
        }
        if o.move_mode && self.same_vol {
            move_file(&j.src, &dst, true)?;
            p.add_bytes(j.size);
        } else {
            let r = self.copy_file(&j.src, &dst, j.size, small);
            if let Err(e) = r {
                let _ = fs::remove_file(lp(&dst));
                return Err(e);
            }
            if o.move_mode {
                // Taşıma güvenliği: kaynağı silmeden önce kopyanın boyutunu doğrula.
                let copied = fs::metadata(lp(&dst)).map(|m| m.len()).unwrap_or(u64::MAX);
                let now_src = fs::metadata(lp(&j.src)).map(|m| m.len()).unwrap_or(copied);
                if copied != now_src {
                    let _ = fs::remove_file(lp(&dst));
                    return err(format!("Taşıma doğrulaması başarısız (boyut uyuşmuyor): {}", display_path(&j.src)));
                }
                clear_readonly(&j.src);
                fs::remove_file(lp(&j.src))?;
            }
        }
        self.files.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(j.size, Ordering::Relaxed);
        p.done_items.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn copy_file(&self, src: &Path, dst: &Path, size: u64, small: &mut Vec<u8>) -> Res<()> {
        let p = &self.opts.progress;
        let want_hash = self.opts.verify;
        let direct = size > DIRECT_THRESHOLD;
        let mut hash = Xxh3::new();
        let mut added = 0u64;
        let md = fs::metadata(lp(src))?;
        if direct {
            match self.copy_loop(src, dst, size, true, small, &mut hash, want_hash, &mut added) {
                Ok(()) => {}
                Err(e) if is_cancelled(&*e) || is_disk_full(&*e) => return Err(e),
                Err(e) => {
                    alp_common::log::warn("COPY", &format!("Doğrudan G/Ç başarısız, arabelleğe geçiliyor: {e}"));
                    p.done_bytes.fetch_sub(added.min(p.done_bytes.load(Ordering::Relaxed)), Ordering::Relaxed);
                    hash = Xxh3::new();
                    self.copy_loop(src, dst, size, false, small, &mut hash, want_hash, &mut added)?;
                }
            }
        } else {
            self.copy_loop(src, dst, size, false, small, &mut hash, want_hash, &mut added)?;
        }
        // zaman damgaları ve öznitelikler
        let mut t = fs::FileTimes::new();
        if let Ok(m) = md.modified() { t = t.set_modified(m); }
        if let Ok(a) = md.accessed() { t = t.set_accessed(a); }
        if let Ok(c) = md.created() { t = t.set_created(c); }
        if let Ok(f) = OpenOptions::new().write(true).open(lp(dst)) {
            let _ = f.set_times(t);
        }
        set_attrs(dst, md.file_attributes());
        if want_hash {
            let h1 = hash.digest();
            let mut h2 = Xxh3::new();
            let mut f = File::open(lp(dst))?;
            let mut b = vec![0u8; 4 << 20];
            loop {
                p.check()?;
                let n = f.read(&mut b)?;
                if n == 0 { break; }
                h2.update(&b[..n]);
            }
            if h1 != h2.digest() {
                return err("Doğrulama başarısız: kopya kaynakla eşleşmiyor.");
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn copy_loop(&self, src: &Path, dst: &Path, size: u64, direct: bool, small: &mut Vec<u8>, hash: &mut Xxh3, want_hash: bool, added: &mut u64) -> Res<()> {
        let p = &self.opts.progress;
        let mut ro = OpenOptions::new();
        ro.read(true);
        let mut wo = OpenOptions::new();
        wo.write(true).create(true).truncate(true);
        if direct {
            ro.custom_flags(NO_BUFFERING | SEQ_SCAN);
            wo.custom_flags(NO_BUFFERING);
        } else {
            ro.custom_flags(SEQ_SCAN);
        }
        let mut fin = ro.open(lp(src))?;
        let mut fout = wo.open(lp(dst))?;
        if size >= (1 << 20) {
            let _ = fout.set_len(size);
        }
        *added = 0;
        let is_big = size >= (64 << 20);
        if is_big {
            BIG_ACTIVE.fetch_add(1, Ordering::Relaxed);
        }
        let result = (|| -> Res<()> {
            if direct {
                let sz = if BIG_ACTIVE.load(Ordering::Relaxed) > 2 { 4 << 20 } else { 16 << 20 };
                let mut ab = Aligned::new(sz);
                let buf = ab.slice();
                loop {
                    p.check()?;
                    let mut filled = 0;
                    while filled < buf.len() {
                        let n = fin.read(&mut buf[filled..])?;
                        if n == 0 { break; }
                        filled += n;
                    }
                    if filled == 0 { break; }
                    if want_hash { hash.update(&buf[..filled]); }
                    let padded = filled.div_ceil(SECTOR) * SECTOR;
                    if padded > filled {
                        buf[filled..padded].fill(0);
                    }
                    fout.write_all(&buf[..padded])?;
                    p.add_bytes(filled as u64);
                    *added += filled as u64;
                    if filled < buf.len() { break; }
                }
                fout.set_len(size)?;
            } else {
                let mut big_buf;
                let buf: &mut [u8] = if size <= small.len() as u64 {
                    &mut small[..]
                } else {
                    let sz = if is_big && BIG_ACTIVE.load(Ordering::Relaxed) <= 2 { 16 << 20 } else if size >= (1 << 20) { 4 << 20 } else { 1 << 20 };
                    big_buf = vec![0u8; sz];
                    &mut big_buf[..]
                };
                loop {
                    p.check()?;
                    let n = fin.read(buf)?;
                    if n == 0 { break; }
                    if want_hash { hash.update(&buf[..n]); }
                    fout.write_all(&buf[..n])?;
                    p.add_bytes(n as u64);
                    *added += n as u64;
                }
            }
            Ok(())
        })();
        if is_big {
            BIG_ACTIVE.fetch_sub(1, Ordering::Relaxed);
        }
        result
    }
}

fn move_file(src: &Path, dst: &Path, replace: bool) -> Res<()> {
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_COPY_ALLOWED, MOVEFILE_REPLACE_EXISTING};
    use windows::core::PCWSTR;
    let a = alp_common::wide(&lp(src).to_string_lossy());
    let b = alp_common::wide(&lp(dst).to_string_lossy());
    let flags = if replace { MOVEFILE_REPLACE_EXISTING | MOVEFILE_COPY_ALLOWED } else { MOVEFILE_COPY_ALLOWED };
    unsafe { MoveFileExW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr()), flags)?; }
    Ok(())
}
