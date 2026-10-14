# Plan 01: Rust Core Panic Hardening & Production Unwrap Elimination

- **ID:** `2026-09-11-01`
- **Date:** `2026-09-11`
- **Area:** Daemon Stability, Panic Prevention, Error Handling (`baoclaw-core`)
- **Priority:** P0 (Kritik Daemon Güvenliği)
- **Estimated Effort:** 1.5 Gün
- **Source:** Architectural Review AST Analysis (148 Rust files, 80+ production `.unwrap()` calls detected outside test modules)

---

## 1. Goal (Hedef)

BaoClaw daemon mimarisinde arka planda çalışan uzun ömürlü servislerin (cron, MCP iletişimi, IPC istekleri, profil yükleme) kontrolsüz çökmelerini (`panic!`) engellemek. `ast-sql` analiziyle tespit edilen üretim kodundaki 80'den fazla `.unwrap()` ve `.expect()` çağrısını tip-güvenli `Result<T, E>`, `Option<T>` guard'ları ve `?` hata yayılımı ile yeniden yapılandırmak.

---

## 2. Scope & Target Areas (Kapsam ve Hedef Dosyalar)

`ast-sql` ile test modülleri (`mod tests`) dışındaki üretim kodunda tespit edilen kritik odak noktaları:

### 2.1 `baoclaw-core/src/mcp/manager.rs` (19 unwrap)

- **Mevcut Durum:** MCP sunucu başlatma, JSON-RPC mesaj serialization/deserialization ve pipe dinleme döngülerinde `child.stdin.take().unwrap()`, `serde_json::to_string().unwrap()` çağrıları bulunmaktadır.
- **Risk:** Bir MCP sunucusu beklenmedik şekilde çöktüğünde veya bozuk JSON gönderdiğinde tüm BaoClaw daemon'ı panic ile sonlanmakta ve bağlı tüm istemcilerin (CLI, Telegram vb.) soket bağlantısı düşmektedir.
- **Aksiyon:** `McpCallError` enum'ının zenginleştirilmesi, tüm `unwrap()` çağrılarının `ok_or(McpCallError::PipeBroken)?` veya `?` ile hata nesnesine dönüştürülmesi.

### 2.2 `baoclaw-core/src/engine/user_profile.rs` (13 unwrap)

- **Mevcut Durum:** `~/.baoclaw/USER.md` veya çalışma alanı bazlı profil dosyaları okunurken/ayrıştırılırken `fs::read_to_string().unwrap()`, `regex.captures().unwrap()` gibi panik noktaları mevcuttur.
- **Risk:** Kullanıcı profil dosyasında izin verilmeyen bir karakter veya dosya kilitlenme durumu olduğunda daemon ayağa kalkamamakta veya session başlatılamamaktadır.
- **Aksiyon:** Hataların sessizce `Option<UserProfile>` döndürmesi veya varsayılan `UserProfile::default()` profili ile güvenli düşüş (graceful fallback) yapılması.

### 2.3 `baoclaw-core/src/engine/spec_engine.rs` (10 unwrap)

- **Mevcut Durum:** Spesifikasyon ayrıştırma ve şablon oluşturma adımlarında `SpecError` enum'ı tanımlı olmasına rağmen iç kısımlarda `serde_json::from_str().unwrap()` kullanılmaktadır.
- **Aksiyon:** `SpecError::ParseError` ve `SpecError::InvalidFormat` varyantlarına yönlendirme.

### 2.4 `baoclaw-core/src/permissions/manager.rs` (8 unwrap)

- **Mevcut Durum:** Kural tabanlı izin eşleştirmelerinde Regex derleme ve serde serialization adımlarında `.unwrap()` kullanılmaktadır.
- **Aksiyon:** Regex'lerin `lazy_static!` / `std::sync::OnceLock` ile başlatılması ve serde hatalarının `PermissionError` ile ele alınması.

### 2.5 `baoclaw-core/src/startup.rs` (7 unwrap)

- **Mevcut Durum:** CLI argüman ayrıştırmasında ve soket yolu çözümlemesinde `.unwrap()` kullanımları.
- **Aksiyon:** CLI hatalarının düzgün hata mesajıyla `std::process::exit(1)` döndürmesi, arka plan daemonization sürecinde panik oluşmaması.

---

## 3. Technical Implementation Details (Teknik Tasarım)

### 3.1 MCP Manager Hata Güvenliği Örneği

```rust
// ÖNCESİ (baoclaw-core/src/mcp/manager.rs):
let stdin = child.stdin.take().unwrap();
let val = serde_json::to_string(&request).unwrap();

// SONRASI:
let stdin = child.stdin.take().ok_or_else(|| {
    McpCallError::Internal("failed to acquire stdin of MCP child process".into())
})?;
let val = serde_json::to_string(&request).map_err(|e| {
    McpCallError::Serialization(format!("failed to serialize MCP request: {}", e))
})?;
```

### 3.2 OnceLock ile Regex Derleme Güvenliği

```rust
// baoclaw-core/src/permissions/manager.rs
use std::sync::OnceLock;
use regex::Regex;

static TOOL_PARAM_REGEX: OnceLock<Regex> = OnceLock::new();

fn get_tool_param_regex() -> &'static Regex {
    TOOL_PARAM_REGEX.get_or_init(|| {
        Regex::new(r"^([a-zA-Z0-9_-]+)\((.*)\)$").expect("valid static regex")
    })
}
```

---

## 4. Verification & Testing (Doğrulama ve Testler)

1. **AST Taraması:**

   ```bash
   bun ~/.config/opencode/skills/ast-sql/ast-sql.ts --glob 'baoclaw-core/src/**/*.rs' --sql "
   SELECT u.file_path, count(*) as prod_unwraps
   FROM ast u
   WHERE u.node_type = 'call_expression'
     AND (u.text LIKE '%.unwrap()' OR u.text LIKE '%.unwrap(%')
     AND NOT EXISTS (
       SELECT 1 FROM ast m
       WHERE m.file_id = u.file_id
         AND m.node_type = 'mod_item'
         AND (m.name = 'tests' OR m.name = 'test')
         AND u.start_byte >= m.start_byte
         AND u.end_byte <= m.end_byte
     )
   GROUP BY u.file_path;"
   ```

   _Kabul Kriteri:_ Hedef dosyalardaki prod_unwraps sayısı **0** olmalıdır.

2. **Kütüphane & Binary Testleri:**

   ```bash
   cargo test --all-targets
   cargo clippy --all-targets --all-features -- -D warnings
   ```

3. **Bozuk Girdi Dayanıklılık Testi:**
   - Bozuk `USER.md` ve geçersiz MCP sunucu komutlarıyla daemon başlatılarak graceful degradation doğrulandığı teyit edilir.

---

## 5. Risks & Mitigation (Riskler ve Azaltma)

- **Risk:** Hatanın `?` ile yukarı taşınması sırasında ara async task'lerin `join_handle` üzerinden sessizce düşmesi (silent swallow).
- **Önlem:** Hatanın dönüldüğü her yerde `tracing::error!` veya `eprintln!` ile bağlam (context) bilgisi loglanacaktır.

---

## 6. Execution & Progress Log (Uygulama Log'u)

| Tarih / Saat     | Adım                                         | Değiştirilen Dosyalar                                                                                                     | Durum      | Açıklama                                                                                                                                                                                                                        |
| :--------------- | :------------------------------------------- | :------------------------------------------------------------------------------------------------------------------------ | :--------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 2026-09-11 15:35 | 1. Analiz & Envanter                         | `_plan/2026-09-11-01-...`                                                                                                 | TAMAMLANDI | AST ile 80+ unwrap listelendi ve önceliklendirildi.                                                                                                                                                                             |
| 2026-09-11 15:40 | 2. Regex OnceLock Refactor                   | `spec_engine.rs`, `web_fetch_tool.rs`                                                                                     | TAMAMLANDI | Dinamik Regex derlemeleri `OnceLock<Regex>` ile statik hale getirildi (15 unwrap elendi).                                                                                                                                       |
| 2026-09-11 15:42 | 3. State & Sync Unpoisoning                  | `user_profile.rs`, `permissions/manager.rs`, `permissions/gate.rs`, `state/manager.rs`, `tools/registry.rs`, `startup.rs` | TAMAMLANDI | Mutex/RwLock zehirlenmesine karşı unpoisoned recovery (`unwrap_or_else(\|)`) eklendi (35 unwrap elendi).                                                                                                                        |
| 2026-09-11 15:44 | 4. MCP Subsystem Hardening                   | `mcp/manager.rs`, `mcp/client.rs`, `mcp/demux.rs`, `mcp/http.rs`                                                          | TAMAMLANDI | ServerSlot, ClientInner, Demux ve Http session kilitleri unpoisoned recovery ile korundu (28 unwrap elendi).                                                                                                                    |
| 2026-09-11 15:46 | 5. Query Loop & Tools Hardening              | `tools/executor.rs`, `engine/query_loop.rs`, `engine/api_builder.rs`                                                      | TAMAMLANDI | Flatten ile güvenli iterasyon ve expanded_tools kilidi korundu (4 unwrap elendi).                                                                                                                                               |
| 2026-09-11 15:51 | 6. Edge Case Unwraps                         | `models/task.rs`, `engine/telemetry/trends.rs`, `models/message.rs`, `engine/template/engine.rs`                          | TAMAMLANDI | Karakter okuma, trend metrikleri ve şablon güncelleme güvenli if/let/ok_or_else kalıplarına geçirildi.                                                                                                                          |
| 2026-09-11 15:53 | 7. Doğrulama & Quality Gate                  | Tüm repo                                                                                                                  | TAMAMLANDI | `cargo fmt` (0 diff), `cargo clippy --all-targets --all-features` (0 warning), `cargo test --lib` (1133 test passed), `cargo test --bin baoclaw-core` (8 test passed). Üretim kodundaki tüm unwrap'ler sıfırlandı.              |
| 2026-09-11 15:56 | 8. Diff İncelemesi & Bulguların Düzeltilmesi | `tools/executor.rs`, `permissions/gate.rs`                                                                                | TAMAMLANDI | Executor'da LLM protokol güvenliği için boş slot fallback nesnesi eklendi (`flatten` yerine 1:1 request eşleşmesi), PermissionGate kilit sarmalayıcıları DRY hale getirildi. Tüm testler ve clippy kapıları yeniden doğrulandı. |

---

## Planned vs As-Built Symbol Reconciliation

| Planned Symbol    | As-Built Symbol / File                                                                                                      | Status    | Notes                                                                                                                                                                                                      |
| ----------------- | --------------------------------------------------------------------------------------------------------------------------- | --------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `PermissionError` | `DistributedConsentError` / `ToolError` in `baoclaw-core/src/permissions/distributed_gate.rs:59` & `tools/trait_def.rs:243` | `RENAMED` | Structured as domain-specific typed errors rather than global `PermissionError`; the planned `ToolError::PermissionDenied` variant was never adopted — tool failures use the existing `ToolError` variants |
