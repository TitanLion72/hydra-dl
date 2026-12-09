# Tasarım danışması — Codex CLI (2026-12-09)

`codex exec -s read-only` ile yapıldı; hiçbir dosyaya dokunmadı, yalnız okudu ve
ekran görüntüsünü gördü. Sorular: renk yönü, kart düzeni, ekleme çubuğu, tipografi,
satır bilgi mimarisi, ilk üç hamle.

## Anahtar cümle

> Renk yönü doğru. Ekran hâlâ biraz şablon gibi görünüyor ve bunun sebebi palet değil,
> **kart düzeni**. Beş indirme, aynı yuvarlatılmış çerçeve, gradyan ve renkli ikon
> kutusuyla beş ayrı panel gibi duruyor.

Yani neon→nötr geçişi doğru ama **karakter satır düzeninden gelecek**, renkten değil.

## Benim kaçırdığım gerçek hata: kontrast testi delik

`--muted-2` (#6b7a8d), düz panel `#161e28` üzerinde **3.83:1** — AA'nın altında.
Benim harness testim yalnız `--bg` zeminine karşı ölçüyor ve `--muted-2` ile URL yer
tutucusunu **kapsamıyor**. Yani test "PASS" derken en küçük yazılar okunaksız.

Düzeltme: boyut/kalan süre/yer tutucu `--muted` seviyesine çekilsin; test her metni
**oturduğu yüzeyle** eşleştirsin (panel, bg ve bg-soft için ayrı ayrı).

## Ekleme çubuğu (7 kontrol fazla)

| Kontrol | Öneri |
|---|---|
| URL + `Yapıştır` | URL kalan genişliği alsın; `Yapıştır` alanın **içinde**, kendi çerçevesi olmayan metin düğmesi |
| `Ekle` + `İncele` | `Ekle` tek dolgulu ve Enter eylemi; `İncele` yanında düşük vurgulu ama yazılı kalsın (kalite seçimi ürünün parçası) |
| `Otomatik` + `Nereye` | **`Seçenekler` altında topla.** Özel klasör seçilince `Klasör · ikinci-klasor` gibi kısa gösterge görünür kalsın |
| `Toplu` | Aynı menüde `Toplu içe aktar` |

Çubuk ~49 px → **40 px**. Filtrelerin dış kapsülü ve sayaç dolguları kalksın; aktif
filtre için altta **2 px indigo çizgi** yeterli.

## İndirme satırı — okuma sırası

`dosya adı → ne kadar indi → şimdi ne oluyor` (şu an her şey aynı tonda yan yana).

- **Sol:** 42 px renkli karo yerine 24–28 px nötr alan, 18 px simge. Türü **simgenin
  biçimi** anlatsın; rengi indirme durumuna sakla.
- **Orta:** 1. satır dosya adı, 2. satır `256 / 700 MB · %37`. Tamamlananda `700 MB` +
  sakin `Tamamlandı`. **Tam dolu yeşil çizgi ekranın en uzun renkli öğesi olmasın.**
- **Sağ:** sabit genişlikte sağa hizalı: üstte `5,0 MB/s`, altında `1 dk kaldı`.
  Bilinmeyen kalan süre için tahmin gösterme. Retry'de hızın yerini
  `Yeniden deneniyor · 4 sn` alsın.
- **Detay:** kaynak, bağlantı sayısı, peer, oran, tam hata metni → **sağ panelde**.
- **Eylemler:** yan yana iki `×` kötü (biri iptal, biri listeden çıkar). İkincisi
  detay panelinde yazılı eylem olsun.

## Tipografi

Windows için **Segoe UI Variable Text öncelikli** (CSS'te şu an Inter önde), 14/20.

| Öğe | Ölçü |
|---|---|
| Dosya adı | 14/20, **600** (satırdaki tek semibold) |
| Hız | 13/18, 500 |
| Boyut, kalan süre | 12/16, 400 |

`13.6px/550` ve `10.5px` rozet gibi ara değerler yerine bu üç ölçü yeterli.

## Boş durumlar

Zıplayan üç nokta + segment açıklaması yerine, listeye yakın:
- ilk açılış: **"Henüz indirme yok"** + tek satır **"Bir bağlantı yapıştırıp Ekle'ye bas."**
- aramada: **"Eşleşen indirme yok"** + `Aramayı temizle`
- boş filtrede: filtreye özgü cümle (**"Bekleyen indirme yok"**)

## İlk üç CSS hamlesi (sıralı)

1. **Satırları düzleştir.** `.row` düz yüzey + tek 1 px alt ayırıcı, nötr ikon,
   ~68–72 px yükseklik. *Kart görünümünü en hızlı kıran değişiklik.*
   ⚠️ Satır yüksekliği `src/virtual.ts` `DEFAULT_ROW_HEIGHT` (79) ve `ROW_GAP` (8) ile
   bağlı — ikisi birlikte değişmeli.
2. **Veriyi okunur ve sabit kıl.** Ad 600, yardımcı metin 12/16, hız sabit sağ hiza,
   tabular rakam. Göz her satırda aynı yerde aynı bilgiyi bulsun.
3. **İkinci çerçeveleri sil.** `Yapıştır` iç çerçevesi, filtre dış kapsülü, sayaç
   dolguları.

## Yayın öncesi kontrol

`@media (max-width: 900px)` dört satır öğesine üç grid kolonu veriyor; sağ blok ikinci
satıra düşebilir. Dar pencere + **detay paneli açıkken**, uzun dosya adı ve retry
mesajıyla denenmeli. 1366 px görüntü bunu kapsamıyor.
