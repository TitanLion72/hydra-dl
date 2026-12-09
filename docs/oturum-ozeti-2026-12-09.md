# Oturum özeti — 2026-12-09

> Sabah okumak için. Detay: `HANDOFF.md`, `PLAN.md`,
> `docs/superpowers/specs/2026-12-08-hardening-ui-design.md`,
> `docs/superpowers/plans/2026-12-09-hardening-ui-plan.md`.

## Tek cümle

**v0.9.0 hazır ve commit'li** (torrent'ler kendi klasörüne iniyor, "Nereye" klasör
seçimi, erişilebilir modallar); **v1.0.0** (görünüm + `main.ts` modülerleştirme) başladı.
Yayın yapılmadı — sende (anahtar parolası + elle onay).

## Ne bitti (v0.9.0)

| Görev | Sonuç | Commit |
|---|---|---|
| 1 | `safe_component` + atomik klasör ayırma (yol kaçışı engelli) | `664480e` |
| 2 | `.torrent` adı **yerel bencode**'dan, ağ turu yok | `4cc4508` |
| 3 | Her torrent kendi alt klasöründe, **kayıt anında** sabitlenir | `f13eac5` |
| 4 | Ekleme çubuğunda "Nereye" + `#probe-dir` artık gerçekten gönderiliyor | `c04d0be` |
| 5 | İnceleme/toplu = erişilebilir modal (odak tuzağı, `Esc`, odak dönüşü, `inert`) | `388ce99` |
| 6 | Tüm kapılar + v0.9.0 sürüm + belgeler | `34e7df1` |

**Kapı durumu:** `cargo test` **205 passed** · clippy `-D warnings` · `fmt --check` ·
`npm run build` · ui-harness · web-ui-check · i18n 25 · links 27 · virtual 28 · schedule 24 ·
updater 17 · eklenti 30 · security — **hepsi PASS**.

## Bu oturumda bulunan ve düzeltilen GERÇEK hatalar

Bunlar benim yakaladığım, subagent'ların "DONE" dediği ama aslında bozuk olan şeyler:

1. **Alt klasör yarışı (veri kaybı).** `unique_folder` yalnız "klasör var mı" diye
   bakıyordu; klasörü librqbit sonradan oluşturuyordu. Aynı adlı iki torrent arka arkaya
   eklenince **ikisi de aynı klasörü alıyordu** → birini silmek diğerinin dosyalarını
   götürürdü. Çözüm: `create_unique_folder` / `claim_torrent_dir` (seçim + `create_dir`
   tek adım). Gerçek `.torrent` dosyasıyla kanıtlandı. `e61755e`
2. **Kök klasör silinebiliyordu (veri kaybı).** Eski (düz) torrent kayıtlarının `dir`'i
   indirme kökünün kendisiydi; "dosyalarıyla sil" boş bir kök klasörü kaldırabiliyordu.
   Artık kök asla `remove_dir` edilmiyor. 2 test. `cd64492`
3. **Kayıt yalan söylüyordu.** Aynı torrent ikinci kez eklenince librqbit eski klasörde
   devam ediyor, kayıt ise `(2)` gösteriyordu. Artık motorun gerçek klasörüne hizalanıyor.
   `cd64492`
4. **`#probe-dir` yalan söylüyordu.** İnceleme paneli klasörü gösteriyor ama `api.add`'e
   göndermiyordu — kullanıcı klasörü görüp varsayılana indiriyordu. `c04d0be`

## Bilinen sınır (belgelendi, kapatılmadı)

Aynı torrent **iki kez** eklenirse iki kayıt tek motor oturumunu paylaşır; birini
"dosyalarıyla sil" diğerini de etkileyebilir. Bu **değişiklikten önce de vardı** (o zaman
daha kötüydü). Doğru çözüm ikinci eklemeyi reddetmek → v1.0 sonrası. `PLAN.md` +
`README.md`'de yazılı.

## Yapılmayan / sende olan

- **Canlı GUI testi yapılmadı** (bilinçli): `tauri dev` senin gerçek `downloads.json`'ına
  ve yarım torrent'lerine dokunur. Yerine gerçek `.torrent` fikstürüyle fonksiyon düzeyinde
  doğrulandı. İstersen kendin koş: uygulamayı aç, bir `.torrent` ekle →
  `Downloads/<ad>/` altında dosyalar; aynısını tekrar ekle → `<ad> (2)/`.
- **v0.9.0 yayınlanmadı.** `node tools/release.mjs 0.9.0` (anahtar parolası sorulur).
## Sıradaki (v1.0.0)

**Bitti:** tema (nötr + tek indigo vurgu + AA kontrast), kuyruk düzeni (kart → düz satır),
ekleme çubuğu 7 → 4 kontrol, sağ detay paneli (`#files-sheet` kaldırıldı), erişilebilirlik
taraması (klavye + `:focus-visible` + `prefers-reduced-motion` + canlı bölge), yeni ikon/logo.

**Kalan:** `main.ts` modül bölünmesi — `src/ui/dom.ts` + `format.ts` çıktı; liste, inceleme
ve ayarlar blokları henüz taşınmadı (`main.ts` ~2370 satır).

## Codex danışması (nasıl kullanıldı)

```powershell
# Tasarim danismasi (salt okunur, dosyaya dokunmaz):
Get-Content <prompt.md> -Raw | codex exec -s read-only -i <ekran-goruntusu.png> -
# Gorsel uretimi:
Get-Content <prompt.md> -Raw | codex exec -s workspace-write --enable image_generation -
```

Sonuç: `docs/design-consult-codex.md`.

## Nasıl devam edilir

```powershell
cd <proje>\hydra-dl
git log --oneline -8          # bu oturumun commit'leri
git status --short            # temiz olmalı
cargo test --manifest-path src-tauri\Cargo.toml
```

Ledger: `.superpowers/sdd/2026-12-09-hardening-ui-plan/progress.md`
