# Güvenlik Politikası — Hydra DL

Hydra DL bir **indirme yöneticisidir**: yerel makinede çalışır, kullanıcının dosya
sistemine yazar ve **LAN'a açılan** bir HTTP sunucusu çalıştırır. Bu yüzden tehdit modeli
sıradan bir masaüstü uygulamasından daha geniştir: aynı ağdaki herkes ve ziyaret ettiğin
her web sayfası potansiyel saldırgandır.

## Desteklenen sürümler

Yalnız **en son sürüm** güvenlik düzeltmesi alır (`main` dalı + son NSIS paketi).

## Açık bildirimi

- **Hassas açıklar için herkese açık issue açma.** GitHub'ın
  [özel güvenlik bildirimi](https://github.com/TitanLion72/hydra-dl/security/advisories/new)
  akışını kullan (Security → Report a vulnerability).
- 72 saat içinde ilk yanıt hedeflenir.
- Hangi sürüm, hangi işletim sistemi, tekrar üretme adımları ve mümkünse en küçük
  yeniden üretim (komut/URL) ekle. Kullanıcı verisi/`.env`/token gönderme.

## Tehdit modeli (kısa)

| Varlık | Korunacak şey |
|---|---|
| Yerel dosya sistemi | Web sunucusu üzerinden kök klasör dışına **hiçbir** okuma olmamalı |
| İndirme hedefleri | Yol/`.part` yazımı kök klasör dışına çıkmamalı, `..` kabul edilmemeli |
| Ağ (LAN) | Web API'si varsayılan olarak token ister; token yoksa arayüz uyarır |
| Tarayıcı | Rastgele bir web sayfası `localhost` API'sini çağıramaz (Origin kontrolü) |
| Torrent | Kullanıcı onayı olmadan dışa açık dosya paylaşımı yok, DHT ayarları belgelenmiş |
| Güncelleme | Kurulum paketleri yalnız depodaki imzalı/derlenmiş çıktılardan |

**Kapsam dışı:** DRM kırma, ödeme duvarı/reklam atlatma. Bunlar ürünün "yapılmayacaklar"
listesindedir ve güvenlik açığı olarak kabul edilmez.

## Değişmez güvenlik kuralları (kod)

Bu kurallar `AGENTS.md`'de bağlayıcıdır; ihlal eden PR birleştirilmez.

1. **Varsayılan reddet.** Yeni bir HTTP yolu eklendiğinde **otomatik olarak token
   korumasına girer**. Serbest bırakma yalnız `needs_token()` içinde açıkça yapılır
   (`/health` + gerçek statik dosyalar). "İzinli prefix listesi" yaklaşımı yasak — bir kez
   `/torrent/files` ve `/notify/test` bu yüzden korumasız kaldı.
2. **Kullanıcı girdisiyle dosya yolu kurmak yasak.** Her yerde `resolve_static_path`
   benzeri bir doğrulama kullanılmalı: `..`, `\`, sürücü öneki (`C:`), UNC (`\\host`),
   kök bileşeni reddedilir; `canonicalize` sonrası sonuç kökün altında olmalı.
   `Path::join` tek başına **yetmez** (Windows'ta mutlak yolu ezer).
3. **Origin kontrolü.** Tarayıcıdan gelen isteklerde `Origin` beyaz listeye göre
   denetlenir: aynı köken + tarayıcı eklentisi şemaları. `null`/`data:`/`file:` reddedilir.
   **İki sunucu da** (`127.0.0.1:6712` yakalama + `0.0.0.0:6790` web) `with_origin_guard`
   kullanır — yakalama sunucusu token'sız olduğu için asıl CSRF riski oradaydı.
   Aynı köken tek başına yetmez: DNS rebinding'de saldırganın alan adı `127.0.0.1`'e
   çözülürse `Origin == Host` olabilir. Bu yüzden Host ayrıca allowlist'tendir
   (`host_allowed`): `localhost`, loopback/private/link-local IP, `.local` ad veya
   `lan_addresses()` ile birebir eşleşen adres; genel ad reddedilir.
4. **Token karşılaştırması sabit zamanlı** (`token_matches`): `==` erken çıkış yapıp
   yanıt süresinden doğru token'ın öneki sızdırılabiliyordu. Token yalnız `[A-Za-z0-9]`,
   en fazla 64 karakter; URL'de taşınabilir (QR) ama loglanmaz.
   **Başarısız denemeler hız sınırına tabidir** (`AuthLimiter`: 10 dakikada 20 hata →
   `429`). Doğru token gelince sayaç sıfırlanır, meşru istemci hiç etkilenmez.
5. **Sırlar repoya girmez.** `.env`, token, kişisel yol, ekran görüntüsü, `downloads.json`
   commit edilmez (`.gitignore` + CI kontrolü).
6. **Dış komut çağrıları argüman listesiyle** (`Command::arg`), kabuk yorumlamasıyla
   değil. Kullanıcı URL'i/başlığı asla kabuğa verilmez. Dosya adları
   `sanitize_filename` + `unique_path` ile normalize edilir.
7. **HTML'e kullanıcı verisi yazarken kaçış zorunlu.** `innerHTML` yalnız sabit şablonla;
   dış veri `textContent` veya `escapeHtml`/`escapeAttr` ile.
8. **Ayrıştırıcılar (bencode/HTML/JSON) sınırlı.** Boyut, özyineleme ve derinlik sınırı;
   panik yok, hata döner. Ağdan gelen her şey güvenilmezdir.
9. **Tauri komut yüzeyi dar.** Yeni komut eklerken argümanları doğrula; `deleteFile` gibi
   yıkıcı bayraklar varsayılan `false`.
10. **Bağımlılık hijyeni.** Yeni crate/npm paketi eklendiğinde gerekçe PR'da yazılır;
    `cargo audit` ve `npm audit` kırmızıysa düzeltme aynı PR'da gelir.
11. **TLS doğrulaması her zaman açık.** yt-dlp çağrılarında `--no-check-certificates`
    kullanılmaz (gerekçesiz eklenmişti, kaldırıldı); sertifika hatası görünür olur.
12. **Statik yanıt başlıkları.** Statik dosyalar `X-Content-Type-Options: nosniff`,
    `X-Frame-Options: DENY` ve CSP (`script-src 'self'`, inline betik yok) ile döner.

## Otomatik kontroller (CI)

| Kontrol | Ne yapar |
|---|---|
| `cargo test` | Yol çözümü, token kapsamı, Origin, ayrıştırıcı, segment planı testleri |
| `cargo clippy -- -D warnings` | Panik/unwrap riskleri, şüpheli dönüşümler |
| `cargo fmt --check` | Biçim (gözden kaçan karmaşayı azaltır) |
| `npm run build` (tsc) | Tip güvenliği |
| **CodeQL** (`.github/workflows/codeql.yml`) | `security-and-quality` sorguları, Rust + JS/TS |
| `cargo audit` | Bilinen CVE/RUSTSEC uyarıları |
| `npm audit --audit-level=high` | npm güvenlik açıkları |
| `node tools/security-check.mjs` | Repoda sır/kişisel yol taraması + yol koruma regresyonu |
Kırmızı kontrol **birleştirmeyi engeller**. "Sonra düzeltirim" yok.

## Güncelleme tedarik zinciri

Otomatik güncelleme, makinede **kod çalıştıran** bir kanal açar; kurallar pazarlıksız.

| Kural | Ayrıntı |
|---|---|
| **İmza önce** | Hiçbir ikili, `plugins.updater.pubkey` ile imzası doğrulanmadan çalıştırılmaz. Doğrulama `tauri-plugin-updater` içindedir; biz yalnız doğrulama sonrası kurulumu tetikleriz. |
| **Kullanıcı onayı** | Onaysız indirme/kurulum yok. Şerit çıkar, kullanıcı "Güncelle" demeden hiçbir şey olmaz. |
| **Özel anahtar repoda değil** | Anahtar dosyası repoya girmez. İki kontrollü kopya vardır (ayrıntı: **Anahtar operasyonu** aşağıda): yerelde `%USERPROFILE%\.tauri\hydra-dl-updater.key` (parola korumalı) ve GitHub'ın `release` **environment** secret'ı. İmzalama CI'da `release.yml` ile yapılır; imza anahtarı yalnız o ortama bağlı job'da okunur, başka workflow'a (PR CI vb.) açık değildir. |
| **Yedek zorunlu** | Anahtarın şifreli çevrimdışı yedeği şarttır (aşağıdaki operasyon). Anahtar kaybolursa eski istemciler yeni imzayı doğrulayamaz; o sürüm elle dağıtılır ve zincir kopar — kurtarma adımları aşağıda. |
| **Sürümler sabit** | `tauri-plugin-updater` tam sürümle çakılır (`"2"` gibi gevşek aralık yok); `cargo audit` kapsamındadır. |
| **Endpoint HTTPS** | `github.com` releases; manifest (`latest.json`) imza taşır. |

**Geri alma (rollback):** bozuk sürüm yayınlandıysa release'i **draft**'a çek (updater 404
görür, kimse indirmez) ya da düzeltilmiş sürümü **daha yüksek** numarayla yayınla —
updater yalnız yukarı gider. Kullanıcı tarafında ayarlar `downloads.json`'da olduğu için
önceki NSIS elle kurulabilir.

## Anahtar operasyonu (güncelleme imza anahtarı)

Özel anahtar **repoya ve `.env`'e girmez**; yaşadığı iki kontrollü yer vardır:

| Kopya | Yer | Kural |
|---|---|---|
| Yerel (yedek akışı) | `%USERPROFILE%\.tauri\hydra-dl-updater.key` (+ `.pub`), parola korumalı | `node tools/release.mjs <sürüm>` yerel akışı bu dosyayı okur. Şifreli çevrimdışı yedek (parola yöneticisi / şifreli disk) zorunlu; yedeğin kendisi ayrıca belgelenir, anahtar değeri bu repoya yazılmaz. |
| CI (yayın akışı) | GitHub **environment secret**'ları, yalnız `release` ortamı: `TAURI_SIGNING_PRIVATE_KEY` (anahtar dosyasının içeriği), `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, `TAURI_SIGNING_PUBLIC_KEY` (`.pub` içeriği; public, risksiz) | `release.yml` zincirine `environment: release` ile bağlıdır: imzalama adımı yalnız bu ortamda çalışır. Ortamın koruma kuralları (gerekli onaycılar, izinli dallar) repo ayarlarından yönetilir — workflow dosyası ortamı **bağlar**, kurallarını tanımlamaz. PR/CI workflow'ları bu secret'lara erişemez. Ortam yoksa job başlamaz (secret'lar sessizce boş akmaz). |

**Kurtarma / rotasyon (anahtar kaybolursa veya sızma şüphesi varsa):**

1. Yeni anahtar üret (yerelde): `npm.cmd run tauri signer generate`.
2. Ortam secret'larını güncelle: `release` environment'ındaki üç
   `TAURI_SIGNING_*` değerini yeni anahtarın içeriği/parolası/`.pub`'i ile değiştir.
3. Yeni **public** anahtarı yayın zincirine işle: `plugins.updater.pubkey`
   (`src-tauri/tauri.conf.json`) yeni `.pub` değeriyle güncellenir —
   `release.mjs` derleme sırasında bunu yazar/onaylar; değerin kaynağı
   ortamdaki `TAURI_SIGNING_PUBLIC_KEY`'dir. Eski pubkey değeri repoda
   tarih olarak kalır, yeni değerle karıştırma.
4. Yeni anahtarla **daha yüksek sürümü** yayınla (updater yalnız yukarı
   gider). Eski anahtarla imzalanmış sürümler eski istemcilerde
   doğrulanmaya devam eder; yeni sürümden itibaren zincir yeni anahtara geçer.
5. Eski anahtarı her iki kopyadan da geri alınamaz biçimde sil; şifreli
   çevrimdışı yedeği de yenisiyle değiştir. Sızma şüphesinde eskiyle
   imzalanmış **yayınlanmamış** artefaktları geçersiz say.
6. Bu bölümü ve `AGENTS.md`'deki güncelleme değişmezini güncel tut
   (anahtarın *nerede* yaşadığı bu belgede; değeri asla).

**Not:** `AGENTS.md` değişmezi 15 hâlâ "özel anahtar CI'ya girmez"
diyor; gerçek durum yukarıdaki tablodur (yalnız `release` ortamı).
Belge-kod uyumu için o satırın da bu bölüme hizalanması gerekir
(bu turda kapsam dışı).

## Kod imzalama (opsiyonel, sertifika gerekir)

Kurulum paketi kodla imzalanabilir; SmartScreen uyarısını azaltır. Sertifika **yoksa
derleme aynen çalışır** (imzasız). `bundle.windows.signCommand` → `tools/nsis-sign.mjs`.

```powershell
node tools/nsis-sign.mjs --check     # hazir mi? (sertifika + signtool)
```

| Değişken | Anlamı |
|---|---|
| `HYDRA_SIGN_PFX` / `HYDRA_SIGN_PFX_PASS` | `.pfx` dosyası ve parolası |
| `HYDRA_SIGN_THUMBPRINT` | Sertifika deposundaki sertifikanın parmak izi (40 hex) |
| `HYDRA_SIGN_TIMESTAMP` | Zaman damgası sunucusu (varsayılan DigiCert) |

Kurallar: parola komut satırına yazılmaz (ortam değişkeni), sertifika repoya girmez,
imza başarısızsa **derleme başarısız olur** (sessizce imzasız paket üretilmez).

**Sessiz başarısız kurulum:** kurulum tamamlanmazsa sonraki açılışta kırmızı şerit
"güncelleme tamamlanmadı" gösterir; işaret `localStorage`'da tutulur, başarılı yükseltmede
temizlenir.

## CodeQL bulguları — kabul edilen riskler

CodeQL `security-and-quality` ile taranıyor. Aşağıdaki bulgular **tasarım gereği** kabul
edilir; gizlenmez, gerekçesi burada durur. Kural: yeni bir `error` seviye bulgu ya düzeltilir
ya buraya **gerekçesiyle** yazılır (aksi halde CodeQL yeşil sayılmaz).

| Kural | Yer | Neden kabul |
|---|---|---|
| `rust/request-forgery` (SSRF) | `engine/http.rs`, `extract.rs`, `torrent.rs` | Ürünün tanımı **kullanıcının verdiği URL'i indirmek**. SSRF'i engellemek (özel IP/loopback yasağı) LAN'daki NAS'tan indirmeyi de kırardı. Risk, web API'sine erişebilen kişiyle sınırlı: token zorunlu, Origin korumalı. |
| `rust/path-injection` | `manager.rs` (`download_dir`) | Kullanıcı indirme klasörünü **seçebilmeli** (IDM'de de böyle). Dosya adları `sanitize_filename` + `unique_path` ile üretilir; var olan dosyanın üstüne yazılmaz. |
| `js/xss`, `js/client-side-unvalidated-url-redirection` | `extension/panel.js` | Sayfadan gelen `probe` verisi şema doğrulamasından geçiyor (`safeMediaUrl` + atama noktasında `new URL` protokol kontrolü, yalnız `http:`/`https:`). |

Düzeltilenler (artık burada değil): `rust/command-line-injection` (`yt-dlp`'ye `--` ayırıcı +
`safe_format`), `rust/path-injection` yerel `.torrent` okuması (bencode + 32 MB sınırı).

## Bilinen sınırlar (kabul edilmiş risk)

- Web sunucusu LAN'a açılabilir; **token boşsa ağdaki herkes erişir**. Bu bilinçli bir
  kolaylık tercihidir; ayarların web bölümünde web açık + token boşken koşullu kırmızı
  uyarı gösterilir ve varsayılan olarak web sunucusu **kapalıdır**.
- Token URL sorgusunda taşınabilir (QR ile eşleştirme); bu yüzden **HTTPS açık** olması
  önerilir: ayarlardan açılınca token trafiği şifrelenir.
- **HTTPS kendinden imzalıdır** (`src-tauri/src/tls.rs`): trafik şifrelenir ama sertifika
  bir otoriteye imzalatılmadığı için tarayıcı "güvenli değil" uyarısı verir. Aynı ağdaki
  biri sertifikayı taklit edebilir (MITM) — bu yüzden HTTPS, token'ın düz metin
  okunmasını engeller, uçtan uca kimlik doğrulaması sağlamaz. Özel anahtar
  `<app_data>/tls/key.pem` altında, yalnız kullanıcı hesabı erişebilir; repoya girmez.
- Yakalama sunucusu (`127.0.0.1:6712`) **HTTP kalır**: yalnız loopback'e bağlanır, ağa
  çıkmaz; eklenti oraya `127.0.0.1` üzerinden erişir.
- **Eklenti kimliği pinlenemez (bilinen sınırlama).** Manifest'te `key` yoktur; Chrome
  unpacked eklenti kimliği kurulum yolundan türediği için makineden makineye değişir,
  Firefox `moz-extension://` kökeni de kurulum/profil başına üretilir. Bu yüzden Origin
  kontrolü eklenti şemasını (`chrome-extension://` vb.) kimlik ayırt etmeden kabul eder.
  Risk azaltımı: yakalama sunucusu yalnız loopback'te dinler ve eklentinin
  gerçekten kullandığı dört yol dışında hiçbirini sunmaz (`capture_router`:
  `GET /health`, `POST /probe`, `GET+POST /add`, `GET /settings` — G4
  envanteri `extension/shared.js` üzerinden; indirme yönetimi, ayar yazma,
  torrent/yt-dlp ve statik yollar yalnız token korumalı web sunucusunda).
- Torrent motoru DHT'ye katılır (P2P doğası gereği). Kullanıcı ayarlardan kapatabilir.
