# AlpZip

Rust ile yazılmış hızlı arşiv aracı ve hızlı dosya kopyalayıcı. Amaç sürtünmeyi kaldırmak: indirdiğiniz bir
.zip dosyasını çift tıkladığınızda (ya da tarayıcının indirme çubuğunda "Aç" dediğinizde) AlpZip arşivi
hemen yanına ayıklar ve ayıklanan klasörü Gezgin'de açar. Sihirbaz yok, masaüstüne sürükleme yok.

## Özellikler

### Ayıklama
- Biçimler: `.zip` (zip64, AES/ZipCrypto parolalı), `.7z`, `.rar`, `.tar`, `.tar.gz/.tgz`, `.tar.xz`, `.tar.bz2`, `.tar.zst`, `.gz`, `.bz2`, `.xz`, `.zst`.
- ZIP girdileri paralel ayıklanır (her iş parçacığı kendi dosya tutamacını açar), büyük yazma arabellekleri, dosya boyutu önceden ayrılır, değişiklik zamanları geri yüklenir.
- ZIP dosya adı kodlaması: UTF-8 bayrağı, CP437 ve Türkçe CP857 (ş, ğ, ı, İ ...) otomatik tespit edilir.
- Akıllı hedef: `<arşiv klasörü>\<arşiv adı>\`. Arşivde tek bir üst klasör (ya da tek dosya) varsa çift iç içe klasör oluşmadan doğrudan arşiv klasörüne ayıklanır. Hedef varsa `Ad (2)`, `Ad (3)` ... kullanılır; hiçbir şey sessizce üzerine yazılmaz.
- Güvenlik: zip-slip (`..`, mutlak yollar) engellenir; `CON`, `NUL` gibi ayrılmış adlar ve sonda nokta/boşluk düzeltilir; toplam boyut boş disk alanıyla karşılaştırılır.
- Ayıklama önce gizli bir geçici klasöre yapılır, tamamlanınca yerine taşınır: iptal/hata durumunda yarım klasör kalmaz.
- Bittiğinde Gezgin açılır ve ayıklanan öğe seçilir (ayardan kapatılabilir). İsteğe bağlı: arşivi Geri Dönüşüm Kutusu'na taşı (kalıcı silme yok).
- İlerleme penceresi yalnızca işlem ~400 ms'den uzun sürerse görünür (koyu tema, MB/sn, kalan süre, İptal). Pencere odağı çalmaz; oyun sırasında da kullanılabilir.
- Aynı anda birden çok iş sıraya girer (tek örnek + adlandırılmış boru hattı).

### Sıkıştırma
- **ZIP'e sıkıştır**: seçili dosya/klasörler yanlarında `<ad>.zip` olarak (benzersiz adla) sıkıştırılır. Dosyalar iş parçacıkları üzerinde paralel deflate edilir, büyük dosyalar parçalara bölünüp paralel sıkıştırılır, zip64 gerektiğinde otomatik kullanılır, adlar UTF-8'dir. Rastgele/medya verisi otomatik "stored" yazılır.
- `.7z` çıktı da desteklenir (`--compress cikti.7z ...` ve bağlam menüsünde komut satırı bayrağı `--ctx-compress7z`).

### Hızlı kopyala / taşı
- Bağlam menüsü: **Hızlı kopyala**, **Hızlı taşı** (seçimi saklar: çalışan örnek + `%LOCALAPPDATA%\AlpZip\clipboard.json`) ve hedef klasörde **Buraya yapıştır**.
- Motor: önce kaynakları tarar, sonra 8-16 iş parçacıklı havuzla kopyalar; küçük dosyalar paralel, büyük dosyalar 4-16 MB arabellekle; 256 MB üstü dosyalarda `FILE_FLAG_NO_BUFFERING`; zaman damgaları ve öznitelikler korunur; uzun yollar (`\\?\`) desteklenir.
- Aynı birimde taşıma anında yeniden adlandırmadır. Birimler arası taşıma = kopyala + boyut doğrula + kaynağı sil.
- Çakışmada tek küçük pencere: **Üzerine yaz / Atla / İkisini de tut** + **Tümüne uygula**. İlerleme penceresinde Duraklat / İptal. İş bitince özet bildirimi (toast).
- İsteğe bağlı xxh3 doğrulama (ayar, varsayılan kapalı).

## Kurulum / kayıt (yönetici gerekmez)
```
AlpZip.exe --register      # HKCU altına ilişkilendirme + sağ tık menüsü yazar
AlpZip.exe --unregister    # AlpZip'in oluşturduğu tüm anahtarları siler
```
Windows varsayılan uygulama seçimini `UserChoice` karmasıyla korur; AlpZip bunu taklit etmez. `--register` sonrası
**Ayarlar > Varsayılan uygulamalar** sayfası açılır: `.zip` (ve isterseniz `.7z`, `.rar`) için AlpZip'i seçip
"Varsayılan yap"a tıklayın. Aynı işlemi ana penceredeki **Varsayılan ZIP uygulaması yap** düğmesi de yapar.

Sağ tık menüsü "AlpZip" alt menüsü altında toplanır:
`Buraya ayıkla` (akıllı hedef), `Klasöre ayıkla` (her zaman `<ad>\` klasörü), `ZIP'e sıkıştır`, `Hızlı kopyala`,
`Hızlı taşı`, `Buraya yapıştır`. Çoklu seçimde (`MultiSelectModel=Player`) her çağrı çalışan örneğe iletilir ve
~300 ms içinde gelen yollar tek işte birleştirilir.

## Komut satırı
```
AlpZip.exe                                   ana pencere (sürükle-bırak, ayarlar)
AlpZip.exe arsiv.zip                         ayıkla ve klasörü aç
AlpZip.exe --extract arsiv.zip [--dest KLASÖR] [--folder] [--password PAROLA] [--no-open]
AlpZip.exe --compress cikti.zip yol1 yol2 ...      (uzantı .7z ise 7z)
AlpZip.exe --copy HEDEF yol1 yol2 ... [--move] [--verify] [--overwrite | --skip]
AlpZip.exe --bench                           ölçüm (geçici klasörde)
AlpZip.exe --version
```
`--dest` verilirse arşivin içeriği o klasöre ayıklanır (çakışan öğeler `Ad (2)` olur). CLI çıktısı üst konsola yazılır;
`ALPZIP_OUT=dosya.txt` ortam değişkeni çıktıyı ek olarak dosyaya da ekler. Çıkış kodu 0 = başarı.

## Ayarlar
`%LOCALAPPDATA%\AlpZip\settings.json`: `open_folder` (varsayılan true), `recycle_archive` (false), `verify_copy` (false),
`progress_delay_ms` (400). Günlükler: `%LOCALAPPDATA%\AlpEcosystem\logs\AlpZip\app.log`.

## Derleme
```
.\build.ps1                 # cargo build --release + AlpZip.exe kopyası
.\build.ps1 -Version 1.0.1  # sürümü Cargo.toml'a yazıp derler
```
Gereksinimler: Rust stable (msvc), Visual Studio Build Tools (unrar ve xz C kodu derlenir).
Ortak kütüphane: `..\AlpEcosystem\Shared\alp_common_rs` (güncelleme, günlük, tek örnek, toast).
Güncelleme: `alp_common::update::spawn_auto_update("alpzip", ...)`; sürüm yükseltmeyi `Release_All.ps1` yapar
(Cargo.toml sürümü + catalog.json birlikte artırılmalıdır).
