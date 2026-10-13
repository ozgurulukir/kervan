# Plan 08: Canonical Session Persistence, Recovery & Lifecycle

- **ID:** `2026-08-28-08`
- **Date:** `2026-08-28`
- **Area:** `baoclaw-core` (Session Registry / Transcript / Shutdown)
- **Priority:** P0 (Güvenilirlik)
- **Estimated Effort:** 2-3 Gün

---

## 1. Goal

Session geçmişinin tek ve açık bir kaynaktan güvenilir biçimde geri yüklenmesini
sağlamak; son tur kaybını, registry yarışlarını ve yarım kalmış dosyaları önlemek.

---

## 2. Current Findings

1. `SessionRegistry::restore_session_messages` tanımlı, ancak production resume
   akışında çağrılmıyor; ana akış transcript dosyasını yeniden tarıyor.
2. Her tur sonrası persistence `tokio::spawn` ile beklenmeden başlatılıyor.
3. `registry.json.tmp` sabit isimli olduğu için aynı anda yazılan session’lar
   birbirlerinin registry güncellemesini kaybedebilir.
4. Session JSON, transcript JSONL, memory, baseline ve tool-result verileri
   birlikte yönetilmiyor.
5. Memory yazma ve bozuk registry okuma hataları sessiz veri kaybına dönüşebiliyor.

---

## 3. Decision

`PersistedSession` snapshot’ı conversation restore için canonical source of truth
olarak kullanılacak. Transcript JSONL audit/export amacıyla korunacak; startup’ta
aktif geçmişi seçmek için dosya modification time taranmayacak. `registry.json`
yalnızca session metadata ve keşif index’i olacak.

Eski transcript-only session’lar için tek seferlik migration fallback’i tutulacak;
başarılı migration sonrasında yeni snapshot yazılacak ve session registry’ye
kaydedilecek.

---

## 4. Implementation Steps

### A. Restore Akışını Birleştir

1. `SessionRegistry::get_or_create` sonrasında yeni session için snapshot restore
   işlemini merkezi bir metoda taşı.
2. `restore_session_messages` hem boş message listesi hem de yalnızca memory
   summary bulunan snapshot’ları restore edebilsin.
3. Snapshot’taki `session_id`, `cwd`, timestamp ve schema/version alanlarını
   doğrula; uyumsuz snapshot’ı aktif session’a uygulama.
4. `main.rs` içindeki transcript scan akışını snapshot-first, legacy fallback
   olacak şekilde sadeleştir.
5. Restore sonucunu `reconnected`, `resumed` ve `message_count` alanlarına doğru
   yansıt; mevcut `resumed: false` sabit değerini kaldır.

### B. Transactional Persistence

1. Registry içine dedicated persistence lock ekle; session snapshot ve registry
   update aynı writer sıralaması altında çalışsın.
2. Temp dosya adını process/thread benzersiz hale getir; `rename` sonrasında temp
   dosya bırakılmadığını doğrula.
3. Snapshot yazma başarılı, registry yazma başarısız olduğunda recovery warning
   üret; registry yeniden oluşturulurken orphan snapshot’ları tespit edilebilir
   bırak.
4. Mümkün olan platformlarda dosya flush/sync adımını ekle; sync başarısızlığını
   sessizce yutma.
5. Persistence sırasında async lock tutuluyorsa dosya işlemlerini blocking iş
   parçacığına taşı veya lock kapsamını açıkça sınırlı tut.

### C. Disconnect ve Shutdown Sırası

1. Son client ayrılmadan önce session snapshot persistence’ını `await` et.
2. Session registry’den silme işlemini persistence tamamlandıktan sonra yap.
3. Shutdown sırasında yeni persistence task’larının başlamasını durdur ve mevcut
   task’ların tamamlanmasını bekle.
4. Persistence başarısızsa kullanıcıya ve log’a session ID, işlem ve düzeltme
   adımını içeren actionable hata ver; ham mesaj veya secret yazma.

### D. Veri Koruma ve Retention

1. Session dizinini `0700`, session/registry/memory dosyalarını `0600` izinleriyle
   oluştur ve mevcut dosyaların izinlerini startup’ta düzelt.
2. Snapshot, memory ve transcript için maksimum boyut ve retention politikası
   tanımla; tool-result alt dizinini aynı yaşam döngüsüne bağla.
3. Archive işleminde session’a ait tüm dosyaları tutarlı biçimde taşı veya sil;
   geride kalan hassas verileri raporla.
4. Bozuk registry için mevcut dosyayı `.corrupt.<timestamp>` olarak koruyup
   session dosyalarından güvenli yeniden oluşturma yolu ekle.

---

## 5. Verification & Testing

1. Snapshot ile yeni process başlatıldığında message history ve memory summary
   eksiksiz geri yüklenir.
2. Snapshot yalnızca summary içerdiğinde restore sonucu yine başarılıdır.
3. Aynı anda en az 20 session persist edildiğinde registry’de tüm kayıtlar kalır.
4. Persistence ile son client disconnect aynı anda gerçekleştiğinde son tur
   kaybolmaz.
5. İşlem snapshot yazarken öldürüldüğünde önceki geçerli snapshot okunabilir.
6. Bozuk registry ve bozuk snapshot kullanıcıya veri kaybı riskiyle birlikte
   bildirilebilir.
7. Archive ve delete işlemleri JSON, JSONL, memory, baseline ve tool-result
   dosyalarını tanımlı retention politikasına göre ele alır.
8. `cargo test`, `cargo clippy -- -D warnings` ve `cargo fmt --check` geçer.

---

## 6. Acceptance Criteria

- Yeni bir daemon başlatıldığında session geçmişi modification-time tahminiyle
  değil canonical snapshot/registry kaynağıyla belirlenir.
- Concurrent persistence registry kaybı veya temp-file çakışması üretmez.
- Client disconnect ve graceful shutdown son mesajları beklemeden session’ı
  silemez.
- Session dosyaları varsayılan umask’a güvenmeden owner-only izinlerle korunur.

---

## 7. Risks & Mitigation

- **Risk:** Eski JSONL dosyalarının snapshot’a dönüşümü mesaj sıralamasını veya
  tool-result eşleşmesini değiştirebilir.
  - **Mitigation:** Migration yalnızca doğrulanan girişlerde çalışsın; dönüşüm
    öncesi JSONL korunup ilk restore integration testiyle karşılaştırılsın.
- **Risk:** Büyük snapshot’ı her turda yazmak I/O maliyetini artırabilir.
  - **Mitigation:** Önce doğruluk ve tek writer uygulanır; ölçüm sonrası bounded
    snapshot veya append-only checkpoint tasarımı ayrıca değerlendirilir.

---

## 8. Implementation Notes

- `PersistedSession` snapshot’ı production restore akışında transcript taramasından
  önce okunur; yalnızca snapshot yoksa legacy JSONL fallback’i çalışır.
- Yeni shared session snapshot restore tamamlanmadan registry’ye gözlemlenebilir
  hale getirilmez; lifecycle lock bu restore sınırını korur.
- Snapshot restore sırasında schema, session ID, cwd ve RFC3339 timestamp alanları
  doğrulanır. Geçersiz veya farklı session’a ait snapshot aktif session’a uygulanmaz.
- Snapshot ve registry yazımları process-wide mutex, benzersiz temp dosyası,
  `sync_all` ve owner-only izinlerle korunur.
- Bozuk registry `.corrupt.<counter>` adıyla korunur ve geçerli snapshot’lardan
  yeniden oluşturulur.
- Transcript, memory ve tool-result dosyaları da owner-only izinlerle yazılır;
  archive/delete ilgili JSON, JSONL, memory, baseline ve tool-result verilerini
  birlikte ele alır.

## 9. Deviations and Follow-up

- Dosya boyutu sınırı ve otomatik retention henüz eklenmedi; mevcut archive yaşı
  politikası korunuyor. Boyut/retention politikası ayrı bir değişiklikte ölçülerek
  eklenmeli.
- Shutdown task-drain mekanizması henüz eklenmedi. Post-turn persistence artık
  `await` ediliyor; gateway disconnect ve graceful shutdown sıralaması Plan 09’da
  tamamlanacak.
- Shared session girişinde ve persistence API’lerinde session ID doğrulaması eklendi;
  yalnızca güvenli ASCII filename bileşenleri kabul ediliyor. Plan 09’daki daha geniş
  session isolation çalışması yine ayrı kapsam olarak korunuyor.
- Registry için async blocking-worker ayrıştırması yapılmadı; persistence çağrıları
  mevcut runtime akışında senkron dosya işlemlerini kısa bir global lock altında
  çalıştırıyor.
