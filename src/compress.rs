//! ZIP (paralel deflate, kendi yazıcımız, zip64) ve 7z sıkıştırma.
use crate::util::*;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;

const BIG: u64 = 16 << 20; // bunun üstü yazıcı iş parçacığında akışla sıkıştırılır
const INFLIGHT_CAP: u64 = 256 << 20;
const STORE_EXTS: [&str; 30] = [
    "zip", "7z", "rar", "gz", "xz", "bz2", "zst", "jpg", "jpeg", "png", "gif", "webp", "mp3", "mp4", "mkv", "avi",
    "mov", "webm", "flac", "ogg", "aac", "m4a", "docx", "xlsx", "pptx", "jar", "apk", "heic", "cab", "msi",
];

struct Item {
    path: PathBuf,
    name: String,
    is_dir: bool,
    size: u64,
    mtime: Option<SystemTime>,
    attrs: u32,
}

fn collect(inputs: &[PathBuf], skip: &Path, items: &mut Vec<Item>) -> Res<()> {
    use std::os::windows::fs::MetadataExt;
    // Windows'ta DirEntry::metadata() FindNextFile verisinden gelir: dosya başına ek sistem çağrısı yok
    // (eskiden her dosya için symlink_metadata = dosya açma + Defender kontrolü yapılıyordu).
    fn push(p: &Path, name: String, md: &fs::Metadata, skip: &Path, items: &mut Vec<Item>) -> Res<()> {
        if p == skip {
            return Ok(());
        }
        let attrs = md.file_attributes();
        if md.is_dir() {
            items.push(Item { path: p.to_path_buf(), name: format!("{name}/"), is_dir: true, size: 0, mtime: md.modified().ok(), attrs });
            if attrs & 0x400 != 0 {
                return Ok(()); // yeniden ayrışım noktası: içine girme
            }
            let mut kids: Vec<_> = fs::read_dir(lp(p))?.filter_map(|e| e.ok()).collect();
            kids.sort_by_key(|e| e.file_name());
            for k in kids {
                let Ok(kmd) = k.metadata() else { continue };
                let kn = format!("{name}/{}", k.file_name().to_string_lossy());
                push(&k.path(), kn, &kmd, skip, items)?;
            }
        } else if md.is_file() {
            items.push(Item { path: p.to_path_buf(), name, is_dir: false, size: md.len(), mtime: md.modified().ok(), attrs });
        }
        Ok(())
    }
    for p in inputs {
        let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "kök".into());
        let Ok(md) = fs::symlink_metadata(lp(p)) else { continue };
        push(p, name, &md, skip, items)?;
    }
    Ok(())
}

fn trace(t0: std::time::Instant, what: &str) {
    if std::env::var_os("ALPZIP_TRACE").is_some() {
        crate::util::out(&format!("[iz] {what}: {:.0} ms", t0.elapsed().as_secs_f64() * 1000.0));
    }
}

pub fn systime_to_dos(t: Option<SystemTime>) -> (u16, u16) {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    let fallback = (0x21u16, 0u16); // 1980-01-01
    let Some(t) = t else { return fallback };
    let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) else { return fallback };
    let ft = d.as_nanos() as u64 / 100 + 116_444_736_000_000_000;
    let f = FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let mut utc = SYSTEMTIME::default();
    let mut loc = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&f, &mut utc).is_err() || SystemTimeToTzSpecificLocalTime(None, &utc, &mut loc).is_err() {
            return fallback;
        }
    }
    if loc.wYear < 1980 || loc.wYear > 2107 {
        return fallback;
    }
    let date = ((loc.wYear - 1980) << 9) | (loc.wMonth << 5) | loc.wDay;
    let time = (loc.wHour << 11) | (loc.wMinute << 5) | (loc.wSecond / 2);
    (date, time)
}

struct Done {
    crc: u32,
    usize_: u64,
    csize: u64,
    method: u16,
    data: Vec<u8>,
}

enum Slot {
    Pending,
    Ready(Option<Done>), // None: okunamadı, girdi atlanır
    Stream,              // yazıcı akışla yazacak
}

struct Shared {
    slots: Vec<Slot>,
    inflight: u64,
    next_write: usize,
}

struct CountW<W: Write> {
    w: W,
    pos: u64,
}
impl<W: Write> Write for CountW<W> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let n = self.w.write(b)?;
        self.pos += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.w.flush()
    }
}

struct CdEntry {
    name: String,
    flags: u16,
    method: u16,
    time: u16,
    date: u16,
    crc: u32,
    csize: u64,
    usize_: u64,
    offset: u64,
    ext_attr: u32,
}

fn deflate_buf(raw: &[u8], level: u32) -> std::io::Result<Vec<u8>> {
    let mut e = flate2::write::DeflateEncoder::new(Vec::with_capacity(raw.len() / 2 + 64), flate2::Compression::new(level));
    e.write_all(raw)?;
    e.finish()
}

fn should_store(name: &str) -> bool {
    let l = name.to_lowercase();
    l.rsplit('.').next().map(|e| STORE_EXTS.contains(&e)).unwrap_or(false) && l.contains('.')
}

/// Dosyanın ilk 512 KB'ını hızlıca deneyerek sıkıştırılamaz (rastgele/medya) veriyi tespit eder.
fn looks_incompressible(path: &Path) -> bool {
    let Ok(mut f) = File::open(lp(path)) else { return false };
    let mut buf = vec![0u8; 512 * 1024];
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    if n < 64 * 1024 {
        return false;
    }
    match deflate_buf(&buf[..n], 1) {
        Ok(c) => c.len() * 100 > n * 97,
        Err(_) => false,
    }
}

fn compress_small(it: &Item, p: &Progress, level: u32) -> Option<Done> {
    let mut raw = Vec::with_capacity(it.size as usize);
    let mut f = File::open(lp(&it.path)).ok()?;
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if p.check().is_err() {
            return None;
        }
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
        p.add_bytes(n as u64);
    }
    let crc = crc32fast::hash(&raw);
    let usize_ = raw.len() as u64;
    if raw.is_empty() || should_store(&it.name) {
        return Some(Done { crc, usize_, csize: usize_, method: 0, data: raw });
    }
    let c = deflate_buf(&raw, level).ok()?;
    if c.len() >= raw.len() {
        Some(Done { crc, usize_, csize: usize_, method: 0, data: raw })
    } else {
        Some(Done { crc, usize_, csize: c.len() as u64, method: 8, data: c })
    }
}

/// Büyük dosyayı 2 MB'lık parçalara bölüp parçaları paralel deflate eder (her parça Sync flush ile biter,
/// son parça Finish). Birleştirilmiş akış geçerli tek bir deflate akışıdır.
fn deflate_parallel<W: Write>(
    f: &mut File,
    w: &mut W,
    level: u32,
    progress: &Progress,
    crc: &mut crc32fast::Hasher,
    nthreads: usize,
) -> Res<u64> {
    use flate2::{Compress, FlushCompress, Status};
    use std::collections::BTreeMap;
    use std::sync::mpsc::{channel, sync_channel};
    const CHUNK: usize = 2 << 20;
    let (job_tx, job_rx) = sync_channel::<(u64, Vec<u8>, bool)>(nthreads);
    let job_rx = Mutex::new(job_rx);
    let mut job_tx = Some(job_tx);
    let (res_tx, res_rx) = channel::<(u64, Result<Vec<u8>, String>)>();
    let mut total = 0u64;
    let r: Res<()> = std::thread::scope(|s| {
        for _ in 0..nthreads {
            let res_tx = res_tx.clone();
            let job_rx = &job_rx;
            s.spawn(move || loop {
                let job = job_rx.lock().unwrap().recv();
                let Ok((idx, data, last)) = job else { return };
                let mut c = Compress::new(flate2::Compression::new(level), false);
                let mut out: Vec<u8> = Vec::with_capacity(data.len() / 2 + 4096);
                let flush = if last { FlushCompress::Finish } else { FlushCompress::Sync };
                let mut consumed = 0usize;
                let mut failed = None;
                loop {
                    if out.capacity() - out.len() < 4096 {
                        out.reserve(64 * 1024);
                    }
                    let in0 = c.total_in();
                    match c.compress_vec(&data[consumed..], &mut out, flush) {
                        Ok(st) => {
                            consumed += (c.total_in() - in0) as usize;
                            if matches!(st, Status::StreamEnd) {
                                break;
                            }
                            if !last && consumed == data.len() && out.len() < out.capacity() {
                                break;
                            }
                        }
                        Err(e) => {
                            failed = Some(e.to_string());
                            break;
                        }
                    }
                }
                let _ = res_tx.send((idx, match failed { Some(e) => Err(e), None => Ok(out) }));
            });
        }
        drop(res_tx);
        let mut pending: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        let mut next_write = 0u64;
        let mut next_idx = 0u64;
        let flush_ready = |pending: &mut BTreeMap<u64, Vec<u8>>, next_write: &mut u64, w: &mut W| -> Res<()> {
            while let Ok((i, r)) = res_rx.try_recv() {
                pending.insert(i, r.map_err(|e| format!("Sıkıştırma hatası: {e}"))?);
            }
            while let Some(d) = pending.remove(next_write) {
                w.write_all(&d)?;
                *next_write += 1;
            }
            Ok(())
        };
        let mut held: Option<Vec<u8>> = None;
        let result: Res<()> = (|| {
            loop {
                progress.check()?;
                let mut buf = vec![0u8; CHUNK];
                let mut n = 0;
                while n < CHUNK {
                    let k = f.read(&mut buf[n..])?;
                    if k == 0 { break; }
                    n += k;
                }
                buf.truncate(n);
                if n > 0 {
                    crc.update(&buf);
                    total += n as u64;
                    progress.add_bytes(n as u64);
                }
                if let Some(prev) = held.take() {
                    let last = n == 0;
                    job_tx.as_ref().unwrap().send((next_idx, prev, last)).map_err(|_| "iş kuyruğu kapandı")?;
                    next_idx += 1;
                }
                if n == 0 {
                    break;
                }
                held = Some(buf);
                flush_ready(&mut pending, &mut next_write, w)?;
            }
            Ok(())
        })();
        job_tx.take();
        result?;
        // kalan sonuçları sırayla yaz
        while next_write < next_idx {
            let (i, r) = res_rx.recv().map_err(|_| "işçi iş parçacığı beklenmedik şekilde kapandı")?;
            pending.insert(i, r.map_err(|e| format!("Sıkıştırma hatası: {e}"))?);
            while let Some(d) = pending.remove(&next_write) {
                w.write_all(&d)?;
                next_write += 1;
            }
        }
        Ok(())
    });
    r?;
    Ok(total)
}

fn w16<W: Write>(w: &mut W, v: u16) -> std::io::Result<()> { w.write_all(&v.to_le_bytes()) }
fn w32<W: Write>(w: &mut W, v: u32) -> std::io::Result<()> { w.write_all(&v.to_le_bytes()) }
fn w64<W: Write>(w: &mut W, v: u64) -> std::io::Result<()> { w.write_all(&v.to_le_bytes()) }

/// Seçili öğeleri tek bir .zip dosyasına sıkıştırır. Döner: (dosya sayısı, ham bayt).
pub fn compress_zip(out_path: &Path, inputs: &[PathBuf], progress: &Arc<Progress>) -> Res<(u64, u64)> {
    let t0 = std::time::Instant::now();
    let mut items = Vec::new();
    collect(inputs, out_path, &mut items)?;
    trace(t0, "tarama");
    if items.is_empty() {
        return err("Sıkıştırılacak dosya bulunamadı.");
    }
    let total: u64 = items.iter().map(|i| i.size).sum();
    progress.total_bytes.store(total.max(1), Ordering::Relaxed);
    progress.total_items.store(items.len() as u64, Ordering::Relaxed);
    if let Some(free) = free_space(out_path.parent().unwrap_or(Path::new("."))) {
        if total / 2 > free && total > free {
            return err(format!("Diskte yeterli boş alan yok (boş: {}).", fmt_size(free)));
        }
    }
    // Varsayılan seviye 1 (ölçüm, 467 MB karışık veri): seviye 1 = 518 MB/sn, 3 = 386, 6 = 295 MB/sn.
    let level = std::env::var("ALPZIP_LEVEL")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or_else(|| crate::settings::get().compress_level)
        .clamp(1, 9);
    let n = items.len();
    let shared = Mutex::new(Shared {
        slots: (0..n).map(|i| if items[i].is_dir { Slot::Ready(None) } else if items[i].size > BIG { Slot::Stream } else { Slot::Pending }).collect(),
        inflight: 0,
        next_write: 0,
    });
    let cv = Condvar::new();
    let next = AtomicUsize::new(0);
    let nthreads = std::thread::available_parallelism().map(|x| x.get()).unwrap_or(4).clamp(2, 16);
    let file = File::create(lp(out_path))?;
    let mut w = CountW { w: BufWriter::with_capacity(1 << 20, file), pos: 0 };
    let mut cd: Vec<CdEntry> = Vec::with_capacity(n);
    let mut nfiles = 0u64;
    let mut nbytes = 0u64;

    // Küçük dosyalarda darboğaz CPU değil, dosya açma gecikmesi (disk + Defender taraması):
    // çekirdek sayısından fazla okuyucu bu gecikmeleri üst üste bindirir.
    let small_threads = std::env::var("ALPZIP_IO_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(nthreads * 2) // ölçüm (i7-13700H, NVMe): 2x çekirdek en iyisi, 3x'te kilit çekişmesi başlıyor
        .clamp(4, 32);
    let result: Res<()> = std::thread::scope(|s| {
        for _ in 0..small_threads {
            s.spawn(|| loop {
                let k = next.fetch_add(1, Ordering::Relaxed);
                if k >= n {
                    return;
                }
                let it = &items[k];
                {
                    let g = shared.lock().unwrap();
                    if !matches!(g.slots[k], Slot::Pending) {
                        continue;
                    }
                    // geri basınç: bellek tavanı (yazıcının beklediği öğe hariç)
                    let mut g = cv.wait_while(g, |g| g.inflight + it.size > INFLIGHT_CAP && k > g.next_write && !progress.cancel.load(Ordering::Relaxed)).unwrap();
                    g.inflight += it.size;
                }
                let done = compress_small(it, progress, level);
                let mut g = shared.lock().unwrap();
                g.slots[k] = Slot::Ready(done);
                cv.notify_all();
            });
        }
        // Yazıcı (bu iş parçacığı)
        let r = (|| -> Res<()> {
            for k in 0..n {
                progress.check()?;
                let it = &items[k];
                progress.set_current(&it.name);
                let (date, time) = systime_to_dos(it.mtime);
                let name_b = it.name.as_bytes();
                let is_stream;
                let done: Option<Done>;
                {
                    let mut g = shared.lock().unwrap();
                    g.next_write = k;
                    cv.notify_all();
                    loop {
                        match &g.slots[k] {
                            Slot::Pending => {
                                if progress.cancel.load(Ordering::Relaxed) {
                                    return Err(Box::new(Cancelled));
                                }
                                g = cv.wait_timeout(g, std::time::Duration::from_millis(100)).unwrap().0;
                            }
                            _ => break,
                        }
                    }
                    match std::mem::replace(&mut g.slots[k], Slot::Ready(None)) {
                        Slot::Stream => { is_stream = true; done = None; }
                        Slot::Ready(d) => {
                            is_stream = false;
                            g.inflight = g.inflight.saturating_sub(it.size);
                            done = d;
                            cv.notify_all();
                        }
                        Slot::Pending => unreachable!(),
                    }
                }
                let offset = w.pos;
                if it.is_dir {
                    w32(&mut w, 0x04034b50)?; w16(&mut w, 20)?; w16(&mut w, 0x0800)?; w16(&mut w, 0)?;
                    w16(&mut w, time)?; w16(&mut w, date)?; w32(&mut w, 0)?; w32(&mut w, 0)?; w32(&mut w, 0)?;
                    w16(&mut w, name_b.len() as u16)?; w16(&mut w, 0)?; w.write_all(name_b)?;
                    cd.push(CdEntry { name: it.name.clone(), flags: 0x0800, method: 0, time, date, crc: 0, csize: 0, usize_: 0, offset, ext_attr: 0x10 });
                } else if is_stream {
                    let z64 = it.size >= 0x7FFF_FFFF;
                    let flags = 0x0800 | 0x0008;
                    let method = if should_store(&it.name) || looks_incompressible(&it.path) { 0u16 } else { 8u16 };
                    w32(&mut w, 0x04034b50)?; w16(&mut w, if z64 { 45 } else { 20 })?; w16(&mut w, flags)?; w16(&mut w, method)?;
                    w16(&mut w, time)?; w16(&mut w, date)?; w32(&mut w, 0)?;
                    if z64 { w32(&mut w, 0xFFFF_FFFF)?; w32(&mut w, 0xFFFF_FFFF)?; } else { w32(&mut w, 0)?; w32(&mut w, 0)?; }
                    w16(&mut w, name_b.len() as u16)?; w16(&mut w, if z64 { 20 } else { 0 })?; w.write_all(name_b)?;
                    if z64 { w16(&mut w, 1)?; w16(&mut w, 16)?; w64(&mut w, 0)?; w64(&mut w, 0)?; }
                    let start = w.pos;
                    let mut f = File::open(lp(&it.path))?;
                    let mut crc = crc32fast::Hasher::new();
                    let mut usz = 0u64;
                    let mut buf = vec![0u8; 1 << 20];
                    if method == 8 {
                        usz = deflate_parallel(&mut f, &mut w, level, progress, &mut crc, nthreads)?;
                    } else {
                        loop {
                            progress.check()?;
                            let nr = f.read(&mut buf)?;
                            if nr == 0 { break; }
                            crc.update(&buf[..nr]);
                            w.write_all(&buf[..nr])?;
                            usz += nr as u64;
                            progress.add_bytes(nr as u64);
                        }
                    }
                    let csz = w.pos - start;
                    let crc = crc.finalize();
                    w32(&mut w, 0x08074b50)?; w32(&mut w, crc)?;
                    let big = z64 || csz > 0xFFFF_FFFF || usz > 0xFFFF_FFFF;
                    if big { w64(&mut w, csz)?; w64(&mut w, usz)?; } else { w32(&mut w, csz as u32)?; w32(&mut w, usz as u32)?; }
                    nfiles += 1; nbytes += usz;
                    cd.push(CdEntry { name: it.name.clone(), flags, method, time, date, crc, csize: csz, usize_: usz, offset, ext_attr: 0x20 | (it.attrs & 0x7) });
                } else if let Some(d) = done {
                    w32(&mut w, 0x04034b50)?; w16(&mut w, 20)?; w16(&mut w, 0x0800)?; w16(&mut w, d.method)?;
                    w16(&mut w, time)?; w16(&mut w, date)?; w32(&mut w, d.crc)?; w32(&mut w, d.csize as u32)?; w32(&mut w, d.usize_ as u32)?;
                    w16(&mut w, name_b.len() as u16)?; w16(&mut w, 0)?; w.write_all(name_b)?;
                    w.write_all(&d.data)?;
                    nfiles += 1; nbytes += d.usize_;
                    cd.push(CdEntry { name: it.name.clone(), flags: 0x0800, method: d.method, time, date, crc: d.crc, csize: d.csize, usize_: d.usize_, offset, ext_attr: 0x20 | (it.attrs & 0x7) });
                } else {
                    if progress.cancel.load(Ordering::Relaxed) {
                        return Err(Box::new(Cancelled));
                    }
                    alp_common::log::warn("COMPRESS", &format!("Dosya okunamadı, atlandı: {}", display_path(&it.path)));
                }
                progress.done_items.fetch_add(1, Ordering::Relaxed);
            }
            // Merkez dizini
            let cd_off = w.pos;
            for e in &cd {
                let nb = e.name.as_bytes();
                let z_us = e.usize_ >= 0xFFFF_FFFF;
                let z_cs = e.csize >= 0xFFFF_FFFF;
                let z_of = e.offset >= 0xFFFF_FFFF;
                let mut extra = Vec::new();
                if z_us || z_cs || z_of {
                    let mut body = Vec::new();
                    if z_us { body.extend_from_slice(&e.usize_.to_le_bytes()); }
                    if z_cs { body.extend_from_slice(&e.csize.to_le_bytes()); }
                    if z_of { body.extend_from_slice(&e.offset.to_le_bytes()); }
                    extra.extend_from_slice(&1u16.to_le_bytes());
                    extra.extend_from_slice(&(body.len() as u16).to_le_bytes());
                    extra.extend_from_slice(&body);
                }
                let z = !extra.is_empty();
                w32(&mut w, 0x02014b50)?;
                w16(&mut w, if z { 45 } else { 20 })?; w16(&mut w, if z { 45 } else { 20 })?;
                w16(&mut w, e.flags)?; w16(&mut w, e.method)?; w16(&mut w, e.time)?; w16(&mut w, e.date)?;
                w32(&mut w, e.crc)?;
                w32(&mut w, if z_cs { 0xFFFF_FFFF } else { e.csize as u32 })?;
                w32(&mut w, if z_us { 0xFFFF_FFFF } else { e.usize_ as u32 })?;
                w16(&mut w, nb.len() as u16)?; w16(&mut w, extra.len() as u16)?; w16(&mut w, 0)?;
                w16(&mut w, 0)?; w16(&mut w, 0)?; w32(&mut w, e.ext_attr)?;
                w32(&mut w, if z_of { 0xFFFF_FFFF } else { e.offset as u32 })?;
                w.write_all(nb)?; w.write_all(&extra)?;
            }
            let cd_size = w.pos - cd_off;
            let cnt = cd.len() as u64;
            if cnt >= 0xFFFF || cd_size >= 0xFFFF_FFFF || cd_off >= 0xFFFF_FFFF {
                let z_pos = w.pos;
                w32(&mut w, 0x06064b50)?; w64(&mut w, 44)?; w16(&mut w, 45)?; w16(&mut w, 45)?;
                w32(&mut w, 0)?; w32(&mut w, 0)?; w64(&mut w, cnt)?; w64(&mut w, cnt)?; w64(&mut w, cd_size)?; w64(&mut w, cd_off)?;
                w32(&mut w, 0x07064b50)?; w32(&mut w, 0)?; w64(&mut w, z_pos)?; w32(&mut w, 1)?;
                w32(&mut w, 0x06054b50)?; w16(&mut w, 0)?; w16(&mut w, 0)?;
                w16(&mut w, 0xFFFF)?; w16(&mut w, 0xFFFF)?; w32(&mut w, 0xFFFF_FFFF)?; w32(&mut w, 0xFFFF_FFFF)?; w16(&mut w, 0)?;
            } else {
                w32(&mut w, 0x06054b50)?; w16(&mut w, 0)?; w16(&mut w, 0)?;
                w16(&mut w, cnt as u16)?; w16(&mut w, cnt as u16)?; w32(&mut w, cd_size as u32)?; w32(&mut w, cd_off as u32)?; w16(&mut w, 0)?;
            }
            w.flush()?;
            Ok(())
        })();
        if r.is_err() {
            progress.cancel.store(true, Ordering::Relaxed);
            cv.notify_all();
        }
        r
    });
    trace(t0, "sıkıştırma+yazma");
    drop(w);
    trace(t0, "dosya kapatma");
    if let Err(e) = result {
        let _ = fs::remove_file(lp(out_path));
        return Err(e);
    }
    Ok((nfiles, nbytes))
}

/// Dosyayı ilk okumada açan (binlerce açık tutamaç olmasın diye) ve ilerlemeyi sayan okuyucu.
struct LazyFile {
    path: PathBuf,
    f: Option<File>,
    progress: Arc<Progress>,
}

impl Read for LazyFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.progress.check().is_err() {
            return Err(std::io::Error::other("iptal"));
        }
        if self.f.is_none() {
            self.f = Some(File::open(lp(&self.path))?);
        }
        let n = self.f.as_mut().unwrap().read(buf)?;
        self.progress.add_bytes(n as u64);
        Ok(n)
    }
}

/// 7z'ye sıkıştırır (sevenz-rust2, katı LZMA2). Üst klasör adları korunur, boş klasörler eklenir.
pub fn compress_7z(out_path: &Path, inputs: &[PathBuf], progress: &Arc<Progress>) -> Res<(u64, u64)> {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, SourceReader};
    const SOLID_BLOCK: u64 = 256 << 20;
    let mut items = Vec::new();
    collect(inputs, out_path, &mut items)?;
    if items.is_empty() {
        return err("Sıkıştırılacak dosya bulunamadı.");
    }
    let total: u64 = items.iter().map(|i| i.size).sum();
    let nfiles = items.iter().filter(|i| !i.is_dir).count() as u64;
    progress.total_bytes.store(total.max(1), Ordering::Relaxed);
    progress.total_items.store(items.len() as u64, Ordering::Relaxed);
    let e7 = |e: sevenz_rust2::Error| -> Box<dyn std::error::Error + Send + Sync> { format!("7z hatası: {e}").into() };
    let mut w = ArchiveWriter::create(lp(out_path)).map_err(e7)?;
    let run = |w: &mut ArchiveWriter<File>| -> Res<()> {
        for it in items.iter().filter(|i| i.is_dir) {
            progress.check()?;
            w.push_archive_entry(ArchiveEntry::from_path(lp(&it.path), it.name.trim_end_matches('/').to_string()), None::<File>).map_err(e7)?;
            progress.done_items.fetch_add(1, Ordering::Relaxed);
        }
        let mut entries: Vec<ArchiveEntry> = Vec::new();
        let mut readers: Vec<SourceReader<LazyFile>> = Vec::new();
        let mut block = 0u64;
        let lazy = |it: &Item| LazyFile { path: it.path.clone(), f: None, progress: progress.clone() };
        for it in items.iter().filter(|i| !i.is_dir) {
            progress.check()?;
            progress.set_current(&it.name);
            let entry = ArchiveEntry::from_path(lp(&it.path), it.name.clone());
            if it.size >= SOLID_BLOCK {
                w.push_archive_entry(entry, Some(lazy(it))).map_err(e7)?;
                progress.done_items.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if block + it.size >= SOLID_BLOCK && !entries.is_empty() {
                let n = entries.len() as u64;
                w.push_archive_entries(std::mem::take(&mut entries), std::mem::take(&mut readers)).map_err(e7)?;
                progress.done_items.fetch_add(n, Ordering::Relaxed);
                block = 0;
            }
            block += it.size;
            entries.push(entry);
            readers.push(lazy(it).into());
        }
        if !entries.is_empty() {
            let n = entries.len() as u64;
            w.push_archive_entries(entries, readers).map_err(e7)?;
            progress.done_items.fetch_add(n, Ordering::Relaxed);
        }
        Ok(())
    };
    let mut res = run(&mut w);
    if progress.cancel.load(Ordering::Relaxed) {
        res = Err(Box::new(Cancelled));
    }
    if res.is_ok() {
        if let Err(e) = w.finish() {
            res = Err(format!("7z hatası: {e}").into());
        }
    } else {
        drop(w);
    }
    if let Err(e) = res {
        let _ = fs::remove_file(lp(out_path));
        return Err(e);
    }
    Ok((nfiles, total))
}
