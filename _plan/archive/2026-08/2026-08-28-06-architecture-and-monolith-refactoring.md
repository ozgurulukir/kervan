# Plan 06: Monolith Architecture Refactoring & Decoupling

- **ID:** `2026-08-28-06`
- **Date:** `2026-08-28`
- **Area:** Architecture & Refactoring (Rust Core, TS-IPC)
- **Priority:** P1 (Mimari Sürdürülebilirlik)
- **Estimated Effort:** 2 Gün

---

## 1. Goal

9.500 satırı aşan iki devasa monolitik dosyayı (main.rs ve cli.ts) tek sorumluluk prensibine (Single Responsibility Principle) göre bağımsız, test edilebilir ve sürdürülebilir modüllere bölmek.

---

## 2. Scope

### A. `baoclaw-core/src/main.rs` (4.180+ satır) IPC Handler Ayrıştırması

`handle_shared_client` içerisindeki 2.700 satırlık devasa `match method.as_str()` bloğunun özel alan işleyicilerine (domain handlers) bölünmesi:

1. **`ipc/handlers/session.rs`**: `initialize`, `submitMessage`, `abort`, `compact`, `sessionTokens`, `talkTail`
2. **`ipc/handlers/tools.rs`**: `listTools`, `executeTool`, `permissionResponse`
3. **`ipc/handlers/memory.rs`**: `memoryAdd`, `memoryList`, `memoryDelete`, `archiveSession`
4. **`ipc/handlers/git.rs`**: `gitStatus`, `gitDiff`, `gitCommit`, `gitBranch`
5. **`ipc/handlers/mcp.rs`**: `listMcpServers`, `restartMcpServer`, `readMcpResource`
6. **`ipc/handlers/team.rs`**: `taskCreate`, `teamExecute`, `agentPolicy`
7. **`ipc/handlers/mod.rs`**: Tip güvenli `RequestHandler` dispatch router'ı.

### B. `ts-ipc/cli.ts` (5.400+ satır) Modüler Mimarisi

1. **`src/cli/args.ts`**: Argüman ayrıştırma, bayrak çözümleme ve ortam yapılandırması (`NO_COLOR`, `--headless`, `--profile`).
2. **`src/cli/repl.ts`**: İnteraktif Readline döngüsü, canlı prompt renklendirmesi, spinner yönetimi ve klavye sinyalleri.
3. **`src/cli/headless.ts`**: Stdin pipe okuyucu, tek atımlık (one-shot) prompt yürütme ve JSON formatlı çıktı üreticisi.
4. **`src/cli/commands/`**: Alt komutların bağımsız dosyalara ayrılması:
   - `doctor.ts` (Sistem tanı teşhisi)
   - `model.ts` (Model profil yönetimi)
   - `tools.ts` (Araç listeleme ve izin kuralları)
   - `memory.ts` (Hafıza yönetimi)
   - `spec.ts` (Spesifikasyon ve planlama)
5. **`src/cli/formatters/`**: Markdown renderer, renklendirilmiş ANSI diff çıktısı ve durum tabloları.

---

## 3. Technical Implementation Details

### Rust IPC Router Yapısı

```rust
// baoclaw-core/src/ipc/handlers/mod.rs
use serde_json::Value;

pub trait IpcDomainHandler: Send + Sync {
    async fn handle_request(
        &self,
        method: &str,
        params: Value,
        conn: &mut IpcConnectionContext,
    ) -> Result<Value, IpcHandlerError>;
}
```

---

## 4. Verification & Testing

1. **IPC Regresyon Testi:** Mevcut tüm entegrasyon testlerinin (`tests/pbt_shared_state.rs`, `tests/pbt_team_policy.rs`) eksiksiz geçmesi.
2. **CLI E2E Testi:** `baoclaw "merhaba"`, `echo "test" | baoclaw`, `baoclaw doctor` komutlarının sıfır davranış farkıyla çalışması.
3. **Tip & Linter Güvenliği:** `cargo check --all-targets` ve `npm run check` komutlarının 0 hata üretmesi.

---

## 5. Risks & Mitigation

- **Risk:** Metot isimlerinde veya parametre deserialization yapısında yazım hataları.
  - _Çözüm:_ JSON-RPC metot isimleri enum veya sabit sabitlerle (`const`) sıkıca eşlenecektir.

---

## Planned vs As-Built Symbol Reconciliation

| Planned Symbol    | As-Built Symbol / File                            | Status       | Notes                                                                            |
| ----------------- | ------------------------------------------------- | ------------ | -------------------------------------------------------------------------------- |
| `src/cli/args.ts` | `ts-ipc/cli/commands/` & `ts-ipc/cli/registry.ts` | `SUPERSEDED` | Monolithic CLI argument parsing decomposed into modular commands                 |
| `RequestHandler`  | `scm_*` in `baoclaw-core/src/shared_client/`      | `SUPERSEDED` | Handlers decomposed across modular submodules (`catalog.rs`, `session.rs`, etc.) |
