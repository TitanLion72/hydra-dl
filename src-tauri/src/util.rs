//! Dosya adi, Content-Disposition ve yol yardimcilari.

use std::path::{Path, PathBuf};
use url::Url;

const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Windows'ta yasak karakterleri temizler, uzunlugu sinirlar, bos sonuca
/// "download" yazar. Uzanti korunur.
pub fn sanitize_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect();

    let mut name = cleaned.trim().trim_matches('.').trim().to_string();
    if name.is_empty() {
        return "download".into();
    }

    // "CON.txt" de Windows'ta rezerve; kok ada bak.
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        name.insert(0, '_');
    }

    // Uzantiyi koruyarak 180 karaktere kirp (char siniri guvenli).
    if name.chars().count() > 180 {
        let path = Path::new(&name);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("download");
        let keep = 180usize.saturating_sub(ext.chars().count() + 1);
        let short: String = stem.chars().take(keep).collect();
        name = if ext.is_empty() {
            short
        } else {
            format!("{short}.{ext}")
        };
    }
    name
}

/// Ayni klasorde cakisma varsa "ad (1).ext" uretir.
pub fn unique_path(dir: &Path, filename: &str) -> PathBuf {
    let first = dir.join(filename);
    if !first.exists() {
        return first;
    }
    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download");
    let ext = path.extension().and_then(|e| e.to_str());
    for n in 1..10_000u32 {
        let candidate = match ext {
            Some(ext) => dir.join(format!("{stem} ({n}).{ext}")),
            None => dir.join(format!("{stem} ({n})")),
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}", chrono::Utc::now().timestamp_millis()))
}

/// Tek bir yol bileseni uretir; hicbir zaman ayirici icermez.
/// `".."`, `"."`, surucu oneki, UNC, kontrol karakterleri reddedilir.
/// Bos/tamamen gecersiz girdi `"download"` doner. 120 bayta kirpilir.
pub fn safe_component(raw: &str) -> String {
    // Ayiricilar ve kontrol karakterleri `_` olur, rezerve adlar korunur.
    let mut name = sanitize_filename(raw);

    // Bastaki/sondaki nokta ve bosluk kalintisini at (" .x" gibi).
    name = name.trim_matches(['.', ' ']).to_string();

    // `C:` gibi surucu oneki kaldiysa at (sanitize ':' -> '_' yapar; savunma).
    let drive = name
        .as_bytes()
        .get(..2)
        .is_some_and(|b| b[0].is_ascii_alphabetic() && b[1] == b':');
    if drive {
        name = name[2..].trim_matches(['.', ' ']).to_string();
    }

    if name.is_empty() {
        return "download".into();
    }

    // 120 bayt siniri; UTF-8 karakterini bolmemek icin sinirdan geri gel.
    if name.len() > 120 {
        let mut end = 120;
        while end > 0 && !name.is_char_boundary(end) {
            end -= 1;
        }
        name.truncate(end);
        name = name.trim_end_matches(['.', ' ']).to_string();
    }

    if name.is_empty() {
        return "download".into();
    }
    name
}

/// Alt klasoru **olusturarak** talep eder.
///
/// `unique_folder` yalnizca "var mi" diye bakar; klasoru sonradan motor
/// olusturdugu icin iki kayit ayni anda ayni adi alabilir ve iki torrent tek
/// klasoru paylasir (birini silmek digerinin dosyalarini goturur). Burada
/// secim ile olusturma tek adim: `create_dir` yarisi kaybedene
/// `AlreadyExists` doner, o da sonraki numarayi dener.
pub fn create_unique_folder(parent: &Path, name: &str) -> std::io::Result<PathBuf> {
    let base = safe_component(name);
    for n in 1..=999u32 {
        let candidate = if n == 1 {
            parent.join(&base)
        } else {
            parent.join(format!("{base} ({n})"))
        };
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            // Ust klasor yoksa once onu olustur, sonra tekrar dene.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(parent)?;
                match std::fs::create_dir(&candidate) {
                    Ok(()) => return Ok(candidate),
                    Err(inner) if inner.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(inner) => return Err(inner),
                }
            }
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "uygun klasor adi bulunamadi",
    ))
}

/// Hedefe ait **kimliğe özgü** geçici dosya adı:
/// `<hedef>.<sahiplenici>.hydra-tmp` (örn. `<id>-video`).
///
/// Aynı ada sahip iki indirme aynı anda biterse deterministik
/// `<hedef>.hydra-tmp` ikisi için de aynıydı: birinin yazdığı geçici
/// dosya diğerininkiyle karışabilir ya da üzerine yazılabilirdi. Sahip
/// adı indirme kimliğini (ve DASH'te akış etiketini) taşır; kimlik
/// karakterleri dışındakiler `_` olur. Eski `<hedef>.hydra-tmp`
/// kalıntıları kimseye ait sayılmaz ve dokunulmaz (yarım dosya olarak
/// kalırlar, resume yolları bunları okumaz).
pub fn temp_path_for(target: &Path, owner: &str) -> PathBuf {
    let cleaned: String = owner
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let cleaned = cleaned.trim_matches('.');
    let owner = if cleaned.is_empty() { "owner" } else { cleaned };
    let mut name = target.as_os_str().to_os_string();
    name.push(format!(".{owner}.hydra-tmp"));
    PathBuf::from(name)
}

/// Dosya sahiplenme: `create_unique_folder` deseninin dosya karşılığı.
///
/// "Ad var mı?" bakmak yerine boş bir yer tutucu dosyayı
/// `create_new(true)` ile **atomik** açar: yarışı kaybeden
/// `AlreadyExists` alır ve bir sonraki numarayı dener ("ad (1).ext").
/// Dönen yol artık bizimdir; yayınlama `publish_claimed_file` ile
/// yapılır. Yer tutucu yayınlanmadan silinirse ad yeniden boşa çıkar —
/// silme yalnızca sahiplenme hatasında yapılır (`publish_unique_file`).
pub fn claim_unique_file(dir: &Path, filename: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    // Yalnız son bileşen kullanılır; çağıranın verdiği ad ayırıcı
    // içeriyorsa klasör dışına kaçılamaz.
    let base_name = Path::new(filename)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download")
        .to_string();
    let path = Path::new(&base_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download");
    let ext = path.extension().and_then(|e| e.to_str());
    for n in 0..10_000u32 {
        let candidate = if n == 0 {
            dir.join(&base_name)
        } else {
            match ext {
                Some(ext) => dir.join(format!("{stem} ({n}).{ext}")),
                None => dir.join(format!("{stem} ({n})")),
            }
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(_) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "uygun dosya adi bulunamadi",
    ))
}

/// Sahiplenilmiş (`claim_unique_file`) hedefe geçici dosyayı yayınlar.
///
/// Önce yer tutucunun üzerinden doğrudan `rename` denenir: bu
/// platformda/Windows'ta `rename` var olan boş hedefi değiştirir,
/// böylece yayınlama **tek atomik adım** olur, ara pencere kalmaz.
/// Hedef reddedilirse (bazı platformlar var olan hedefe rename'i
/// yasaklar) yer tutucu silinip rename bir kez yinelenir; bu yoldaki
/// sil→rename arası pencere iki ardışık çağrı arasındadır ve ad zaten
/// bize sahiplenildiğinden **başka bir Hydra yayıncısı** bu adı
/// alamaz — pencereyi kullanabilecek olan ancak dış bir süreçtir ve
/// o da ancak o mikrosaniyeler arasında aynı adı yaratırsa geçerlidir.
/// Başarısızlıkta `tmp` **yerinde kalır**: temizlik çağıranınındır
/// (hata yolunda parçalar korunur ilkesinin parçası).
pub fn publish_claimed_file(tmp: &Path, claimed: &Path) -> std::io::Result<PathBuf> {
    match std::fs::rename(tmp, claimed) {
        Ok(()) => Ok(claimed.to_path_buf()),
        Err(first) => {
            match std::fs::remove_file(claimed) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(first),
            }
            std::fs::rename(tmp, claimed)?;
            Ok(claimed.to_path_buf())
        }
    }
}

/// Hedef seçimi + yayınlamayı tek yerde toplar: istenen ad atomik
/// sahiplenilir, `tmp` oraya yayınlanır, dönen yol gerçek hedeftir
/// (ad doluysa "ad (1).ext" biçiminde olabilir). Yayın hatasında
/// sahiplenilen yer tutucu silinir; `tmp` çağıranda kalır.
pub fn publish_unique_file(dir: &Path, filename: &str, tmp: &Path) -> std::io::Result<PathBuf> {
    let claimed = claim_unique_file(dir, filename)?;
    match publish_claimed_file(tmp, &claimed) {
        Ok(published) => Ok(published),
        Err(err) => {
            let _ = std::fs::remove_file(&claimed);
            Err(err)
        }
    }
}

/// Content-Disposition'dan dosya adi cikarir. RFC 5987 (`filename*=UTF-8''..`)
/// oncegelir, sonra `filename="..."`, en son ciplak `filename=...`.
pub fn filename_from_disposition(value: &str) -> Option<String> {
    let mut plain: Option<String> = None;
    for part in value.split(';') {
        let part = part.trim();
        let lower = part.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("filename*=") {
            let original = &part[part.len() - rest.len()..];
            if let Some(decoded) = decode_ext_value(original) {
                return Some(decoded);
            }
        } else if let Some((_, rest)) = part.split_once('=') {
            if lower.starts_with("filename=") {
                let val = rest.trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() {
                    plain = Some(val.to_string());
                }
            }
        }
    }
    plain
}

/// `UTF-8''na%C3%AFve.txt` veya `iso-8859-1'fr'...` bicimini cozer.
fn decode_ext_value(value: &str) -> Option<String> {
    let value = value.trim().trim_matches('"');
    let mut pieces = value.splitn(3, '\'');
    let charset = pieces.next()?.to_ascii_lowercase();
    let _lang = pieces.next()?;
    let encoded = pieces.next()?;
    if !matches!(charset.as_str(), "utf-8" | "utf8" | "") {
        // Desteklenmeyen karakter setinde ham degeri kullan.
        return Some(encoded.to_string());
    }
    percent_encoding::percent_decode_str(encoded)
        .decode_utf8()
        .ok()
        .map(|s| s.to_string())
}

/// URL yolundan dosya adi tahmini (query yok sayilir).
pub fn filename_from_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let last = url.path_segments()?.rfind(|s| !s.is_empty())?;
    let decoded = percent_encoding::percent_decode_str(last)
        .decode_utf8()
        .ok()?;
    let name = decoded.trim();
    if name.is_empty() {
        None
    } else {
        Some(sanitize_filename(name))
    }
}

/// Uzantidan kaba MIME tahmini (UI ikonlari icin).
pub fn mime_from_filename(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "mkv" | "webm" | "mov" | "avi" => "video",
        "mp3" | "m4a" | "flac" | "wav" | "ogg" | "opus" => "audio",
        "pdf" => "pdf",
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" => "archive",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "avif" => "image",
        "exe" | "msi" | "dmg" | "pkg" => "app",
        "iso" | "img" => "disk",
        "txt" | "md" | "json" | "csv" | "log" => "text",
        _ => "file",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yasak_karakterler_temizlenir() {
        assert_eq!(
            sanitize_filename(r#"a<b>c:d"e/f\g|h?i*j"#),
            "a_b_c_d_e_f_g_h_i_j"
        );
        assert_eq!(sanitize_filename("  rapor.pdf  "), "rapor.pdf");
        assert_eq!(sanitize_filename("...."), "download");
        assert_eq!(sanitize_filename(""), "download");
        assert_eq!(sanitize_filename("a\u{0}b"), "a_b");
    }

    #[test]
    fn rezerve_adlar_korunur() {
        assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_filename("nul"), "_nul");
        assert_eq!(sanitize_filename("console.txt"), "console.txt");
    }

    #[test]
    fn uzun_ad_uzantiyi_korur() {
        let long = format!("{}.pdf", "a".repeat(400));
        let out = sanitize_filename(&long);
        assert!(out.ends_with(".pdf"));
        assert_eq!(out.chars().count(), 180);
    }

    #[test]
    fn disposition_cozumlenir() {
        assert_eq!(
            filename_from_disposition("attachment; filename=\"rapor 2024.pdf\""),
            Some("rapor 2024.pdf".into())
        );
        assert_eq!(
            filename_from_disposition("attachment; filename*=UTF-8''na%C3%AFve%20x.txt"),
            Some("naïve x.txt".into())
        );
        assert_eq!(
            filename_from_disposition("inline; filename=simple.bin"),
            Some("simple.bin".into())
        );
        assert_eq!(filename_from_disposition("attachment"), None);
    }

    #[test]
    fn url_den_ad_uretir() {
        assert_eq!(
            filename_from_url("https://x.com/a/b/rapor%20x.pdf?q=1").as_deref(),
            Some("rapor x.pdf")
        );
        assert_eq!(filename_from_url("https://x.com/"), None);
        assert_eq!(filename_from_url("not a url"), None);
    }

    #[test]
    fn mime_tahmini() {
        assert_eq!(mime_from_filename("a.MP4"), "video");
        assert_eq!(mime_from_filename("a.pdf"), "pdf");
        assert_eq!(mime_from_filename("a.unknown"), "file");
    }

    #[test]
    fn safe_component_yol_kacisini_engeller() {
        for bad in [
            "..",
            ".",
            "..\\..",
            "../etc",
            "C:",
            "C:\\Windows",
            "\\\\server\\share",
            "a\0b",
        ] {
            let out = safe_component(bad);
            assert!(
                !out.contains('/') && !out.contains('\\'),
                "{bad} -> {out} ayirici icermemeli"
            );
            assert!(
                !out.starts_with('.'),
                "{bad} -> {out} nokta ile baslamamali"
            );
            assert!(!out.is_empty(), "{bad} -> bos olmamali");
        }
        assert_eq!(safe_component(""), "download");
        assert_eq!(safe_component("   "), "download");
        // Uzun ad kirpilir.
        let long = "a".repeat(300);
        assert!(safe_component(&long).len() <= 120, "120 bayt siniri");
        // Gecerli ad korunur.
        assert_eq!(safe_component("Ubuntu 24.04 LTS"), "Ubuntu 24.04 LTS");
    }

    #[test]
    fn safe_component_utf8_sinirinda_kirpar() {
        // Cok baytli karakter 120 bayt sinirina denk gelirse bolunmemeli.
        let long = "ğ".repeat(100); // her biri 2 bayt
        let out = safe_component(&long);
        assert!(out.len() <= 120, "120 bayt siniri: {}", out.len());
        assert!(out.chars().all(|c| c == 'ğ'), "yarim karakter olmamali");
    }

    #[test]
    fn unique_folder_cakismayi_numaralar() {
        let dir = tempfile::tempdir().unwrap();
        // Olusturma ile secim tek adim: her cagri klasoru de yaratir.
        let first = create_unique_folder(dir.path(), "Dizi").unwrap();
        assert_eq!(first, dir.path().join("Dizi"));
        let second = create_unique_folder(dir.path(), "Dizi").unwrap();
        assert_eq!(second, dir.path().join("Dizi (2)"));
        assert_eq!(
            create_unique_folder(dir.path(), "Dizi").unwrap(),
            dir.path().join("Dizi (3)")
        );
        assert!(first.is_dir() && second.is_dir());
    }

    #[test]
    fn unique_folder_ust_klasoru_kurar() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("yok").join("boyle");
        let made = create_unique_folder(&nested, "Dizi").unwrap();
        assert_eq!(made, nested.join("Dizi"));
        assert!(made.is_dir());
    }

    #[test]
    fn cakisan_ad_numaralanir() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(unique_path(dir.path(), "a.txt"), dir.path().join("a.txt"));
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        assert_eq!(
            unique_path(dir.path(), "a.txt"),
            dir.path().join("a (1).txt")
        );
        std::fs::write(dir.path().join("a (1).txt"), b"x").unwrap();
        assert_eq!(
            unique_path(dir.path(), "a.txt"),
            dir.path().join("a (2).txt")
        );
    }

    /// Geçici ad kimliğe özgü: aynı hedef, iki sahip → iki ayrı tmp.
    #[test]
    fn tmp_adi_kimlige_ozgudur() {
        let target = Path::new("klasor/dosya.bin");
        let a = temp_path_for(target, "id-a");
        let b = temp_path_for(target, "id-b");
        assert_ne!(a, b, "ayni hedef icin iki sahip cakismamali");
        assert_eq!(
            a,
            Path::new("klasor/dosya.bin.id-a.hydra-tmp"),
            "eski .hydra-tmp bicimi korunur, kimlik araya girer"
        );
        assert!(b.to_string_lossy().ends_with(".hydra-tmp"));
        // Tehlikeli sahip karakterleri dosyada ayirici olamaz.
        let kotu = temp_path_for(target, "..\\kotu/ad");
        let name = kotu.file_name().unwrap().to_string_lossy().to_string();
        assert!(!name.contains('/') && !name.contains('\\'), "{name}");
        assert_eq!(temp_path_for(target, ""), temp_path_for(target, ".."));
    }

    /// Aynı istenen adla iki yayınlama: farklı hedefler, veri kaybı yok.
    #[test]
    fn ayni_adli_iki_yayinlama_cakismaz() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("cikti");
        let tmp1 = dir.path().join("t1.hydra-tmp");
        let tmp2 = dir.path().join("t2.hydra-tmp");
        std::fs::write(&tmp1, b"birinci").unwrap();
        std::fs::write(&tmp2, b"ikinci icerik").unwrap();

        let first = publish_unique_file(&out, "dosya.bin", &tmp1).unwrap();
        let second = publish_unique_file(&out, "dosya.bin", &tmp2).unwrap();

        assert_eq!(first, out.join("dosya.bin"));
        assert_eq!(second, out.join("dosya (1).bin"));
        assert_eq!(std::fs::read(&first).unwrap(), b"birinci");
        assert_eq!(std::fs::read(&second).unwrap(), b"ikinci icerik");
        assert!(!tmp1.exists() && !tmp2.exists(), "tmp'ler hedefe tasindi");
    }

    /// Eşzamanlı sahiplenme: yarışanların hiçbiri aynı adı alamaz ve
    /// hepsi yer tutucusunu gerçekten yaratmış olur.
    #[test]
    fn eszamanli_claim_ayni_adi_vermez() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("cikti");
        let claimed: Vec<PathBuf> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let out = out.clone();
                    scope.spawn(move || claim_unique_file(&out, "yaris.bin").unwrap())
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let mut sorted = claimed.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), claimed.len(), "herkes farkli ad almali");
        assert!(
            claimed.iter().all(|p| p.is_file()),
            "yer tutucular olusmali"
        );
        assert!(claimed.contains(&out.join("yaris.bin")));
    }

    /// Yayın hatasında yer tutucu temizlenir, tmp çağıranda kalır.
    #[test]
    fn yayin_hatasinda_yer_tutucu_temizlenir() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("cikti");
        let missing = dir.path().join("yok.hydra-tmp");
        // tmp yok: rename iki kez de basarisiz olur.
        assert!(publish_unique_file(&out, "dosya.bin", &missing).is_err());
        assert!(
            !out.join("dosya.bin").exists(),
            "basarisiz yayinlama bos hedef birakmamali"
        );
        assert!(!missing.exists());
    }
}
