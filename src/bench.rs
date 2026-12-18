//! --bench: geçici klasörde sıkıştırma / ayıklama / kopyalama süreleri.
use crate::util::*;
use crate::{compress, copy, extract};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

fn lcg(state: &mut u64) -> u64 {
    *state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    *state >> 33
}

pub fn run() -> i32 {
    let root = std::env::temp_dir().join(format!("alpzip-bench-{}", std::process::id()));
    let src = root.join("kaynak");
    let _ = fs::remove_dir_all(&root);
    if let Err(e) = fs::create_dir_all(src.join("alt")) {
        out(&format!("HATA: {e}"));
        return 1;
    }
    out("AlpZip karşılaştırma testi (geçici klasör)");
    // Veri: 1500 küçük (metin benzeri) + 1 büyük (64 MB karışık)
    let mut s = 12345u64;
    let t = Instant::now();
    for i in 0..1500 {
        let dir = if i % 2 == 0 { src.clone() } else { src.join("alt") };
        let mut f = fs::File::create(dir.join(format!("dosya_{i}.txt"))).unwrap();
        let n = 4096 + (lcg(&mut s) % 60000) as usize;
        let mut buf = Vec::with_capacity(n);
        while buf.len() < n {
            let w = lcg(&mut s) % 200;
            buf.extend_from_slice(format!("satır {w} merhaba dünya alpzip test verisi\n").as_bytes());
        }
        f.write_all(&buf).unwrap();
    }
    {
        let mut f = fs::File::create(src.join("buyuk.bin")).unwrap();
        let mut chunk = vec![0u8; 1 << 20];
        for i in 0..64u64 {
            for (j, b) in chunk.iter_mut().enumerate() {
                *b = if (j / 4096) % 2 == 0 { (lcg(&mut s) & 0xff) as u8 } else { (i as u8).wrapping_add((j % 251) as u8) };
            }
            f.write_all(&chunk).unwrap();
        }
    }
    let total: u64 = walk_size(&src);
    out(&format!("  Veri hazırlandı: {} ({:.2} sn)", fmt_size(total), t.elapsed().as_secs_f64()));

    let zip = root.join("test.zip");
    let p = Arc::new(Progress::new("bench", false));
    let t = Instant::now();
    let r = compress::compress_zip(&zip, std::slice::from_ref(&src), &p);
    let ct = t.elapsed().as_secs_f64();
    match r {
        Ok((n, b)) => out(&format!(
            "  ZIP sıkıştırma : {n} dosya, {} -> {} , {:.2} sn ({}/sn)",
            fmt_size(b),
            fmt_size(fs::metadata(&zip).map(|m| m.len()).unwrap_or(0)),
            ct,
            fmt_size((b as f64 / ct.max(1e-6)) as u64)
        )),
        Err(e) => {
            out(&format!("  ZIP sıkıştırma HATA: {e}"));
            return 1;
        }
    }
    let dest = root.join("cikti");
    let p = Arc::new(Progress::new("bench", false));
    let t = Instant::now();
    let opts = extract::Opts { mode: extract::Mode::Into(dest.clone()), password: None, ask_password: None, progress: p };
    match extract::extract(&zip, &opts) {
        Ok(o) => {
            let et = t.elapsed().as_secs_f64();
            out(&format!("  ZIP ayıklama   : {} dosya, {} , {:.2} sn ({}/sn)", o.files, fmt_size(o.bytes), et, fmt_size((o.bytes as f64 / et.max(1e-6)) as u64)));
        }
        Err(e) => {
            out(&format!("  ZIP ayıklama HATA: {e}"));
            return 1;
        }
    }
    let cdest = root.join("kopya");
    let p = Arc::new(Progress::new("bench", false));
    let t = Instant::now();
    let opts = copy::Opts { move_mode: false, verify: false, progress: p, conflict: Arc::new(|_| copy::Decision::Overwrite) };
    match copy::run(&[PathBuf::from(&src)], &cdest, &opts) {
        Ok(r) => {
            let kt = t.elapsed().as_secs_f64();
            out(&format!("  Hızlı kopyalama: {} dosya, {} , {:.2} sn ({}/sn), hata: {}", r.files, fmt_size(r.bytes), kt, fmt_size((r.bytes as f64 / kt.max(1e-6)) as u64), r.errors.len()));
        }
        Err(e) => {
            out(&format!("  Kopyalama HATA: {e}"));
            return 1;
        }
    }
    // Doğrulama: kopya boyutu
    let a = walk_size(&src);
    let b = walk_size(&cdest.join("kaynak"));
    out(&format!("  Boyut doğrulama: kaynak {a} B, kopya {b} B -> {}", if a == b { "EŞİT" } else { "FARKLI" }));
    let _ = fs::remove_dir_all(&root);
    if a == b { 0 } else { 1 }
}

fn walk_size(p: &std::path::Path) -> u64 {
    let mut t = 0;
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            if let Ok(m) = e.metadata() {
                if m.is_dir() { t += walk_size(&e.path()) } else { t += m.len() }
            }
        }
    }
    t
}
