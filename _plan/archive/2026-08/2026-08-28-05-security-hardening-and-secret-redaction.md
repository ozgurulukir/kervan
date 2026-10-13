# Plan 05: Security Hardening, Secret Redaction & Sandbox Boundaries

- **ID:** `2026-08-28-05`
- **Date:** `2026-08-28`
- **Area:** Security (Rust Core, IPC, Tools, Gateways)
- **Priority:** P0 (Kritik Güvenlik)
- **Estimated Effort:** 1-2 Gün

---

## 1. Goal

BaoClaw sisteminin güvenlik sınırlarını güçlendirmek; hassas API anahtarlarının ve kimlik bilgilerinin loglara veya terminale sızmasını (leak) engellemek, IPC soketini yerel saldırılara karşı izole etmek ve riskli bash komutlarına karşı emniyet kalkanı oluşturmak.

---

## 2. Scope

### Quick Wins (Minimum Efor ile Hemen Eklenebilecekler)

1. **Merkezi Secret Redaction (Hassas Bilgi Maskeleme):**
   - Rust motoru ve TS CLI çıktılarında regex filtresi: `sk-[a-zA-Z0-9_-]{20,}`, `Bearer [a-zA-Z0-9_\-\.]{20,}`, `ghp_[a-zA-Z0-9]{36}` pattern'lerinin otomatik `[REDACTED_SECRET]` yapılması.
2. **Soket Dosyası İzinleri:**
   - Soket oluşturulurken `0o600` izninin zorunlu kılınması; `~/.baoclaw/config.json` dosyasının izinlerinin `0o600` yapılması.
3. **Sandbox Ortam Değişkeni Temizliği:**
   - Sandbox (bwrap/docker) içinde bash çalıştırılırken `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `BRAVE_API_KEY` gibi değişkenlerin alt sürece aktarılmasının engellenmesi (sanitization).

### Olmazsa Olmaz (Must-Have) İyileştirmeler

1. **Tehlikeli Komut Emniyet Kalkanı (Destructive Command Gate):**
   - [permissions/gate.rs](file:///home/aristo/Projects/BaoClaw-personal/baoclaw-core/src/permissions/gate.rs) içinde `rm -rf /`, `mkfs`, `dd if=`, `git push --force`, `curl ... | bash` gibi yıkıcı komutlar için ekstra kırmızı uyarı ve açık kullanıcı onayı (`Y/N`) zorunluluğu.
2. **Atomic PID Lockfile:**
   - Daemon başlatılırken `baoclaw.lock` dosyası üzerinde `flock` alınarak aynı anda birden fazla daemon başlatılmasının ve port/soket yarış koşullarının (race condition) engellenmesi.
3. **Gateway İstek Sınırlama (Rate-Limiting):**
   - Telegram, WhatsApp ve Feishu ağ geçitlerinde kullanıcı/chat bazlı IP/ID rate-limiting ile DoS ve API maliyet patlamalarının önlenmesi.

---

## 3. Technical Implementation Details

### A. Secret Redactor Fonksiyonu (`utils/security.rs` & `ts-ipc/security.ts`)

```rust
pub fn redact_secrets(input: &str) -> String {
    static SECRET_REGEX: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(|| {
        regex::Regex::new(r"(?i)(sk-[a-zA-Z0-9_\-]{20,}|bearer\s+[a-zA-Z0-9_\-\.]{20,}|ghp_[a-zA-Z0-9]{36}|xox[baprs]-[a-zA-Z0-9_\-]{10,})").unwrap()
    });
    SECRET_REGEX.replace_all(input, "[REDACTED]").to_string()
}
```

### B. Sandbox Ortam Değişkeni Temizleme (`engine/sandbox.rs`)

```rust
const FORBIDDEN_ENV_KEYS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "BRAVE_SEARCH_API_KEY",
    "FEISHU_APP_SECRET",
    "TELEGRAM_BOT_TOKEN"
];

for key in FORBIDDEN_ENV_KEYS {
    cmd.env_remove(key);
}
```

---

## 4. Verification & Testing

1. **Sızıntı Testi:** Bir tool çıktısında `sk-ant-api03-xxxx` döndüğünde log ve terminalde `[REDACTED]` göründüğünü doğrula.
2. **Sandbox İzolasyon Testi:** Sandboxed bash içinde `env` çalıştırıldığında `ANTHROPIC_API_KEY`'in görünmediğini doğrula.
3. **Yıkıcı Komut Testi:** `rm -rf /` çağrıldığında izin kapısının otomatik engelleme / onay isteme kararı ürettiğini doğrula.

---

## 5. Risks & Mitigation

- **Risk:** Regex filtreleme çok büyük dosya içeriklerinde hafif CPU gecikmesi yaratabilir.
  - _Çözüm:_ Sadece dışa aktarılan IPC olayları ve loglama kanalları filtrelenecek, motor içi ham bellek taranmayacak.
