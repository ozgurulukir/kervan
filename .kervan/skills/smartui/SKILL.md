---

name: smartui
description: Render rich UI — dashboard, report, status board, chart, form, live panel, CSV/MD export — ONLY in the Kervan web gateway (127.0.0.1:8080). On CLI, Telegram, Feishu, WhatsApp use plain markdown.
---

# Kervan SmartUI — chat içinde zengin UI üretimi

## Ne zaman kullan (trigger)

- Kervan web gateway'de (127.0.0.1:8080) **rapor/dashboard/özet** sunarken: sweep
  sonuçları, PR durumları, issue arc'ları, maliyet/bütçe özetleri, sistem durumu,
  cron/job durumları.
- Cevap tablo + kart + durum karışımı olacaksa → YALNIZ Kervan web gateway'de düz markdown yerine `smartui` spec'i tercih et. CLI/Telegram/Feishu/WhatsApp'te plain markdown kullan; bu yüzeyler smartui render etmez.
- Kullanıcı buton/form ile yanıt verecekse → YALNIZ web gateway'de `actions` / `form`.
- Uzun anlatım gereken konularda KULLANMA — smartui kompakt veri sunumu içindir;
  anlatı için markdown daha iyi.

## Nasıl üretilir

Cevabın içinde ` ```smartui ` fence'i aç, içine **TEK geçerli JSON** yaz
(yorum yok, trailing comma yok):

````
```smartui
{ "children": [ { "type": "card", "title": "Başlık", "tone": "ok", "children": [
  { "type": "metrics", "items": [ { "label": "PR", "value": "3" } ] }
] } ] }
```
````

- Spec'ten ÖNCE 1-2 cümle bağlam ver; bir mesajda 1-2 spec yeter.
- JSON geçersizse: web gateway'de blok hata rozetli düz code block olarak kalır; web-dışı yüzeylerde (CLI/Telegram/Feishu/WhatsApp) blok tek satırlık fallback notuna dönüşür.
- `tone` / `state` değerleri case-insensitive.

## Bileşen kataloğu (17)

| type            | alanlar                                                                                                                                                                                                                                                                  |
| --------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `heading`       | `{text, level?}` — `level` 1–6; aralık dışı seviye düz başlık olur                                                                                                                                                                                                       |
| `text`          | `{text}`                                                                                                                                                                                                                                                                 |
| `card`          | `{title?, tone?, children[]}` — `tone`: ok / warn / error / info / accent (yok ya da geçersiz → nötr)                                                                                                                                                                    |
| `metrics`       | `{items:[{label, value, delta?, tone?}]}` — `delta` "-x" ise kırmızı                                                                                                                                                                                                     |
| `table`         | `{columns:[{label, width?, align?}], rows, export?, exportFormats?}` — hücre: skaler ya da `{text, tone?}`; `width` sayıysa %, string'se CSS değeri                                                                                                                      |
| `status`        | `{items:[{label, state: ok\|warn\|error\|info\|running, detail?}]}`                                                                                                                                                                                                      |
| `alert`         | `{tone?, title?, text}` — `tone` yoksa `info`                                                                                                                                                                                                                            |
| `progress`      | `{label, value, max?, tone?}`                                                                                                                                                                                                                                            |
| `list`          | `{items:[string\|{text, href?, detail?}], ordered?}`                                                                                                                                                                                                                     |
| `links`         | `{items:[{label, href}]}` — href SADECE http(s)                                                                                                                                                                                                                          |
| `actions`       | `{items:[{label, prompt}]}` — tıklayınca `prompt` chat'e gönderilir                                                                                                                                                                                                      |
| `kv`            | `{items:[{k, v}]}`                                                                                                                                                                                                                                                       |
| `timeline`      | `{items:[{title, when?, detail?, tone?}]}`                                                                                                                                                                                                                               |
| `chart`         | `{title?, tone?, labels:[], values:[]}` — CSS bar chart + a11y özeti                                                                                                                                                                                                     |
| `form`          | `{name?, action?, title?, fields:[{name, label, type: text\|select\|checkbox, options?, value?, placeholder?}], submit?}`                                                                                                                                                |
| `activity-feed` | `{title?, emptyText?, searchable?, searchPlaceholder?, searchLabel?, kindLabel?, anyKindLabel?, reactions?}` — **feed'i kendi çeker** (`events/live.jsonl`, `tail` + rotation merge + 5s change-gated poll); `searchable:true` → metin/kind/tone filtre toolbar'ı (#317) |
| `telemetry`     | `{title?, emptyText?, export?, exportFormats?}` — event feed'den per-run token/cost görünümü (team rollup, mesh satırları, fixture grubu)                                                                                                                                |

Yetkili/derin referans: `docs/SMARTUI.md` (bileşen tablosu, export kolon modeli,
feed araması, güvenlik, maliyet rollup kuralları).

## Action / form round-trip (kaynaktan doğrulanmış)

- **`actions`**: tıklama `smartui:send` olayı yayar (`detail = prompt ?? label`);
  `app.js` köprüsü `inputEl.value`'ya yazıp `sendMessage()` çağırır — yani
  **otomatik gönderir**, yeni bir agent turu açar. Prompt'u kendi başına anlaşılır
  yaz ("son 24s özet" değil "Son 24 saatteki event'leri kind bazında özetle…").
- **`form`**: submit → WS `{action:"form", id, form:{form, action, values}}` →
  gateway `parseFormSubmission` (form ve action **boş olamaz**, values **obje**) →
  `[smartui:form] {"form":…,"action":…,"values":…}` prompt'u `submitMessage`'a
  gider (`formChannel.ts`). Inline ack fazları: `submitted` → `agent turn completed` / hata / timeout.
- **Alan tipleri:** `select` (`options` string veya `{value,label}`; `value`
  seçili başlangıç), `checkbox` (**değer boolean** gider; `value: true`
  ön-işaretler), diğer her şey `text` (`value`, `placeholder`). Buton etiketi
  `submit` (varsayılan "Submit").
- **BU MESAJI GÖRÜRSEN** (`[smartui:form] {…}`): `values`'ları yapılandırılmış
  girdi olarak işle (buton tıklaması = kullanıcı yanıtı), formu tekrar basma;
  `action` değeri işi adlandırır (kebab-case: `analyze-failures`,
  `confirm-cleanup`).

## Maliyet paneli kurarken — ÇİFT SAYIM TUZAĞI

Feed'de bir takım koşusu **iki kez** raporlanır: `agent: "team-rollup"` satırı
(`cost_usd` = çocukların toplamı, `agents_detail[]` içinde her çocuğun kendi
`cost_usd`/`tokens`) **ve** her çocuk için ayrı `task.completed` satırı (aynı
agent, aynı saniye, aynı maliyet). `task.completed` satırlarının `cost_usd`'unu
olduğu gibi toplarsan **2 katı** bulursun.

Doğru metod: ya yalnız `agent != "team-rollup"` satırlarını topla (her run bir
kez), ya da yalnız rollup'ları (`agents_detail` yetkili kaynak) — ama ikisini
birden asla. `telemetry` bileşeni bu kuralı kendisi uygular; ham satır toplayan
bir panel yazıyorsan kuralı sen uygulamalısın.

Doğrulama: rollup `cost_usd`'u zaten çocuklarının toplamıdır, yani iki doğru yol
**eşit** toplam verir. Eşit değillerse pencere bir takımı ortadan kesmiştir
(rollup bir dosyada, çocukları rotasyondaki `events/live.1.jsonl`'de) — iki
dosyayı birlikte oku. Ham `task.completed` toplamı bunun ~2 katı çıkar; bu
beklenen imzadır, feed'de bug olduğu anlamına gelmez.

**Fixture üçüncü kopya:** fixture dispatch her koşuyu tek-agent'lı bir takım
olarak çalıştırır (`fixture-<id>`, agent id = run id), yani aynı harcama
`fixture.run.end` + o agent'ın satırı + sarmalayıcı takım rollup'ı olarak 3 kez
düşer. Sarmalayıcı rollup **yeni koşularda artık yazılmıyor**
(`AgentTeam::without_rollup`), ama geçmiş satırlar 3 kopyayı taşır → maliyet panelin
`fixture.run.end` satırlarını ayrı grup yapıyorsa o run'ın diğer iki satırını
gruptan çıkar (run id'yi `reason`'dan parse et: `fixture '<id>' run <run_id>`);
`telemetry` bileşeni bunu kendisi yapar. Takım bazlı görünüm için `team_id` +
rollup `cost_usd`; agent bazlı için tekil satırlar. Doğrulama kuralı için
yukarıdaki "Doğrulama" paragrafına bak.

## LIVE BINDING (Level 3) — `spec.data`

Kök seviyede `data` bloğu: **takma ad → dosya yolu**. Server `fs.watch` ile
değişimi WS'ten push'lar, panel kendini yeniden basar.

```smartui
{ "data": { "live": { "path": "events/live.jsonl" } },
  "children": [ { "type": "kv", "items": [
    { "k": "rotasyon başındaki olay", "v": "{{live.0.ts}}" },
    { "k": "kind", "v": "{{live.0.kind}}" } ] } ] }
```

**Yol biçimi:** data root = `KERVAN_HOME` ve yol **root-relative** yazılır
(`events/live.jsonl`). `~` genişletmesi desteklenir ama daima operatörün gerçek
home'una açılır, sonra `KERVAN_HOME` köküne containment kontrolünden geçer —
state root taşınmışsa `~/.kervan/...` yolu reddedilir. Root-relative form her
zaman doğrudur.

**Şekil (kritik):** gateway `.jsonl` dosyasını **dizi** olarak verir (her satır
bir eleman, dosya sırası = eskiden yeniye). Yani `live[0]` **en eski** satırdır;
`{{live.0.kind}}`, `{{live.-1}}` DEĞİL. `spec.data` yalnızca `path` okur —
spec'ten `tail` verilemez, tüm dosya (cap 2 MiB) gelir; en yeni olayı göstermek
için `activity-feed` / `telemetry` kullan (onlar `tail` ile kendileri çeker).

**Kritik kısıt (allowlist):** okunabilir dosyalar **numaralandırılmıştır** —
yalnızca:

- `events/live.jsonl` (fleet event feed, activity feed + telemetry panelleri)
- `events/live.1.jsonl` (tek kademeli rotation kardeşi)

Başka her şey reddedilir — özellikle `config.json`, `memory.jsonl`, `sessions/`,
loglar, `workspace/`, `skills/`, mesh kimlik/peer state. Kural: kök-dışı `..`
yolu, symlink ve 2 MiB üstü dosya da fail-closed; state root çözülemezse
(rootless) istek reddedilir.

- **Canlı panel istiyorsan ÖNCE veriyi yaz**: agent kendi JSON dosyasını bind
  edemez (allowlist'te yok). Yapılabilir olan: olay üretmek (task/team/cron
  çalıştırmak) → `events/live.jsonl`'e düşer → `telemetry` / `status` paneli onu
  canlı gösterir.
- Söz dizimi: `{{live.a.b}}` skaler interpolasyon, `$ref` yapı bağlama
  (`{"$ref":"live.a.rows"}`, `$default` verilebilir), `{% expr %}` inline biçimi
  de destekli. Çözülemeyen değer `—`; koleksiyon alanlarında
  (`rows/items/children/values/labels/options`) `[]`.
- Panelde `● live` rozeti görünür; DOM'dan çıkan son panel watcher'ı serbest
  bırakır.

## Kurallar

1. JSON geçerliliği kritik — bozuk spec render edilmez.
2. Tüm metin `textContent` ile basılır (XSS güvenli); `href` yalnızca http(s).
3. `table`/`telemetry`'de `"export": true` → satırların CSV/MD export butonları.
4. Bir mesajda 1-2 spec; önce 1-2 cümle bağlam.
5. Snapshot değeri + live binding'i karıştırma: live spec'te placeholder `—`
   kabul edilebilir.
6. Maliyet/telemetri panelinde tek kaynak kuralı (yukarıdaki çift sayım bölümü) —
   rollup ve çocuk satırlarını asla birlikte toplama.

## Teknik bağlam (bakım)

- Renderer: `ui/src/smartui/` (SolidJS, tipli modüller; `C.<type>` kayıt
  tablosu karşılığı bileşenler, dataset store, `subst`/`substInline` motoru,
  retry'li dataRequest). Mount: `ui/index.html` → `ui/src/main.tsx` +
  chat/panel bileşenleri; `kervan-web` bu bundle'ı `ui/dist` olarak sunar
  (#1239 cutover; vanilla `smartui.js` emekli).
- Server: `kervan-web/src/ws_connection.rs` + `ws_actions.rs` (`/ws` bağlantısı,
  `data` / `form` eylemleri), allowlist `kervan-web/src/data_path.rs`
  (`DATA_ALLOWED_FILES`, `safe_data_path`, symlink reddi; `MAX_DATA_FILE_BYTES`
  = 2 MiB `data_channel.rs` içinde), watcher'lar `kervan-web/src/data_watch.rs`.
- Köprüler: prompt ve RPC aksiyonları `Transport` seam'i üzerinden
  (`ui/src/transport/`, `ui/src/chat/panelRpc.ts`); gelen `data`/`formAck`
  frame'leri doğrudan store'a yazılır (window event köprüsü emekli).
- Testler: `kervan-web/src/{data_channel,form_channel,smartui_*}_tests.rs` ve
  canlı `/ws` köprüsü `kervan-web/tests/ws_bridge.rs` (data snapshot, form
  round-trip, slash commands, trust card); istemci testleri
  `ui/src/smartui/*.test.ts` (Vitest) ve tarayıcı smoke/a11y
  `ui/e2e/` (Playwright). Eski demo sayfaları emekli.
- **Değişiklik sonrası ne gerekiyor:** `ui/src/*` (renderer) değiştiyse
  `npm run build:ui` gerekir; statik dosyalar her istekte diskten okunur →
  tarayıcı reload'u yeter. `kervan-web/src/*` (server, data/form kanalları)
  değiştiyse `kervan-web` rebuild + restart gerekir.
