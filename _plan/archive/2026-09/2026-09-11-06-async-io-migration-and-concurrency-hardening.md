# Plan 06: Async I/O Migration & Concurrency Hardening

- **ID:** `2026-09-11-06`
- **Date:** `2026-09-11`
- **Area:** Concurrency, Non-blocking I/O, Runtime Performance (`baoclaw-core`)
- **Priority:** P3 (Performans & Çalışma Zamanı Sağlığı)
- **Estimated Effort:** 1.5 Gün
- **Source:** Architectural Review AST Analysis (Asenkron Tokio döngülerinde `std::fs` senkron I/O kullanımı ve `MemoryStore` persistence kilit analizi)

---

## 1. Goal (Hedef)

BaoClaw daemon'ının asenkron Tokio çalışma zamanında (runtime worker threads) disk I/O işlemlerinden kaynaklanan bloklanmaları (thread starvation) ve gecikmeleri (latency spikes) ortadan kaldırmak. Uzun ömürlü hafıza deposu (`MemoryStore`), oturum kalıcılığı (`SessionPersistence`) ve telemetri yazma yollarındaki senkron `std::fs` çağrılarını `tokio::fs` ve `tokio::task::spawn_blocking` ile asenkronlaştırmak; kilit çekişmelerini (lock contention) minimize etmek.

---

## 2. Scope & Target Areas (Kapsam ve Dosya Dağılımı)

### 2.1 Mevcut Durum (`ast-sql` Bulguları)

1. **`baoclaw-core/src/engine/memory/store.rs`:**
   - Satır 207: `std::fs::read_to_string(path)` — JSONL dosyasının asenkron bağlamda senkron okunması.
   - Satır 260: `std::fs::write(&tmp, body)` — Tüm hafıza kayıtlarının diske senkron yazılması.
   - Kilit Mekanizması: `persist: Mutex<()>` kilidi altında dosya yazımı yapılırken aynı anda `entries: Mutex<Vec<MemoryEntry>>` üzerinde beklemeler oluşabilmektedir.
2. **`baoclaw-core/src/engine/session_persistence.rs`:**
   - Oturum anlık görüntülerinin (snapshots) diske JSON formatında yazılması ve temizlenmesi sırasında `std::fs::create_dir_all` ve `std::fs::File::create` kullanımı.
3. **`baoclaw-core/src/engine/transcript.rs`:**
   - Olay loglama ve konuşma geçmişi dökümlerinin senkron dosya append işlemleriyle yazılması.

### 2.2 Riskler

- Büyük hafıza dosyalarında (>5.000 satır JSONL) veya yavaş disk/ağ dosya sistemlerinde (NFS, yavaş SSD) senkron `write` çağrısı Tokio worker thread'ini bloke eder. Bu sırada aynı worker thread'e atanmış IPC mesajları ve zamanlayıcılar (timers) milisaniyelerce cevap veremez.

---

## 3. Technical Implementation Details (Teknik Tasarım)

### 3.1 `MemoryStore` için Asenkron ve Atomik Yazma

```rust
// baoclaw-core/src/engine/memory/store.rs
use tokio::fs;

impl MemoryStore {
    async fn write_all_async(path: &PathBuf, entries: &[MemoryEntry]) -> Result<(), MemoryError> {
        let lines: Vec<String> = entries
            .iter()
            .map(serde_json::to_string)
            .collect::<Result<Vec<_>, _>>()
            .map_err(MemoryError::Serde)?;
        let body = if lines.is_empty() {
            String::new()
        } else {
            lines.join("\n") + "\n"
        };

        let tmp = path.with_extension("jsonl.tmp");
        // Asenkron dosya yazımı - Tokio worker thread'ini serbest bırakır
        fs::write(&tmp, body.as_bytes()).await.map_err(MemoryError::Io)?;
        fs::rename(&tmp, path).await.map_err(MemoryError::Io)?;
        Ok(())
    }
}
```

### 3.2 spawn_blocking ile Ağır Disk İşlemlerinin İzolasyonu

```rust
// baoclaw-core/src/engine/session_persistence.rs
pub async fn save_snapshot_safe(path: PathBuf, data: SessionSnapshot) -> Result<(), PersistenceError> {
    tokio::task::spawn_blocking(move || {
        let tmp = path.with_extension("tmp");
        let file = std::fs::File::create(&tmp)?;
        serde_json::to_writer(file, &data)?;
        std::fs::rename(tmp, path)?;
        Ok::<(), PersistenceError>(())
    })
    .await
    .map_err(|e| PersistenceError::TaskPanic(e.to_string()))?
}
```

---

## 4. Verification & Testing (Doğrulama ve Testler)

1. **Yüksek Eşzamanlılık (High-Concurrency) Stres Testi:**
   - 100 eşzamanlı hafıza ekleme ve okuma isteği gönderilerek Tokio gecikme metriği ölçülür.
   - `tests/pbt_shared_state.rs` testinin sıfır kilitlenme (deadlock) ile tamamlanması.
2. **Kargo Testleri:**
   ```bash
   cargo test --lib engine::memory::store
   cargo test --lib engine::session_persistence
   ```
3. **AST Taraması:**
   - `engine/memory/store.rs` ve `engine/session_persistence.rs` içinde `std::fs` kullanımının kalmadığı doğrulanır.

---

## 5. Risks & Mitigation (Riskler ve Azaltma)

- **Risk:** `fs::rename` çağrısının farklı dosya sistemleri (cross-device link / `EXDEV`) arasında hata vermesi.
- **Önlem:** Geçici `.tmp` dosyası her zaman hedef dosya ile aynı dizinde oluşturulacaktır (`path.with_extension("jsonl.tmp")`).

---

## 6. Execution & Progress Log (Uygulama Log'u)

| Tarih / Saat     | Adım                                | Değiştirilen Dosyalar                                                                | Durum      | Açıklama                                                                                       |
| :--------------- | :---------------------------------- | :----------------------------------------------------------------------------------- | :--------- | :--------------------------------------------------------------------------------------------- |
| 2026-09-11 15:35 | 1. I/O Analizi                      | `_plan/2026-09-11-06-...`                                                            | TAMAMLANDI | Sıcak dosya yolları ve senkron çağrılar haritalandı.                                           |
| 2026-09-11 17:35 | 2. MemoryStore & Archive Async Göçü | `engine/memory/store.rs`, `engine/memory/archive.rs`                                 | TAMAMLANDI | `tokio::fs` ve atomik rename uygulandı, kilit ayrımı ve deadlock önlemi sağlandı.              |
| 2026-09-11 17:38 | 3. SessionPersistence Göçü          | `engine/session_persistence.rs`, `engine/shared_session.rs`                          | TAMAMLANDI | `spawn_blocking` ile snapshot ve registry yazımı/okuması asenkronlaştırıldı.                   |
| 2026-09-11 17:41 | 4. Transcript & Cleanup             | `engine/transcript.rs`, `engine/query_loop.rs`, `main.rs`, `tests/pbt_transcript.rs` | TAMAMLANDI | TranscriptWriter `tokio::fs` ve async append/load'a geçirildi; query_loop ve main güncellendi. |
| 2026-09-11 17:42 | 5. Stres Testi & Doğrulama          | `baoclaw-core` testleri                                                              | TAMAMLANDI | 100 eşzamanlı hafıza stres testi, pbt testleri ve 1135 lib testi sıfır kilitlenme ile geçti.   |
| 2026-09-11 17:55 | 6. Kod İncelemesi & Doğrulama       | Tüm değiştirilen modüller                                                            | TAMAMLANDI | Kilit kapsamları, atomik dosya işlemleri, clippy/fmt ve tam test takımı doğrulandı.            |

---

## Planned vs As-Built Symbol Reconciliation

| Planned Symbol       | As-Built Symbol / File                                                                                  | Status     | Notes                                                                    |
| -------------------- | ------------------------------------------------------------------------------------------------------- | ---------- | ------------------------------------------------------------------------ |
| `SessionPersistence` | `SessionRegistryIndex` & `PersistedSession` in `baoclaw-core/src/engine/session_persistence.rs:153,187` | `RENAMED`  | Structured as persistent session models with asynchronous registry index |
| `EXDEV`              | libc errno `EXDEV`                                                                                      | `ARTIFACT` | Standard libc errno constant used in atomic file rename fallback         |
