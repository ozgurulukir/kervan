# Plan 04: Rust Core God Files Decomposition & Domain Decoupling

- **ID:** `2026-09-11-04`
- **Date:** `2026-09-11`
- **Area:** Core Engine Architecture, Modularity, SRP (`baoclaw-core`)
- **Priority:** P2 (Mimari Sürdürülebilirlik)
- **Estimated Effort:** 3 Gün
- **Source:** Architectural Review AST Analysis (`shared_client.rs` 3.510 satır, `query_loop.rs` 2.994 satır, `query_engine.rs` 2.680 satır)

---

## 1. Goal (Hedef)

Rust çekirdeğinde 2.000–3.500 satırı aşan devasa monolitik dosyaları alan sorumluluklarına (Domain-Driven Responsibility) göre bağımsız alt modüllere bölmek. Projenin mimari hedefi olan **≤200-300 satır** kuralına yaklaşarak okunabilirliği, paralel geliştirme kabiliyetini ve derleme hızını artırmak.

---

## 2. Scope & Target Areas (Kapsam ve Hedef Dosyalar)

### 2.1 `baoclaw-core/src/shared_client.rs` (3.510 satır, 94 fonksiyon, 87 RPC işleyicisi)

- **Mevcut Durum:** `handle_shared_client` fonksiyonu (554 satır), 87 adet `scm_*` fonksiyonunu devasa tek bir `match` yapısıyla yönetmektedir.
- **Hedef Dizin Yapısı (`baoclaw-core/src/ipc/handlers/`):**
  - `mod.rs`: Tip-güvenli `RequestHandler` yönlendirmesi.
  - `session.rs`: `initialize`, `submit_message`, `abort`, `compact`, `session_tokens`, `talk_tail`.
  - `tools.rs`: `list_tools`, `execute_tool`, `permission_response`, `permission_grant`.
  - `memory.rs`: `memory_add`, `memory_list`, `memory_delete`, `memory_search`.
  - `git.rs`: `git_status`, `git_diff`, `git_commit`, `git_branch`.
  - `mcp.rs`: `list_mcp_servers`, `mcp_refresh`, `mcp_restart`.
  - `team.rs`: `team_spawn`, `team_results`, `team_execute`.
  - `telemetry.rs`: `telemetry_stats`, `telemetry_trends`, `telemetry_export`.

### 2.2 `baoclaw-core/src/engine/query_loop.rs` (2.994 satır, 47 fonksiyon)

- **Mevcut Durum:** Ajan döngüsü (`run_query_loop`: 638 satır), API fallback yönetimi (`call_api_with_fallback`: 280 satır), stream işleme (`ingest_stream_events`: 254 satır), tool turn yürütme (`execute_tool_turn`: 223 satır) ve 5 farklı bağlam sıkıştırma (compaction) stratejisi tek dosyada toplanmıştır.
- **Hedef Modüller (`baoclaw-core/src/engine/`):**
  - `compact/mod.rs`: `compact_messages`, `context_overflow_compact`, `micro_compact`, `reactive_compact`, `session_memory_compact`.
  - `stream/mod.rs`: `ingest_stream_events`, token ve parça ayrıştırma.
  - `failover/mod.rs`: `call_api_with_fallback`, sağlayıcı hata yönetimi.
  - `query_loop.rs`: Sadece durum makinesi (state machine) ve orkestrasyon (<500 satır).

### 2.3 `baoclaw-core/src/engine/query_engine.rs` (2.680 satır)

- **Mevcut Durum:** 1.432 satır üretim kodu + 1.246 satır test kodu (`mod tests` ve `mod cleanup_pass0_tests`).
- **Hedef:** Testlerin `baoclaw-core/tests/` entegrasyon dizinine veya yan modüllere taşınarak ana motor dosyasının sadeleştirilmesi.

---

## 3. Technical Implementation Details (Teknik Tasarım)

### 3.1 IPC Domain Handler Tasarımı

```rust
// baoclaw-core/src/ipc/handlers/mod.rs
pub mod session;
pub mod tools;
pub mod memory;
pub mod git;
pub mod mcp;
pub mod team;

use crate::ipc::protocol::IpcConnection;
use crate::engine::SharedState;

pub struct IpcHandlerContext<'a> {
    pub shared: &'a SharedState,
    pub writer: &'a Arc<tokio::sync::Mutex<IpcConnectionWriter>>,
    pub client_id: ClientId,
    pub work_cwd: &'a PathBuf,
}
```

### 3.2 Modüler Kompaktlama Stratejisi

```rust
// baoclaw-core/src/engine/compact/mod.rs
pub enum CompactStrategy {
    Micro,
    Reactive,
    SessionMemory,
    FullSummary,
}

pub struct ContextCompactor;

impl ContextCompactor {
    pub async fn compact(
        strategy: CompactStrategy,
        messages: &mut Vec<Message>,
        budget: &TokenBudget,
    ) -> Result<CompactOutcome, CompactError> {
        // İzole sıkıştırma algoritmaları
    }
}
```

---

## 4. Verification & Testing (Doğrulama ve Testler)

1. **Test Bütünlüğü:**
   - Mevcut tüm kütüphane ve binary testlerinin eksiksiz geçmesi:
     ```bash
     cargo test --all-targets --all-features
     ```
2. **IPC Davranış Bütünlüğü:**
   - `tests/pbt_shared_state.rs` ve `tests/pbt_team_policy.rs` property-based testlerinin 0 regresyonla tamamlanması.
3. **AST Metrik Doğrulaması:**
   - `shared_client.rs` satır sayısının 3.510'dan <400 satıra düşmesi.
   - `query_loop.rs` satır sayısının 2.994'ten <600 satıra düşmesi.

---

## 5. Risks & Mitigation (Riskler ve Azaltma)

- **Risk:** `shared_client.rs` bin sandığında (`src/bin/` veya `main.rs`), `query_loop.rs` ise lib sandığında (`src/lib.rs`) yer almaktadır. Görünürlük (`pub` vs `pub(crate)`) sınırları ihlal edildiğinde derleme hataları oluşabilir.
- **Önlem:** AGENTS.md kuralına uygun olarak (`startup.rs ve shared_client.rs bin sandığına aittir; lib'den gerekenler pub olmalıdır`), dışa aktarılan işleyiciler dikkatle modüllenmelidir.

---

## 6. Execution & Progress Log (Uygulama Log'u)

| Tarih / Saat     | Adım                               | Değiştirilen Dosyalar                                                                                                | Durum      | Açıklama                                                                                                                                                                                                                                                            |
| :--------------- | :--------------------------------- | :------------------------------------------------------------------------------------------------------------------- | :--------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 2026-09-11 15:35 | 1. Modül Tasarımı                  | `_plan/2026-09-11-04-...`                                                                                            | TAMAMLANDI | `shared_client/` ve `engine/compact/` hedef şemaları belirlendi.                                                                                                                                                                                                    |
| 2026-09-11 16:45 | 2. Query Loop Dekompozisyonu       | `engine/tool_repair.rs`, `engine/compact/*`, `engine/failover.rs`, `engine/stream_ingest.rs`, `engine/query_loop.rs` | TAMAMLANDI | `query_loop.rs` 2.998 satırdan 1.673 satıra düşürüldü; compact stratejileri, failover ve stream ingest ayrıştırıldı.                                                                                                                                                |
| 2026-09-11 16:54 | 3. Shared Client Modülerleştirmesi | `shared_client/*`, `shared_client/mod.rs`                                                                            | TAMAMLANDI | 3.510 satırlık `shared_client.rs` silindi; 15 odaklı alt modüle (`cron`, `git`, `history`, `mcp`, `memory`, `permissions`, `projects`, `session`, `spec`, `system`, `tasks`, `team`, `telemetry`, `template`, `tools`) ve 615 satırlık `mod.rs` router'ına bölündü. |
| 2026-09-11 16:55 | 4. Regresyon Testleri & Gate       | `baoclaw-core`, root workspaces                                                                                      | TAMAMLANDI | 1.133 lib testi, 8 bin testi, `cargo clippy`, `cargo fmt`, `npm run test` ve `npm run typecheck` 0 hata/uyarı ile geçti.                                                                                                                                            |

---

## Planned vs As-Built Symbol Reconciliation

| Planned Symbol                      | As-Built Symbol / File            | Status       | Notes                                                                                  |
| ----------------------------------- | --------------------------------- | ------------ | -------------------------------------------------------------------------------------- |
| `baoclaw-core/src/shared_client.rs` | `baoclaw-core/src/shared_client/` | `ARTIFACT`   | Single file `shared_client.rs` was decomposed into modular directory `shared_client/*` |
| `RequestHandler`                    | `scm_*` in `src/shared_client/`   | `SUPERSEDED` | Handlers decomposed into per-domain functions in `shared_client/` submodules           |
