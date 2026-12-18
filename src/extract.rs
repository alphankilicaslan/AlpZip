//! Arşiv ayıklama: zip (paralel), 7z, rar, tar ailesi ve tekil sıkıştırılmış dosyalar.
use crate::encoding::decode_name;
use crate::util::*;
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub enum Mode {
    /// <arşiv klasörü>\<ad>\ ; tek üst öğe varsa doğrudan arşiv klasörüne.
    Smart,
    /// Her zaman <arşiv klasörü>\<ad>\
    Folder,
    /// İçeriği verilen klasöre ayıklar (çakışmalarda yeniden adlandırır).
    Into(PathBuf),
}

pub type PwFn = dyn Fn(&str, bool) -> Option<String> + Send + Sync;

pub struct Opts {
    pub mode: Mode,
    pub password: Option<String>,
    pub ask_password: Option<Arc<PwFn>>,
    pub progress: Arc<Progress>,
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// Sonuç öğesi (seçilecek dosya/klasör).
    pub item: PathBuf,
    /// Eğer true ise `item` bizim oluşturduğumuz sarmalayıcı klasördür (içi açılır).
    pub wrapper: bool,
    pub files: u64,
    pub bytes: u64,
    pub blocked: u32,
    pub skipped: u32,
}

#[derive(Debug)]
struct BadPassword;
impl std::fmt::Display for BadPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Parola yanlış")
    }
}
impl std::error::Error for BadPassword {}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Comp { None, Gz, Xz, Bz2, Zst }

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fmt { Zip, SevenZ, Rar, Tar(CompPub), Single(CompPub) }
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct CompPub(Comp);

pub const ARCHIVE_EXTS: [&str; 15] = [
    "zip", "7z", "rar", "tar", "gz", "tgz", "xz", "txz", "bz2", "tbz2", "zst", "tzst", "zipx", "jar", "cbz",
];

pub fn is_archive_name(p: &Path) -> bool {
    detect_by_name(p).is_some()
}

fn detect_by_name(p: &Path) -> Option<Fmt> {
    let n = file_name_str(p).to_lowercase();
    let c = |x| CompPub(x);
    for (suf, f) in [
        (".tar.gz", Fmt::Tar(c(Comp::Gz))), (".tgz", Fmt::Tar(c(Comp::Gz))),
        (".tar.xz", Fmt::Tar(c(Comp::Xz))), (".txz", Fmt::Tar(c(Comp::Xz))),
        (".tar.bz2", Fmt::Tar(c(Comp::Bz2))), (".tbz2", Fmt::Tar(c(Comp::Bz2))), (".tbz", Fmt::Tar(c(Comp::Bz2))),
        (".tar.zst", Fmt::Tar(c(Comp::Zst))), (".tzst", Fmt::Tar(c(Comp::Zst))),
        (".tar", Fmt::Tar(c(Comp::None))),
        (".zip", Fmt::Zip), (".zipx", Fmt::Zip), (".jar", Fmt::Zip), (".cbz", Fmt::Zip),
        (".7z", Fmt::SevenZ), (".rar", Fmt::Rar), (".cbr", Fmt::Rar),
        (".gz", Fmt::Single(c(Comp::Gz))), (".xz", Fmt::Single(c(Comp::Xz))),
        (".bz2", Fmt::Single(c(Comp::Bz2))), (".zst", Fmt::Single(c(Comp::Zst))),
    ] {
        if n.ends_with(suf) {
            return Some(f);
        }
    }
    None
}

fn detect(p: &Path) -> Option<Fmt> {
    if let Some(f) = detect_by_name(p) {
        return Some(f);
    }
    let mut head = [0u8; 8];
    let n = File::open(lp(p)).ok()?.read(&mut head).ok()?;
    let h = &head[..n];
    let c = |x| CompPub(x);
    if h.starts_with(b"PK\x03\x04") { Some(Fmt::Zip) }
    else if h.starts_with(b"7z\xbc\xaf\x27\x1c") { Some(Fmt::SevenZ) }
    else if h.starts_with(b"Rar!") { Some(Fmt::Rar) }
    else if h.starts_with(&[0x1f, 0x8b]) { Some(Fmt::Single(c(Comp::Gz))) }
    else if h.starts_with(b"BZh") { Some(Fmt::Single(c(Comp::Bz2))) }
    else if h.starts_with(&[0xfd, b'7', b'z', b'X', b'Z']) { Some(Fmt::Single(c(Comp::Xz))) }
    else if h.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) { Some(Fmt::Single(c(Comp::Zst))) }
    else { None }
}

/// Arşiv adından uzantıyı atar ("a.tar.gz" -> "a").
pub fn archive_stem(p: &Path) -> String {
    let name = file_name_str(p);
    let l = name.to_lowercase();
    for suf in [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst"] {
        if l.ends_with(suf) {
            return name[..name.len() - suf.len()].to_string();
        }
    }
    match name.rfind('.') {
        Some(i) if i > 0 => name[..i].to_string(),
        _ => name,
    }
}

struct Ctx {
    staging: PathBuf,
    progress: Arc<Progress>,
    free: Option<u64>,
    written: AtomicU64,
    files: AtomicU64,
    blocked: AtomicU32,
    skipped: AtomicU32,
}

impl Ctx {
    fn account(&self, n: u64) -> Res<()> {
        let w = self.written.fetch_add(n, Ordering::Relaxed) + n;
        if let Some(f) = self.free {
            if w > f {
                return err(format!(
                    "Diskte yeterli boş alan yok (ayıklanan: {}, boş alan: {}).",
                    fmt_size(w),
                    fmt_size(f)
                ));
            }
        }
        Ok(())
    }
    fn precheck(&self, total: u64) -> Res<()> {
        if let Some(f) = self.free {
            if total > f {
                return err(format!(
                    "Diskte yeterli boş alan yok. Gerekli: {}, boş alan: {}.",
                    fmt_size(total),
                    fmt_size(f)
                ));
            }
        }
        Ok(())
    }
}

pub fn local_to_systime(y: u16, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> Option<SystemTime> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};
    let local = SYSTEMTIME {
        wYear: y, wMonth: mo as u16, wDayOfWeek: 0, wDay: d as u16,
        wHour: h as u16, wMinute: mi as u16, wSecond: s as u16, wMilliseconds: 0,
    };
    let mut utc = SYSTEMTIME::default();
    let mut ft = FILETIME::default();
    unsafe {
        TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).ok()?;
        SystemTimeToFileTime(&utc, &mut ft).ok()?;
    }
    filetime_to_systime(((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64)
}

pub fn filetime_to_systime(ft: u64) -> Option<SystemTime> {
    const EPOCH_DIFF: u64 = 116_444_736_000_000_000;
    if ft < EPOCH_DIFF {
        return None;
    }
    Some(UNIX_EPOCH + Duration::from_nanos((ft - EPOCH_DIFF) * 100))
}

fn set_mtime(f: &File, t: Option<SystemTime>) {
    if let Some(t) = t {
        let _ = f.set_times(fs::FileTimes::new().set_modified(t));
    }
}

fn set_hidden(p: &Path, hidden: bool) {
    use windows::Win32::Storage::FileSystem::{SetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN};
    let w = alp_common::wide(&lp(p).to_string_lossy());
    let a = if hidden { FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_HIDDEN } else { FILE_ATTRIBUTE_DIRECTORY };
    unsafe {
        let _ = SetFileAttributesW(windows::core::PCWSTR(w.as_ptr()), a);
    }
}

fn thread_count(items: usize) -> usize {
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    cpus.clamp(2, 12).min(items.max(1))
}

pub fn extract(archive: &Path, opts: &Opts) -> Res<Outcome> {
    let fmt = detect(archive).ok_or_else(|| format!("Desteklenmeyen arşiv biçimi: {}", file_name_str(archive)))?;
    let base: PathBuf = match &opts.mode {
        Mode::Into(d) => d.clone(),
        _ => archive.parent().map(|p| p.to_path_buf()).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| PathBuf::from(".")),
    };
    let base = std::path::absolute(&base).unwrap_or(base);
    fs::create_dir_all(lp(&base))?;
    let mut pw = opts.password.clone();
    let mut tries = 0;
    loop {
        let staging = base.join(format!(".~alpzip-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0)));
        fs::create_dir_all(lp(&staging))?;
        set_hidden(&staging, true);
        let ctx = Ctx {
            staging: staging.clone(),
            progress: opts.progress.clone(),
            free: free_space(&base),
            written: AtomicU64::new(0),
            files: AtomicU64::new(0),
            blocked: AtomicU32::new(0),
            skipped: AtomicU32::new(0),
        };
        opts.progress.done_bytes.store(0, Ordering::Relaxed);
        opts.progress.set_current(&file_name_str(archive));
        let r = run_format(fmt, archive, &ctx, pw.as_deref());
        match r {
            Ok(()) => {
                let res = finalize(&ctx, archive, &opts.mode, &base);
                if res.is_err() {
                    let _ = fs::remove_dir_all(lp(&staging));
                }
                return res;
            }
            Err(e) => {
                let _ = fs::remove_dir_all(lp(&staging));
                let wrong = e.downcast_ref::<BadPassword>().is_some();
                if wrong || e.downcast_ref::<PasswordNeeded>().is_some() {
                    tries += 1;
                    let Some(ask) = &opts.ask_password else { return Err(e) };
                    if tries > 5 {
                        return err("Parola birkaç kez yanlış girildi.");
                    }
                    match ask(&file_name_str(archive), wrong) {
                        Some(p) => pw = Some(p),
                        None => return Err(Box::new(Cancelled)),
                    }
                    continue;
                }
                return Err(e);
            }
        }
    }
}

fn run_format(fmt: Fmt, archive: &Path, ctx: &Ctx, pw: Option<&str>) -> Res<()> {
    match fmt {
        Fmt::Zip => extract_zip(archive, ctx, pw),
        Fmt::SevenZ => extract_7z(archive, ctx, pw),
        Fmt::Rar => extract_rar(archive, ctx, pw),
        Fmt::Tar(CompPub(c)) => {
            let r = open_decoder(archive, c, ctx)?;
            extract_tar(r, ctx)
        }
        Fmt::Single(CompPub(c)) => {
            let mut r = open_decoder(archive, c, ctx)?;
            let name = archive_stem(archive);
            let dest = lp(&ctx.staging.join(sanitize_component(&name)));
            let mut out = File::create(&dest)?;
            copy_stream(&mut r, &mut out, ctx, false)?;
            ctx.files.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }
}

struct CountingReader<R> {
    inner: R,
    progress: Arc<Progress>,
}
impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.progress.add_bytes(n as u64);
        Ok(n)
    }
}

fn open_decoder(archive: &Path, c: Comp, ctx: &Ctx) -> Res<Box<dyn Read + Send>> {
    let f = File::open(lp(archive))?;
    ctx.progress.total_bytes.store(f.metadata()?.len().max(1), Ordering::Relaxed);
    let cr = CountingReader { inner: BufReader::with_capacity(1 << 20, f), progress: ctx.progress.clone() };
    Ok(match c {
        Comp::None => Box::new(cr),
        Comp::Gz => Box::new(flate2::read::MultiGzDecoder::new(cr)),
        Comp::Xz => Box::new(liblzma::read::XzDecoder::new_multi_decoder(cr)),
        Comp::Bz2 => Box::new(bzip2::read::MultiBzDecoder::new(cr)),
        Comp::Zst => Box::new(zstd::stream::read::Decoder::new(cr)?),
    })
}

/// Akışı yazar; ilerlemeyi `count_progress` ise bayt cinsinden artırır.
fn copy_stream(r: &mut dyn Read, w: &mut File, ctx: &Ctx, count_progress: bool) -> Res<u64> {
    let mut buf = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        ctx.progress.check()?;
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n])?;
        ctx.account(n as u64)?;
        if count_progress {
            ctx.progress.add_bytes(n as u64);
        }
        total += n as u64;
    }
    Ok(total)
}

fn dest_for(ctx: &Ctx, name: &str) -> Option<PathBuf> {
    match safe_rel(name) {
        Some(rel) => {
            let d = ctx.staging.join(rel);
            if is_inside(&ctx.staging, &d) { Some(d) } else { None }
        }
        None => {
            ctx.blocked.fetch_add(1, Ordering::Relaxed);
            alp_common::log::warn("EXTRACT", &format!("Güvensiz arşiv girdisi engellendi: {name}"));
            None
        }
    }
}

// ---------------- TAR ----------------

fn extract_tar(r: Box<dyn Read + Send>, ctx: &Ctx) -> Res<()> {
    let mut ar = tar::Archive::new(r);
    for e in ar.entries()? {
        ctx.progress.check()?;
        let mut e = e?;
        let name = e.path()?.to_string_lossy().into_owned();
        let kind = e.header().entry_type();
        let mtime = e.header().mtime().ok().map(|s| UNIX_EPOCH + Duration::from_secs(s));
        if kind.is_dir() {
            if let Some(d) = dest_for(ctx, &name) {
                fs::create_dir_all(lp(&d))?;
            }
        } else if kind.is_file() || kind.is_contiguous() {
            let Some(d) = dest_for(ctx, &name) else { continue };
            if let Some(p) = d.parent() {
                fs::create_dir_all(lp(p))?;
            }
            ctx.progress.set_current(&name);
            let mut out = File::create(lp(&d))?;
            copy_stream(&mut e, &mut out, ctx, false)?;
            set_mtime(&out, mtime);
            ctx.files.fetch_add(1, Ordering::Relaxed);
        } else {
            ctx.skipped.fetch_add(1, Ordering::Relaxed);
        }
    }
    Ok(())
}

// ---------------- ZIP ----------------

struct ZEntry {
    idx: usize,
    rel: PathBuf,
    size: u64,
    is_dir: bool,
    mtime: Option<SystemTime>,
}

fn open_zip(path: &Path) -> Res<zip::ZipArchive<BufReader<File>>> {
    let f = File::open(lp(path))?;
    Ok(zip::ZipArchive::new(BufReader::with_capacity(64 * 1024, f))?)
}

fn extract_zip(path: &Path, ctx: &Ctx, pw: Option<&str>) -> Res<()> {
    use zip::result::ZipError;
    let mut ar = open_zip(path)?;
    let mut entries: Vec<ZEntry> = Vec::with_capacity(ar.len());
    let mut total = 0u64;
    let mut any_enc = false;
    let mut first_enc: Option<usize> = None;
    for i in 0..ar.len() {
        let f = ar.by_index_raw(i)?;
        let name = decode_name(f.name_raw());
        let is_dir = f.is_dir() || name.ends_with('/') || name.ends_with('\\');
        let mode = f.unix_mode().unwrap_or(0);
        if mode & 0o170000 == 0o120000 {
            ctx.skipped.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        if f.encrypted() && !is_dir {
            any_enc = true;
            if first_enc.is_none() && f.size() > 0 {
                first_enc = Some(i);
            }
        }
        let Some(d) = dest_for(ctx, &name) else { continue };
        let rel = d.strip_prefix(&ctx.staging).unwrap_or(&d).to_path_buf();
        let mtime = f.last_modified().and_then(|t| local_to_systime(t.year(), t.month(), t.day(), t.hour(), t.minute(), t.second()));
        total += if is_dir { 0 } else { f.size() };
        entries.push(ZEntry { idx: i, rel, size: f.size(), is_dir, mtime });
    }
    if any_enc && pw.is_none() {
        return Err(Box::new(PasswordNeeded));
    }
    if let (Some(pw), Some(i)) = (pw, first_enc) {
        match ar.by_index_decrypt(i, pw.as_bytes()) {
            Ok(mut f) => {
                // küçük girdiler için CRC doğrulamasına kadar oku (ZipCrypto yanlış pozitifini yakalar)
                if f.size() <= (4 << 20) {
                    let mut sink = Vec::new();
                    if f.read_to_end(&mut sink).is_err() {
                        return Err(Box::new(BadPassword));
                    }
                }
            }
            Err(ZipError::InvalidPassword) => return Err(Box::new(BadPassword)),
            Err(e) => return Err(e.into()),
        }
    }
    ctx.precheck(total)?;
    ctx.progress.total_bytes.store(total.max(1), Ordering::Relaxed);
    ctx.progress.total_items.store(entries.len() as u64, Ordering::Relaxed);
    drop(ar);

    for e in entries.iter().filter(|e| e.is_dir) {
        fs::create_dir_all(lp(&ctx.staging.join(&e.rel)))?;
    }
    let files: Vec<&ZEntry> = entries.iter().filter(|e| !e.is_dir).collect();
    if files.is_empty() {
        return Ok(());
    }
    // Büyük dosyalar önce (iş dengesi için)
    let mut order: Vec<usize> = (0..files.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(files[i].size));

    let next = AtomicUsize::new(0);
    let abort = AtomicBool::new(false);
    let failure: Mutex<Option<Box<dyn std::error::Error + Send + Sync>>> = Mutex::new(None);
    let nthreads = thread_count(files.len());
    let set_fail = |e: Box<dyn std::error::Error + Send + Sync>| {
        let mut g = failure.lock().unwrap();
        if g.is_none() || is_cancelled(&*g.as_ref().unwrap().as_ref()) {
            *g = Some(e);
        }
        abort.store(true, Ordering::Relaxed);
    };
    std::thread::scope(|s| {
        for _ in 0..nthreads {
            s.spawn(|| {
                let mut ar = match open_zip(path) {
                    Ok(a) => a,
                    Err(e) => return set_fail(e),
                };
                let mut buf = vec![0u8; 1 << 20];
                loop {
                    if abort.load(Ordering::Relaxed) {
                        return;
                    }
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= order.len() {
                        return;
                    }
                    let e = files[order[k]];
                    if let Err(er) = extract_zip_entry(&mut ar, e, ctx, pw, &mut buf) {
                        return set_fail(er);
                    }
                }
            });
        }
    });
    if let Some(e) = failure.into_inner().unwrap() {
        return Err(e);
    }
    Ok(())
}

fn extract_zip_entry(
    ar: &mut zip::ZipArchive<BufReader<File>>,
    e: &ZEntry,
    ctx: &Ctx,
    pw: Option<&str>,
    buf: &mut [u8],
) -> Res<()> {
    use zip::result::ZipError;
    ctx.progress.check()?;
    let dest = lp(&ctx.staging.join(&e.rel));
    if let Some(p) = dest.parent() {
        fs::create_dir_all(p)?;
    }
    let zf = match pw {
        Some(p) => ar.by_index_decrypt(e.idx, p.as_bytes()),
        None => ar.by_index(e.idx),
    };
    let mut zf = match zf {
        Ok(z) => z,
        Err(ZipError::InvalidPassword) => return Err(Box::new(BadPassword)),
        Err(er) => return Err(er.into()),
    };
    ctx.progress.set_current(&e.rel.to_string_lossy());
    let mut out = File::create(&dest)?;
    if e.size > 0 {
        out.set_len(e.size)?;
    }
    let mut written = 0u64;
    loop {
        ctx.progress.check()?;
        let n = match zf.read(buf) {
            Ok(n) => n,
            Err(er) => {
                // Yanlış parola ya da bozuk veri
                if pw.is_some() && zf.encrypted() {
                    return Err(Box::new(BadPassword));
                }
                return Err(er.into());
            }
        };
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])?;
        ctx.account(n as u64)?;
        ctx.progress.add_bytes(n as u64);
        written += n as u64;
    }
    if written != e.size {
        out.set_len(written)?;
    }
    set_mtime(&out, e.mtime);
    ctx.files.fetch_add(1, Ordering::Relaxed);
    ctx.progress.done_items.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

// ---------------- 7z ----------------

fn extract_7z(path: &Path, ctx: &Ctx, pw: Option<&str>) -> Res<()> {
    use sevenz_rust2::{ArchiveReader, Error as SzErr, Password};
    let password = match pw {
        Some(p) => Password::new(p),
        None => Password::empty(),
    };
    let map_err = |e: SzErr| -> Box<dyn std::error::Error + Send + Sync> {
        match e {
            SzErr::PasswordRequired => if pw.is_some() { Box::new(BadPassword) } else { Box::new(PasswordNeeded) },
            SzErr::MaybeBadPassword(_) => if pw.is_some() { Box::new(BadPassword) } else { Box::new(PasswordNeeded) },
            other => format!("7z hatası: {other}").into(),
        }
    };
    let mut r = ArchiveReader::open(lp(path), password).map_err(map_err)?;
    let total: u64 = r.archive().files.iter().filter(|f| !f.is_directory()).map(|f| f.size()).sum();
    ctx.precheck(total)?;
    ctx.progress.total_bytes.store(total.max(1), Ordering::Relaxed);
    ctx.progress.total_items.store(r.archive().files.len() as u64, Ordering::Relaxed);
    let mut fail: Option<Box<dyn std::error::Error + Send + Sync>> = None;
    let res = r.for_each_entries(|entry, reader| {
        let name = entry.name().to_string();
        let mut work = || -> Res<()> {
            ctx.progress.check()?;
            let Some(d) = dest_for(ctx, &name) else { return Ok(()) };
            if entry.is_directory() {
                fs::create_dir_all(lp(&d))?;
                return Ok(());
            }
            if entry.is_anti_item() {
                return Ok(());
            }
            if let Some(p) = d.parent() {
                fs::create_dir_all(lp(p))?;
            }
            ctx.progress.set_current(&name);
            let mut out = File::create(lp(&d))?;
            let mut buf = vec![0u8; 1 << 20];
            loop {
                ctx.progress.check()?;
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
                ctx.account(n as u64)?;
                ctx.progress.add_bytes(n as u64);
            }
            let ft: u64 = entry.last_modified_date().into();
            set_mtime(&out, filetime_to_systime(ft));
            ctx.files.fetch_add(1, Ordering::Relaxed);
            ctx.progress.done_items.fetch_add(1, Ordering::Relaxed);
            Ok(())
        };
        match work() {
            Ok(()) => Ok(true),
            Err(e) => {
                fail = Some(e);
                Ok(false)
            }
        }
    });
    if let Some(e) = fail {
        return Err(e);
    }
    res.map_err(map_err)?;
    Ok(())
}

// ---------------- RAR ----------------

fn extract_rar(path: &Path, ctx: &Ctx, pw: Option<&str>) -> Res<()> {
    use unrar::{error::Code, Archive};
    let pws = pw.unwrap_or("").to_string();
    let conv = |e: unrar::error::UnrarError| -> Box<dyn std::error::Error + Send + Sync> {
        match e.code {
            Code::MissingPassword => Box::new(PasswordNeeded),
            Code::BadPassword => if pw.is_some() { Box::new(BadPassword) } else { Box::new(PasswordNeeded) },
            _ => format!("RAR hatası: {e}").into(),
        }
    };
    let p = display_path(&lp(path));
    // Listeleme: toplam boyut ve parola gereksinimi
    let mut total = 0u64;
    let mut count = 0u64;
    let mut enc = false;
    let list = if pw.is_some() { Archive::with_password(&p, &pws) } else { Archive::new(&p) };
    for e in list.open_for_listing().map_err(conv)? {
        let e = e.map_err(conv)?;
        if !e.is_directory() {
            total += e.unpacked_size;
        }
        if e.is_encrypted() {
            enc = true;
        }
        count += 1;
    }
    if enc && pw.is_none() {
        return Err(Box::new(PasswordNeeded));
    }
    ctx.precheck(total)?;
    ctx.progress.total_bytes.store(total.max(1), Ordering::Relaxed);
    ctx.progress.total_items.store(count, Ordering::Relaxed);
    let proc_ = if pw.is_some() { Archive::with_password(&p, &pws) } else { Archive::new(&p) };
    let mut arc = proc_.open_for_processing().map_err(conv)?;
    while let Some(h) = arc.read_header().map_err(conv)? {
        ctx.progress.check()?;
        let name = h.entry().filename.to_string_lossy().into_owned();
        let is_dir = h.entry().is_directory();
        let size = h.entry().unpacked_size;
        let ft = h.entry().file_time;
        let split = h.entry().is_split_before();
        let Some(d) = dest_for(ctx, &name) else {
            arc = h.skip().map_err(conv)?;
            continue;
        };
        if is_dir {
            fs::create_dir_all(lp(&d))?;
            arc = h.skip().map_err(conv)?;
            continue;
        }
        if split {
            ctx.skipped.fetch_add(1, Ordering::Relaxed);
            arc = h.skip().map_err(conv)?;
            continue;
        }
        if let Some(p) = d.parent() {
            fs::create_dir_all(lp(p))?;
        }
        ctx.progress.set_current(&name);
        arc = h.extract_to(display_path(&lp(&d))).map_err(conv)?;
        ctx.account(size)?;
        ctx.progress.add_bytes(size);
        if let Ok(f) = fs::OpenOptions::new().write(true).open(lp(&d)) {
            let t = zip::DateTime::try_from_msdos((ft >> 16) as u16, (ft & 0xffff) as u16).ok()
                .and_then(|t| local_to_systime(t.year(), t.month(), t.day(), t.hour(), t.minute(), t.second()));
            set_mtime(&f, t);
        }
        ctx.files.fetch_add(1, Ordering::Relaxed);
        ctx.progress.done_items.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}

// ---------------- Sonlandırma ----------------

fn move_with_retry(from: &Path, to: &Path) -> Res<()> {
    let mut last = None;
    for i in 0..6 {
        match fs::rename(lp(from), lp(to)) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(80 * (i + 1)));
            }
        }
    }
    Err(last.unwrap().into())
}

fn finalize(ctx: &Ctx, archive: &Path, mode: &Mode, base: &Path) -> Res<Outcome> {
    let mut children: Vec<PathBuf> = Vec::new();
    for e in fs::read_dir(lp(&ctx.staging))? {
        children.push(e?.path());
    }
    let mut out = Outcome {
        files: ctx.files.load(Ordering::Relaxed),
        bytes: ctx.written.load(Ordering::Relaxed),
        blocked: ctx.blocked.load(Ordering::Relaxed),
        skipped: ctx.skipped.load(Ordering::Relaxed),
        ..Default::default()
    };
    if children.is_empty() {
        let _ = fs::remove_dir(lp(&ctx.staging));
        return err("Arşiv boş ya da içindeki her şey güvenlik nedeniyle engellendi.");
    }
    match mode {
        Mode::Smart if children.len() == 1 => {
            let c = &children[0];
            let target = unique_path(&base.join(c.file_name().unwrap_or_default()));
            move_with_retry(c, &target)?;
            let _ = fs::remove_dir(lp(&ctx.staging));
            out.item = target;
        }
        Mode::Smart | Mode::Folder => {
            let target = unique_path(&base.join(sanitize_component(&archive_stem(archive))));
            move_with_retry(&ctx.staging, &target)?;
            set_hidden(&target, false);
            out.item = target;
            out.wrapper = true;
        }
        Mode::Into(_) => {
            let mut first = None;
            for c in &children {
                let target = unique_path(&base.join(c.file_name().unwrap_or_default()));
                move_with_retry(c, &target)?;
                first.get_or_insert(target);
            }
            let _ = fs::remove_dir(lp(&ctx.staging));
            out.item = if children.len() == 1 { first.unwrap() } else { base.to_path_buf() };
            out.wrapper = children.len() > 1;
        }
    }
    Ok(out)
}
