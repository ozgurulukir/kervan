# Plan 09: Session Isolation, Identity & Gateway Lifecycle

- **ID:** `2026-08-28-09`
- **Date:** `2026-08-28`
- **Area:** `baoclaw-core`, `ts-ipc`, `baoclaw-whatsapp`
- **Priority:** P0 (İzolasyon ve Bağlantı Güvenilirliği)
- **Estimated Effort:** 2-3 Gün

---

## 1. Goal

Session ID’lerinin güvenli ve tutarlı kullanılmasını; client, project ve gateway
oturumlarının birbirine karışmamasını; WhatsApp bağlantısının kopma ve yeniden
bağlanma durumlarında doğru state üretmesini sağlamak.

---

## 2. Current Findings

1. `shared_session_id` client girdisi olarak alınıp dosya adlarının bir parçası
   oluyor; path separator ve `..` için strict validation yok.
2. Transcript, memory, token baseline, tool-result ve snapshot katmanları aynı
   session ID’yi ayrı ayrı dosya yollarına çeviriyor.
3. `switchCwd`, yalnızca engine içindeki session ID’yi değiştiriyor; registry key
   ve session’a bağlı diğer kaynaklar eski kimlikte kalıyor.
4. CWD’nin sekiz hex karakterlik hash’i identifier olarak kullanılıyor; collision
   durumunda farklı project session’ları birleşebilir.
5. WhatsApp’ta bağlantı açıldıktan sonra `resolved` true kaldığı için sonraki
   bağlantı kapanışında reconnect yolu çalışmıyor.
6. `SessionManager.initialize` tekrarlı çağrılarda eski socket ve retry timer’ları
   için idempotent bir lifecycle garantisi vermiyor.

---

## 3. Decision

Session identity tek bir normalized `SessionKey` ile üretilecek. Dış girdiler
yalnızca sınırlı karakter kümesine ve uzunluğa sahip opaque client tag olarak kabul
edilecek; path üretimi raw client input ile yapılmayacak.

`switchCwd` mevcut SharedSession’ın kimliğini mutasyona uğratmayacak. Eski session
persist edilip client yeni CWD için yeni/var olan session’a yeniden attach edilecek.

WhatsApp bağlantısı explicit lifecycle state ile yönetilecek: `idle`, `connecting`,
`connected`, `reconnecting`, `logged_out`, `stopping`.

---

## 4. Implementation Steps

### A. Session Identity ve Path Güvenliği

1. `shared_session_id` ve `resume_session_id` için ortak validator ekle:
   boş olmayan, sabit maksimum uzunlukta ve yalnızca `[A-Za-z0-9_-]` karakterleri
   kabul etsin.
2. Path üretimini tek helper’da merkezileştir; helper canonical session key
   üretmeden `PathBuf::join` çağrısı yapmasın.
3. `..`, `/`, `\\`, control character, NUL ve symlink escape senaryolarını
   reject et; hata mesajında secret veya ham hassas içerik gösterme.
4. Snapshot, transcript, memory, baseline ve tool-result store aynı helper’ı
   kullansın.
5. CWD identity için kısa hash’i tek güvenlik sınırı olarak kullanma; collision
   önleyici daha uzun/stable identity veya registry-backed mapping kullan.
6. Kullanıcıya gösterilen ID ile dosya yolu için kullanılan internal key’i ayır;
   migration sırasında eski key’leri kontrollü biçimde okuyabil.

### B. Session Lifecycle ve CWD Switching

1. Registry’de `attach`, `detach`, `switch` işlemlerini tek kilit altında atomik
   hale getir.
2. `switchCwd` sırasında mevcut submitter/active request varsa işlemi reddet veya
   açıkça drain et; yarım request yeni session’a taşınmasın.
3. Eski session’ın son state’ini persist et, client’ı yeni session’a attach et,
   sonra eski session’ın client sayısını azalt.
4. Yeni session’ın engine, session memory, tool-result store ve token baseline
   kaynaklarını aynı key üzerinden oluştur.
5. Son client ayrılırken yeni client’ın aynı session’a eşzamanlı attach olması
   durumunda registry silme/yeniden oluşturma yarışını engelle.
6. `resume_session_id` destekleniyorsa CWD ve client scope ile doğrula; destek
   edilmiyorsa sessizce yok saymak yerine açık RPC hatası döndür.

### C. IPC ve Gateway Session Scope

1. IPC socket `0600` OS sınırı olarak korunmalı; bunun uygulama-level identity
   doğrulamasının yerine geçmediği dokümante edilmeli.
2. Gateway’ler yalnızca sabit/configured session tag kullanmalı; inbound sender
   input’u session ID olarak kabul edilmemeli.
3. CLI, TUI, Telegram, Feishu ve WhatsApp için session tag collision testleri
   ekle; beklenen izolasyonu açıkça tanımla.
4. Aynı project ve farklı gateway’lerin paylaşacağı session bilinçli bir ayar
   olmalı; varsayılan davranışta cross-gateway history paylaşılmamalı.

### D. WhatsApp SessionManager Lifecycle

1. `resolved` yerine lifecycle state ve connection generation/token kullan; eski
   socket’in geç gelen event’i yeni socket state’ini değiştiremesin.
2. `connected` sonrasında gelen close event’i için bounded exponential backoff ile
   reconnect yap; retry sayısı ve toplam süre sınırlı kalsın.
3. Reconnect başlamadan önce eski socket event listener’larını ve socket kaynağını
   kapat; aynı anda birden fazla active socket oluşmasını engelle.
4. `initialize` ikinci kez çağrıldığında mevcut bağlantıyı reuse et veya kontrollü
   biçimde durdurup tek yeni bağlantı başlat.
5. `disconnect` retry timer’larını ve pending initialization promise’ini iptal
   etsin; stop sonrasında yeni socket kurulmasın.
6. Yalnızca gerçek `logged_out` durumunda auth state silinsin; transient network
   hatalarında credentials korunmalı.
7. Auth dizini ve iç dosyalar için owner-only izinleri koru; custom auth path için
   trusted-root validation ve symlink kontrolü uygula.

---

## 5. Verification & Testing

1. `shared_session_id` path traversal, separator, NUL, control character ve
   overlong input’ları reddeder.
2. Farklı gateway tag’leri aynı CWD’de farklı history taşır; açık sharing ayarı
   olmadan session history sızmaz.
3. İki concurrent `switchCwd` isteği session state’ini veya client attachment’ını
   bozmaz.
4. Eski session persist edilmeden yeni session’a geçiş yapılamaz.
5. Son client disconnect olurken yeni client attach edildiğinde session registry
   session’ı yanlışlıkla silmez.
6. WhatsApp `open → close → reconnect → open` akışı `isConnected()` state’ini
   doğru günceller ve tek socket çalıştırır.
7. `open → close → disconnect` akışında reconnect timer’ı yeni socket açmaz.
8. `logged_out` auth state’i temizler; network close credentials’ı korur.
9. İlgili Rust, TypeScript gateway ve `ts-ipc` testleri gerçek credential/network
   kullanmadan geçer.

---

## 6. Acceptance Criteria

- Raw client input hiçbir session-related path’e doğrudan yazılmaz.
- CWD switching engine, registry ve session resource identity’lerini birlikte
  değiştirir; eski session’a yeni CWD ile yazılmaz.
- Bağlantı koptuktan sonra WhatsApp manager stale `connected` state bırakmaz.
- Her lifecycle transition için tek active socket, tek retry policy ve iptal
  edilebilir timer bulunur.

---

## 7. Risks & Mitigation

- **Risk:** Session key migration eski kullanıcıların geçmişini görünmez kılabilir.
  - **Mitigation:** Legacy key lookup yalnızca trusted normalized key’lerde
    çalışsın; ilk başarılı erişimde metadata migration yapılıp doğrulansın.
- **Risk:** Gateway’ler için ortak history beklentisi değişebilir.
  - **Mitigation:** Varsayılan izolasyonu koru; ortak session davranışını açık bir
    config seçeneği ve dokümantasyonla etkinleştir.
- **Risk:** Reconnect sırasında duplicate event veya duplicate message oluşabilir.
  - **Mitigation:** Connection generation kontrolü, eski socket cleanup ve
    idempotent inbound message handling integration testleri ekle.

## Deviations

- `switchCwd`, `projectsSwitch` ve `projectsNew` aynı registry seviyesinde
  atomic persist/detach/attach geçişini kullanıyor.
- Session artifact path’leri tek doğrulama helper’ından geçiyor; eski snapshot,
  transcript, memory, baseline ve tool-result key’leri kontrollü biçimde migrate
  ediliyor ve legacy dosyalar veri kaybını önlemek için korunuyor.
- CWD hash artık 16 hex karakterli stable `cwd_hash` kullanıyor; eski 8 karakterli
  key’ler yalnızca CWD metadata eşleştiğinde yeni key’e migrate ediliyor.

## Completion

- Atomic switch tests cover busy sessions, target identity mismatch, successful
  persist/detach/attach, and concurrent switch requests.
- Persistence tests cover invalid IDs, path separators, control characters,
  symlinked storage and targets, atomic writes, legacy migration, nested symlink
  rejection, and private file permissions.
- Rust library tests, WhatsApp tests, TypeScript type-checking, formatting, and
  whitespace validation pass.
- Strict Clippy remains a repository-baseline issue because of unrelated
  pre-existing lint findings in test and IPC code.

## Implementation Notes

- Session artifact path helper’i session ID, suffix ve mevcut storage path’ini
  doğrular; symlink’li storage prefix’leri reddeder. Snapshot, transcript,
  memory, baseline ve tool-result path üretimleri bu doğrulamayı kullanır.
- WhatsApp lifecycle state’i `idle`, `connecting`, `connected`, `reconnecting`,
  `logged_out` ve `stopping` değerleriyle dışarıdan gözlemlenebilir hale getirildi;
  auth dizinindeki symlink’ler reddedilir.
- IPC initialize isteğinde `resume_session_id` desteklenmediği açıkça RPC hatası
  olarak döndürülür; `shared_session_id` birleşik session key oluşturulmadan önce
  doğrulanır.
- `DaemonConnector`, explicit shared session verilmediğinde configured gateway tag
  değerini initialize isteğine aktarır; inbound sender değeri session kimliği olarak
  kullanılmaz.
- WhatsApp `SessionManager` bağlantı generation’ı ve lifecycle generation’ı ile
  stale socket event’lerini ve disconnect sonrası devam eden initialization’ı
  geçersiz kılar.
- `initialize()` concurrent çağrıları aynı promise’i paylaşır; retry timer’ı
  bounded exponential backoff kullanır ve `disconnect()` timer’ı iptal eder.
- `open → close` sonrasında bağlantı state’i temizlenir ve logged-out olmayan
  kopmalarda reconnect denenir; yalnızca gerçek logout auth state’i siler.
