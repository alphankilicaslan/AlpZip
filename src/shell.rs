//! Kabuk entegrasyonu: Gezgin'de seçme, Geri Dönüşüm Kutusu, kayıt defteri (HKCU) kayıtları.
use crate::extract::ARCHIVE_EXTS;
use crate::util::*;
use std::path::Path;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;
use windows::core::PCWSTR;

fn pw(s: &str) -> Vec<u16> {
    alp_common::wide(s)
}

pub fn com_init() -> bool {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() }
}

/// Gezgin'i açar; öğe verilen yolda seçili olur.
pub fn open_and_select(item: &Path) {
    let ok = com_init();
    let target = std::path::absolute(item).unwrap_or_else(|_| item.to_path_buf());
    let w = pw(&display_path(&target));
    let mut done = false;
    unsafe {
        let mut pidl: *mut windows::Win32::UI::Shell::Common::ITEMIDLIST = std::ptr::null_mut();
        if SHParseDisplayName(PCWSTR(w.as_ptr()), None::<&windows::Win32::System::Com::IBindCtx>, &mut pidl, 0, None).is_ok() && !pidl.is_null() {
            done = SHOpenFolderAndSelectItems(pidl, None, 0).is_ok();
            windows::Win32::System::Com::CoTaskMemFree(Some(pidl as _));
        }
    }
    if !done {
        let _ = std::process::Command::new("explorer.exe").arg(format!("/select,{}", display_path(&target))).spawn();
    }
    if ok {
        unsafe { CoUninitialize() };
    }
}

/// Klasörü Gezgin'de açar.
pub fn open_folder(dir: &Path) {
    let _ = std::process::Command::new("explorer.exe").arg(display_path(dir)).spawn();
}

/// Dosyayı/klasörü Geri Dönüşüm Kutusu'na taşır (kalıcı silme yok).
pub fn recycle(path: &Path) -> Res<()> {
    let inited = com_init();
    let r = (|| -> Res<()> {
        unsafe {
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            op.SetOperationFlags(FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOFX_RECYCLEONDELETE | FOF_NOERRORUI)?;
            let w = pw(&display_path(&std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())));
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None::<&windows::Win32::System::Com::IBindCtx>)?;
            op.DeleteItem(&item, None)?;
            op.PerformOperations()?;
        }
        Ok(())
    })();
    if inited {
        unsafe { CoUninitialize() };
    }
    r
}

pub fn open_url(url: &str) {
    let w = pw(url);
    let o = pw("open");
    unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            None,
            PCWSTR(o.as_ptr()),
            PCWSTR(w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
    }
}

// ---------------- Kayıt defteri ----------------

/// Kayıt kökü. Üretimde `Software\Classes`; testlerde yalıtılmış deneme anahtarı.
pub struct Reg {
    pub classes: String,
    pub registered_apps: String,
    pub soft: String,
    pub notify: bool,
}

impl Reg {
    pub fn real() -> Reg {
        Reg {
            classes: r"Software\Classes".into(),
            registered_apps: r"Software\RegisteredApplications".into(),
            soft: r"Software\AlpZip".into(),
            notify: true,
        }
    }
    #[allow(dead_code)]
    pub fn test(root: &str) -> Reg {
        Reg {
            classes: format!(r"{root}\Classes"),
            registered_apps: format!(r"{root}\RegisteredApplications"),
            soft: format!(r"{root}\AlpZipSoft"),
            notify: false,
        }
    }

    fn open_create(&self, sub: &str) -> Res<HKEY> {
        let mut h = HKEY::default();
        let w = pw(sub);
        let r = unsafe {
            RegCreateKeyExW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr()), None, PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE | KEY_READ, None, &mut h, None)
        };
        if r != ERROR_SUCCESS {
            return err(format!("Kayıt defteri anahtarı oluşturulamadı: {sub} ({})", r.0));
        }
        Ok(h)
    }

    /// Değer yazar. name=None => varsayılan değer.
    pub fn set(&self, sub: &str, name: Option<&str>, val: &str) -> Res<()> {
        let h = self.open_create(sub)?;
        let n = pw(name.unwrap_or(""));
        let v: Vec<u8> = val.encode_utf16().chain(std::iter::once(0)).flat_map(|c| c.to_le_bytes()).collect();
        let r = unsafe { RegSetValueExW(h, PCWSTR(n.as_ptr()), None, REG_SZ, Some(&v)) };
        unsafe { let _ = RegCloseKey(h); }
        if r != ERROR_SUCCESS {
            return err(format!("Kayıt defteri değeri yazılamadı: {sub} ({})", r.0));
        }
        Ok(())
    }

    pub fn del_tree(&self, sub: &str) {
        let w = pw(sub);
        unsafe { let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr())); }
    }

    pub fn del_value(&self, sub: &str, name: &str) {
        let w = pw(sub);
        let mut h = HKEY::default();
        unsafe {
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr()), None, KEY_WRITE, &mut h) == ERROR_SUCCESS {
                let n = pw(name);
                let _ = RegDeleteValueW(h, PCWSTR(n.as_ptr()));
                let _ = RegCloseKey(h);
            }
        }
    }

    pub fn exists(&self, sub: &str) -> bool {
        let w = pw(sub);
        let mut h = HKEY::default();
        unsafe {
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr()), None, KEY_READ, &mut h) == ERROR_SUCCESS {
                let _ = RegCloseKey(h);
                true
            } else {
                false
            }
        }
    }

    /// Hiç alt anahtarı ve değeri yoksa anahtarı siler.
    pub fn del_if_empty(&self, sub: &str) {
        let w = pw(sub);
        let mut h = HKEY::default();
        unsafe {
            if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr()), None, KEY_READ, &mut h) != ERROR_SUCCESS {
                return;
            }
            let (mut subs, mut vals) = (0u32, 0u32);
            let _ = RegQueryInfoKeyW(h, None, None, None, Some(&mut subs), None, None, Some(&mut vals), None, None, None, None);
            let _ = RegCloseKey(h);
            if subs == 0 && vals == 0 {
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(w.as_ptr()));
            }
        }
    }
}

const REG_EXTS: [&str; 9] = ["zip", "7z", "rar", "tar", "gz", "tgz", "xz", "bz2", "zst"];
const MENU_KEYS: [&str; 4] = ["AlpZip.MenuFile", "AlpZip.MenuArchive", "AlpZip.MenuDir", "AlpZip.MenuBg"];

fn q(exe: &str) -> String {
    format!("\"{exe}\"")
}

fn aqs_not_archives() -> String {
    ARCHIVE_EXTS.iter().map(|e| format!("NOT System.FileExtension:=\".{e}\"")).collect::<Vec<_>>().join(" AND ")
}

impl Reg {
    fn verb(&self, menu: &str, key: &str, label: &str, exe: &str, flag: &str, arg: &str, icon: &str) -> Res<()> {
        let base = format!(r"{}\{menu}\shell\{key}", self.classes);
        self.set(&base, Some("MUIVerb"), label)?;
        self.set(&base, Some("Icon"), icon)?;
        self.set(&base, Some("MultiSelectModel"), "Player")?;
        self.set(&format!(r"{base}\command"), None, &format!("{} {flag} \"{arg}\"", q(exe)))?;
        Ok(())
    }

    fn cascade(&self, top: &str, menu: &str, icon: &str, applies_to: Option<&str>) -> Res<()> {
        self.set(top, Some("MUIVerb"), "AlpZip")?;
        self.set(top, Some("Icon"), icon)?;
        self.set(top, Some("ExtendedSubCommandsKey"), menu)?;
        self.set(top, Some("MultiSelectModel"), "Player")?;
        if let Some(a) = applies_to {
            self.set(top, Some("AppliesTo"), a)?;
        }
        Ok(())
    }

    pub fn register(&self, exe: &str) -> Res<()> {
        let c = &self.classes;
        let icon = format!("{},0", q(exe));
        // ProgID
        let prog = format!(r"{c}\AlpZip.Archive");
        self.set(&prog, None, "AlpZip Arşivi")?;
        self.set(&prog, Some("FriendlyTypeName"), "AlpZip Arşivi")?;
        self.set(&format!(r"{prog}\DefaultIcon"), None, &icon)?;
        self.set(&format!(r"{prog}\shell"), None, "open")?;
        self.set(&format!(r"{prog}\shell\open"), Some("MUIVerb"), "AlpZip ile ayıkla")?;
        self.set(&format!(r"{prog}\shell\open\command"), None, &format!("{} --open \"%1\"", q(exe)))?;
        // Uygulama kaydı ("Birlikte aç" listesi)
        let app = format!(r"{c}\Applications\AlpZip.exe");
        self.set(&app, Some("FriendlyAppName"), "AlpZip")?;
        self.set(&format!(r"{app}\DefaultIcon"), None, &icon)?;
        self.set(&format!(r"{app}\shell\open\command"), None, &format!("{} --open \"%1\"", q(exe)))?;
        for e in REG_EXTS {
            self.set(&format!(r"{app}\SupportedTypes"), Some(&format!(".{e}")), "")?;
            self.set(&format!(r"{c}\.{e}\OpenWithProgids"), Some("AlpZip.Archive"), "")?;
        }
        // Ayarlar > Varsayılan uygulamalar
        let cap = format!(r"{}\Capabilities", self.soft);
        self.set(&cap, Some("ApplicationName"), "AlpZip")?;
        self.set(&cap, Some("ApplicationDescription"), "Hızlı arşiv ayıklama, sıkıştırma ve kopyalama aracı")?;
        for e in REG_EXTS {
            self.set(&format!(r"{cap}\FileAssociations"), Some(&format!(".{e}")), "AlpZip.Archive")?;
        }
        self.set(&self.registered_apps, Some("AlpZip"), &cap)?;
        // Bağlam menüsü
        self.verb("AlpZip.MenuFile", "01compress", "AlpZip: ZIP'e sıkıştır", exe, "--ctx-compress", "%1", &icon)?;
        self.verb("AlpZip.MenuFile", "02copy", "AlpZip: Hızlı kopyala", exe, "--ctx-copy", "%1", &icon)?;
        self.verb("AlpZip.MenuFile", "03move", "AlpZip: Hızlı taşı", exe, "--ctx-move", "%1", &icon)?;
        self.verb("AlpZip.MenuArchive", "01here", "AlpZip: Buraya ayıkla", exe, "--ctx-extract-here", "%1", &icon)?;
        self.verb("AlpZip.MenuArchive", "02folder", "AlpZip: Klasöre ayıkla", exe, "--ctx-extract-folder", "%1", &icon)?;
        self.verb("AlpZip.MenuArchive", "03compress", "AlpZip: ZIP'e sıkıştır", exe, "--ctx-compress", "%1", &icon)?;
        self.verb("AlpZip.MenuArchive", "04copy", "AlpZip: Hızlı kopyala", exe, "--ctx-copy", "%1", &icon)?;
        self.verb("AlpZip.MenuArchive", "05move", "AlpZip: Hızlı taşı", exe, "--ctx-move", "%1", &icon)?;
        self.verb("AlpZip.MenuDir", "01compress", "AlpZip: ZIP'e sıkıştır", exe, "--ctx-compress", "%1", &icon)?;
        self.verb("AlpZip.MenuDir", "02copy", "AlpZip: Hızlı kopyala", exe, "--ctx-copy", "%1", &icon)?;
        self.verb("AlpZip.MenuDir", "03move", "AlpZip: Hızlı taşı", exe, "--ctx-move", "%1", &icon)?;
        self.verb("AlpZip.MenuDir", "04paste", "AlpZip: Buraya yapıştır", exe, "--ctx-paste", "%1", &icon)?;
        self.verb("AlpZip.MenuBg", "01paste", "AlpZip: Buraya yapıştır", exe, "--ctx-paste", "%V", &icon)?;
        // Menü anahtarları sınıf kökünde yer almalı (ExtendedSubCommandsKey HKCR altında aranır)
        for m in MENU_KEYS {
            let base = format!(r"{c}\{m}");
            // verb() zaten alt anahtarları oluşturdu; ProgID kökünde varsayılan değer için
            self.set(&base, None, "AlpZip")?;
        }
        self.cascade(&format!(r"{c}\*\shell\AlpZip"), "AlpZip.MenuFile", &icon, Some(&aqs_not_archives()))?;
        self.cascade(&format!(r"{c}\Directory\shell\AlpZip"), "AlpZip.MenuDir", &icon, None)?;
        self.cascade(&format!(r"{c}\Directory\Background\shell\AlpZip"), "AlpZip.MenuBg", &icon, None)?;
        for e in ARCHIVE_EXTS {
            self.cascade(&format!(r"{c}\SystemFileAssociations\.{e}\shell\AlpZip"), "AlpZip.MenuArchive", &icon, None)?;
        }
        if self.notify {
            notify_assoc_changed();
        }
        Ok(())
    }

    pub fn unregister(&self) {
        let c = &self.classes;
        self.del_tree(&format!(r"{c}\AlpZip.Archive"));
        self.del_tree(&format!(r"{c}\Applications\AlpZip.exe"));
        for m in MENU_KEYS {
            self.del_tree(&format!(r"{c}\{m}"));
        }
        self.del_tree(&format!(r"{c}\*\shell\AlpZip"));
        self.del_tree(&format!(r"{c}\Directory\shell\AlpZip"));
        self.del_tree(&format!(r"{c}\Directory\Background\shell\AlpZip"));
        for e in ARCHIVE_EXTS {
            self.del_tree(&format!(r"{c}\SystemFileAssociations\.{e}\shell\AlpZip"));
            self.del_if_empty(&format!(r"{c}\SystemFileAssociations\.{e}\shell"));
            self.del_if_empty(&format!(r"{c}\SystemFileAssociations\.{e}"));
        }
        for e in REG_EXTS {
            self.del_value(&format!(r"{c}\.{e}\OpenWithProgids"), "AlpZip.Archive");
            self.del_if_empty(&format!(r"{c}\.{e}\OpenWithProgids"));
            self.del_if_empty(&format!(r"{c}\.{e}"));
        }
        self.del_value(&self.registered_apps, "AlpZip");
        self.del_tree(&self.soft);
        self.del_if_empty(&format!(r"{c}\*\shell"));
        if self.notify {
            notify_assoc_changed();
        }
    }

    pub fn is_registered(&self) -> bool {
        self.exists(&format!(r"{}\AlpZip.Archive", self.classes))
    }
}

pub fn notify_assoc_changed() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// Kullanıcıyı Ayarlar > Varsayılan uygulamalar sayfasına götürür.
pub fn open_default_apps_settings() {
    open_url("ms-settings:defaultapps?registeredAppUser=AlpZip");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_roundtrip_in_test_root() {
        let root = r"Software\AlpZipUnitTestRoot";
        let r = Reg::test(root);
        r.register(r"C:\Test\AlpZip.exe").unwrap();
        assert!(r.is_registered());
        assert!(r.exists(&format!(r"{root}\Classes\*\shell\AlpZip")));
        assert!(r.exists(&format!(r"{root}\Classes\AlpZip.MenuBg\shell\01paste\command")));
        r.unregister();
        assert!(!r.is_registered());
        // test kökünü tamamen temizle
        r.del_tree(root);
        assert!(!r.exists(root));
    }
}
