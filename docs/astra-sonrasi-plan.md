# Astra 6.3 incelemesi sonrası plan (2026-12-15)

Kaynak: `openai/gpt-6.3-astra#high` uzman incelemesi (salt okunur). Kritik
iddialar orkestrator tarafından koddan doğrulandı (2026-12-15).

Hükümler: UI/UX **WARN**, Performans **WARN**, Sistem **FAIL**, Güvenlik **WARN**.
Tez: sonraki sürüm yeni özellik değil; veri bütünlüğü, kullanıcı tercihinin
gerçekten uygulanması ve istemciler arası tutarlılık.

## Doğrulanan kritik bulgular

| ID | Bulgu | Kanıt |
|---|---|---|
| A1 | Torrent yeniden açılışta dosya seçimi kayboluyor (`files: None`) | `manager.rs:2011`, seçim kayda yazılıyor `torrent.rs:286-314` |
| A2 | İptal/başarısız torrent yeniden açılışta motora geri ekleniyor; `torrent_enabled` koşulu yok | `manager.rs` resume filtresi yalnız `Completed`'ı dışlar |
| A3 | Zamanlanmış torrent başlamıyor: motor kaydı `Paused` yapıyor, ticker yalnız `Queued` terfi ettiriyor | `torrent.rs:300-304` (Faz 2 düzeltmesinin eksiği) |
| U1 | Mobil canlı liste bozuk: sunucu `event: downloads` yayıyor, istemci yalnız `onmessage` dinliyor | `web.rs:232`, `webapp/app.js:827` |
| G1 | Telefonun yerel token alanı sunucu `webToken` ayarını da yazıyor | `webapp/app.js:1716-1717` |
| P1 | Global hız limiti iki kez bölünüyor (effective = toplam/aktif + tek çizelge) | `engine/mod.rs:81-105`, test `120-121` |
| A5 | Segment yolunda ETag yok, dönen Content-Range doğrulanmıyor | `engine/http.rs` (etag eşleşmesi yok) |
| U6 | İndirme-başı seçenekler DOM'da kalıp sonraki indirmeye taşınıyor (karar noktası) | `addbar.ts` (tasarım gereği korunuyordu) |
| G2 | API.md çerez "yalnız bellekte" diyor ama diskte kalıcı (Faz 2-2 kararı) | `docs/API.md:88-90` vs `model.rs` |

Doğrulanmamış/ölçüm isteyenler: P1'in gerçek throughput etkisi, A6 işçi
yarışı sıklığı, P4/P5 bellek baskısı, A11 CI tarayıcı kapsamı.

## Faz A — v1.1.2 Güvenilirlik ve kullanıcı iradesi

- Torrent yaşam döngüsü durum geçiş tablosu (saf fonksiyon + testler):
  açılışta hangi durumlar motora bağlanır/çalışır (A1/A2), zamanlama
  kaydının Queued kalması (A3), iptal asla kendiliğinden başlamaz.
- Mobil: SSE dinleyici düzeltmesi (U1), torrent inceleme kilidi (U2),
  yerel token/sunucu ayarı ayrımı (G1), bağımsız bağlantı ekranı (U12).
- HTTP bütünlüğü: devam ofseti disk boyuyla (A4), Content-Range doğrulama
  + güçlü ETag saklama/koşullu Range (A5), aynı hedef yayınlama atomikliği (G9).
- İşçi yaşam döngüsü nesli (A6); pano tercihi anında uygulama (G10);
  başarı sonrası seçenek sıfırlama kararı (U6).
- Her düzeltmeyle regression testi; eski `downloads.json` uyumu özellikle.

## Faz B — v1.2.0 Performans ve istemci tutarlılığı

- Hız bütçesi tek doğru kaynak (P1/P7); ölçüm: 4 indirmede toplam hız ±%10.
- Snapshot yayın optimizasyonu: sürüm + paylaşılan sanitize + tek
  serileştirme; tam `Download[]` sözleşmesi korunur (P2/P3).
- Sanal liste önbelleği + ikili arama (P4); DASH bellek bütçesi (P5);
  açılış zincirini kısaltma (P6).
- İstemci tutarlılığı: format sözleşmesi web/eklenti (U3), ayarlar ezme
  koruması (U5), sayaçlar (U7), detay parça hesabı (U8), a11y etiketleri
  (U9), mobil dosya listesi odağa saygılı (U10), dinamik i18n (U11).
- Hata görünürlüğü (A7), kilit dışı motor çağrıları (A8), toplu temizlik
  tek prosedür (A9), canlı HLS devamı (A10), gate'e gerçek protokol
  entegrasyonu (A11).

## Faz C — v1.3.0 Güvenli dağıtım ve genişletilebilirlik

- Oturum sırları + güvenli yedek (G2/G3); daraltılmış eklenti köprüsü ve
  LAN eşleştirme (G4/G5); yt-dlp bütünlük doğrulaması (G6); korumalı
  imzalama ortamı + anahtar rotasyon belgesi (G7); muafiyet/sürüm
  hijyeni (G8); paket boyutu bütçesi (P8).
- Kaynak yetenek modeli + platform adaptörleri (A12); Linux/macOS önce
  derleme/smoke matrisi.

## Karar noktaları (kullanıcı)

1. U6: seçenekler her indirmede sıfırlansın mı, yoksa "kalıcı yap" tercihi mi?
2. G2: çerez kalıcılığı belgeye uydurulup öyle mi kalacak, OS keychain'e mi?
3. Faz sırası: A (önerilen) → B → C onayı.

_Kararlar (2026-12-15): U6 = her seferinde sıfırla, kalıcılık opsiyonel
anahtar. Faz sırası onaylandı. G2 = belge gerçeğe çekildi + Completed'da
temizlik (bkz. C1)._

## Boyut baz çizgisi (P8, 2026-12-15 ölçümü)

| Artefakt | Boyut |
|---|---|
| `hydra-dl.exe` (release, LTO+strip) | 14,49 MB |
| NSIS kurulum (v1.1.0, yerel derleme) | 4,81 MB |
| NSIS geçmişi | 0.3.7: 4,50 → 0.8.1: 4,74 → 1.0.0: 4,78 → 1.1.0: 4,81 MB |

Trend yavaş şişme (~%7, on sürüm); daraltma adayı bağımlılıklar
(librqbit/P2P zinciri, tokio full, aws-lc-rs+ring birlikteliği, TLS).
Öncelik düşük; her sürümde NSIS boyutunun 5,2 MB'ı aşmaması izlenecek
eşik olarak önerilir. Haftalık audit: `.github/workflows/audit.yml`.
