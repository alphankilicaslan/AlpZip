#![windows_subsystem = "windows"]
//! AlpZip - hızlı arşiv aracı ve hızlı dosya kopyalayıcı.
mod bench;
mod compress;
mod copy;
mod encoding;
mod extract;
mod host;
mod settings;
mod shell;
mod ui;
mod util;

use host::{Msg, VERSION};
use std::path::PathBuf;
use std::sync::Arc;
use util::*;

fn flag_val(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn has(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

/// Bayrak olmayan, değer alan bayrakların değerlerini dışlayan konumsal argümanlar.
fn positionals(args: &[String], value_flags: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if value_flags.contains(&a.as_str()) {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        out.push(a.clone());
        i += 1;
    }
    out
}

fn main() {
    alp_common::log::install_crash_guard("AlpZip", "AlpZip");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = real_main(&args);
    std::process::exit(code);
}

fn real_main(args: &[String]) -> i32 {
    let first = args.first().map(|s| s.as_str()).unwrap_or("");
    match first {
        "--version" | "-v" => {
            out(&format!("AlpZip {VERSION}"));
            0
        }
        "--bench" => bench::run(),
        // Gizli: çökme kalkanı testi (panik / yerel erişim ihlali)
        "--crash-test" => {
            if args.get(1).map(|s| s.as_str()) == Some("native") {
                unsafe { std::ptr::write_volatile(std::ptr::null_mut::<u32>(), 1) };
            }
            panic!("crash-test paniği");
        }
        "--extract" => cli_extract(&args[1..]),
        "--compress" => cli_compress(&args[1..]),
        "--copy" => cli_copy(&args[1..]),
        "--register" => cmd_register(),
        "--unregister" => cmd_unregister(),
        "--open" | "--ctx-extract-here" => launch_host(host_msg("ext-here", &args[1..])),
        "--ctx-extract-folder" => launch_host(host_msg("ext-folder", &args[1..])),
        "--ctx-compress" => launch_host(host_msg("compress", &args[1..])),
        "--ctx-compress7z" => launch_host(host_msg("compress7z", &args[1..])),
        "--ctx-copy" => launch_host(host_msg("copy", &args[1..])),
        "--ctx-move" => launch_host(host_msg("move", &args[1..])),
        "--ctx-paste" => launch_host(host_msg("paste", &args[1..])),
        "" => launch_host(Msg { cmd: "show".into(), paths: vec![] }),
        s if s.starts_with("--") => {
            out(&format!("Bilinmeyen seçenek: {s}\nKullanım: AlpZip.exe [--extract arşiv [--dest klasör] [--no-open]] [--compress çıktı.zip yollar...] [--copy hedef yollar... [--move]] [--bench] [--version] [--register] [--unregister]"));
            2
        }
        // Doğrudan dosya sürükleyip bırakma / "Birlikte aç"
        _ => launch_host(host_msg("open", args)),
    }
}

/// Gezgin `"%V"` ile sürücü kökünü (`C:\`) verirse `\"` kaçış dizisi yüzünden argüman `C:"` olur; onarır.
fn fix_arg(s: &str) -> String {
    match s.strip_suffix('"') {
        Some(t) if !t.is_empty() => {
            let t = t.trim_end_matches('"');
            if t.ends_with('\\') { t.to_string() } else { format!("{t}\\") }
        }
        _ => s.to_string(),
    }
}

fn host_msg(cmd: &str, rest: &[String]) -> Msg {
    Msg { cmd: cmd.into(), paths: rest.iter().filter(|s| !s.is_empty()).map(|s| PathBuf::from(fix_arg(s))).collect() }
}

/// Tek örnek: çalışan örneğe ilet, yoksa host ol.
fn launch_host(msg: Msg) -> i32 {
    let msgs = [msg];
    let mut sent = 0usize;
    for _ in 0..8 {
        if let Some(guard) = alp_common::single_instance::acquire(host::INSTANCE_NAME) {
            let show = msgs[sent..].iter().any(|m| m.cmd == "show");
            let rest: Vec<Msg> = msgs[sent..].iter().filter(|m| m.cmd != "show").cloned().collect();
            std::mem::forget(guard); // süreç boyunca tutulur
            host::run(rest, show);
        }
        while sent < msgs.len() {
            if alp_common::single_instance::send_to_running(host::INSTANCE_NAME, &host::encode_msg(&msgs[sent])) {
                sent += 1;
            } else {
                break;
            }
        }
        if sent >= msgs.len() {
            return 0;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    1
}

fn cmd_register() -> i32 {
    let exe = display_path(&alp_common::paths::exe_path());
    match shell::Reg::real().register(&exe) {
        Ok(()) => {
            alp_common::log::info("REGISTER", "kayıt tamam");
            out("AlpZip kaydedildi (HKCU). Ayarlar'da varsayılan uygulamayı seçin.");
            // Oyun koruması / sessiz kurulum: tam ekran oyun açıkken veya --quiet ile pencere açma.
            let quiet = std::env::args().any(|a| a == "--quiet") || alp_common::game::is_fullscreen_active();
            if quiet {
                alp_common::toast::show("AlpZip kuruldu", "Sağ tık menüsü hazır. .zip'i AlpZip ile açmak için: Ayarlar > Varsayılan uygulamalar > AlpZip.", None);
                return 0;
            }
            shell::open_default_apps_settings();
            ui::message_box(
                "AlpZip - Kayıt tamamlandı",
                "AlpZip kaydedildi ve sağ tık menüsüne eklendi.\n\nWindows, varsayılan uygulama seçimini yalnızca sizin yapmanıza izin verir. Açılan 'Varsayılan uygulamalar' sayfasında AlpZip'i seçip .zip (ve isterseniz .7z, .rar) için 'Varsayılan yap'a tıklayın.",
                false,
            );
            0
        }
        Err(e) => {
            out(&format!("Kayıt başarısız: {e}"));
            1
        }
    }
}

fn cmd_unregister() -> i32 {
    shell::Reg::real().unregister();
    out("AlpZip kaydı kaldırıldı.");
    0
}

fn cli_progress(title: &str) -> Arc<Progress> {
    Arc::new(Progress::new(title, false))
}

fn cli_extract(args: &[String]) -> i32 {
    let pos = positionals(args, &["--dest", "--password"]);
    let Some(archive) = pos.first() else {
        out("Kullanım: --extract <arşiv> [--dest <klasör>] [--no-open] [--password <parola>] [--folder]");
        return 2;
    };
    let archive = PathBuf::from(archive);
    let mode = if let Some(d) = flag_val(args, "--dest") {
        extract::Mode::Into(PathBuf::from(d))
    } else if has(args, "--folder") {
        extract::Mode::Folder
    } else {
        extract::Mode::Smart
    };
    let p = cli_progress("Ayıklanıyor");
    let t0 = std::time::Instant::now();
    let opts = extract::Opts { mode, password: flag_val(args, "--password"), ask_password: None, progress: p };
    match extract::extract(&archive, &opts) {
        Ok(o) => {
            let secs = t0.elapsed().as_secs_f64();
            out(&format!(
                "TAMAM: {} dosya, {} -> {} ({:.2} sn){}",
                o.files,
                fmt_size(o.bytes),
                display_path(&o.item),
                secs,
                if o.blocked > 0 { format!(" [{} güvensiz girdi engellendi]", o.blocked) } else { String::new() }
            ));
            let s = settings::get();
            if !has(args, "--no-open") {
                if s.recycle_archive {
                    let _ = shell::recycle(&archive);
                }
                if s.open_folder {
                    if o.wrapper { shell::open_folder(&o.item) } else { shell::open_and_select(&o.item) }
                }
            }
            0
        }
        Err(e) => {
            out(&format!("HATA: {e}"));
            1
        }
    }
}

fn cli_compress(args: &[String]) -> i32 {
    let pos = positionals(args, &[]);
    if pos.len() < 2 {
        out("Kullanım: --compress <çıktı.zip|çıktı.7z> <yollar...>");
        return 2;
    }
    let outp = PathBuf::from(&pos[0]);
    let inputs: Vec<PathBuf> = pos[1..].iter().map(PathBuf::from).collect();
    if let Some(parent) = outp.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(lp(parent));
        }
    }
    let p = cli_progress("Sıkıştırılıyor");
    let t0 = std::time::Instant::now();
    let is7z = pos[0].to_lowercase().ends_with(".7z");
    let r = if is7z { compress::compress_7z(&outp, &inputs, &p) } else { compress::compress_zip(&outp, &inputs, &p) };
    match r {
        Ok((n, b)) => {
            let size = std::fs::metadata(lp(&outp)).map(|m| m.len()).unwrap_or(0);
            out(&format!("TAMAM: {n} dosya, {} -> {} ({:.2} sn) {}", fmt_size(b), fmt_size(size), t0.elapsed().as_secs_f64(), display_path(&outp)));
            0
        }
        Err(e) => {
            out(&format!("HATA: {e}"));
            1
        }
    }
}

fn cli_copy(args: &[String]) -> i32 {
    let pos = positionals(args, &[]);
    if pos.len() < 2 {
        out("Kullanım: --copy <hedef> <yollar...> [--move] [--verify] [--overwrite|--skip]");
        return 2;
    }
    let dest = PathBuf::from(&pos[0]);
    let sources: Vec<PathBuf> = pos[1..].iter().map(PathBuf::from).collect();
    let decision = if has(args, "--overwrite") {
        copy::Decision::Overwrite
    } else if has(args, "--skip") {
        copy::Decision::Skip
    } else {
        copy::Decision::KeepBoth
    };
    let p = cli_progress("Kopyalanıyor");
    let opts = copy::Opts {
        move_mode: has(args, "--move"),
        verify: has(args, "--verify") || settings::get().verify_copy,
        progress: p,
        conflict: Arc::new(move |_| decision),
    };
    match copy::run(&sources, &dest, &opts) {
        Ok(r) => {
            let speed = if r.secs > 0.0 { r.bytes as f64 / r.secs } else { 0.0 };
            out(&format!(
                "TAMAM: {} dosya, {}, {:.2} sn, {}/sn, anında taşınan: {}, atlanan: {}, hata: {}",
                r.files,
                fmt_size(r.bytes),
                r.secs,
                fmt_size(speed as u64),
                r.instant,
                r.skipped,
                r.errors.len()
            ));
            for e in r.errors.iter().take(10) {
                out(&format!("  HATA: {e}"));
            }
            if r.errors.is_empty() { 0 } else { 1 }
        }
        Err(e) => {
            out(&format!("HATA: {e}"));
            1
        }
    }
}
