# Plan 01: Rust Core Engine Performance, Native CLI & Observability

- **ID:** `2026-08-28-01`
- **Date:** `2026-08-28`
- **Area:** `baoclaw-core` (Rust)
- **Priority:** P0 (Kritik / High ROI)
- **Estimated Effort:** 1-2 Gün

---

## 1. Goal

`baoclaw-core` Rust binary'sini yalnızca arka planda çalışan pasif bir daemon olmaktan çıkarıp; `clap` ile bağımsız çalışabilen, `mimalloc` ile optimize edilmiş, `tracing` ile asenkron izlenebilen ve minimal binary boyutuna (`~12MB`) sahip endüstri standardı bir yerel motora dönüştürmek.

---

## 2. Scope

### Quick Wins (Minimum Efor ile Hemen Eklenebilecekler)

1. **`Cargo.toml` Release Profili:**
   - `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `panic = "abort"`, `strip = "symbols"`.
   - Binary boyutunu ~50MB'tan ~12-14MB'a indirme.
2. **`mimalloc` Global Allocator:**
   - Tokio ve SQLite altında yüksek eşzamanlı bellek parçalanmasını önleme ve %15-20 hız artışı.
3. **IPC Soket İzinleri & Güvenlik:**
   - Unix soket dosya izinlerini açıkça `0o600` (sadece sahibi okuyup yazabilir) olarak ayarlama.
   - Çoklu kullanıcı sunucularında yerel güvenlik açığını kapatma.

### Olmazsa Olmaz (Must-Have) İyileştirmeler

1. **`clap` (Derive) ile Yerel CLI & Subkomut Desteği:**
   - `baoclaw-core daemon [--cwd <path>] [--sandbox <mode>]` (mevcut daemon davranışı).
   - `baoclaw-core run <prompt>` (Node.js olmadan doğrudan Rust üzerinden tek komut çalıştırma).
   - `baoclaw-core doctor` (Rust seviyesinde API, SQLite, Sandbox teşhisleri).
   - `baoclaw-core team run <dag.json>` (`bao-team` binary'sini ana CLI altına alt komut olarak birleştirme).
2. **`tracing` & `tracing-subscriber` ile Yapılandırılmış Loglama:**
   - Dağınık `eprintln!` çağrılarının kaldırılması.
   - `RUST_LOG=baoclaw=debug` ve `--log-level` desteği.
   - Non-blocking dosya loglaması (`tracing-appender`) ve opsiyonel `--log-format json`.
3. **Zarif Kapanma (Graceful Shutdown) & WAL Flush:**
   - `SIGTERM` / `Ctrl+C` sinyalinde aktif oturumları diske yazma, SQLite `PRAGMA wal_checkpoint(TRUNCATE)` çalıştırma ve soketi temizleme.

---

## 3. Technical Implementation Details

### A. `Cargo.toml` Güncellemeleri

```toml
[dependencies]
clap = { version = "4.5", features = ["derive", "env"] }
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "json"] }
tracing-appender = "0.2"
mimalloc = { version = "0.1", default-features = false }

[profile.release]
opt-level = 3
lto = "thin"
codegen-units = 1
panic = "abort"
strip = "symbols"
```

### B. Global Allocator (`main.rs` & `lib.rs`)

```rust
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
```

### C. `clap` Komut Hiyerarşisi

```rust
#[derive(Parser)]
#[command(name = "baoclaw-core", version, about = "BaoClaw AI Core Engine & Local Runner")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,

    #[arg(long, default_value = "info")]
    pub log_level: String,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Run as a background daemon (default)
    Daemon {
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long)]
        sandbox: Option<String>,
    },
    /// Run a prompt directly without Node.js
    Run {
        prompt: String,
        #[arg(short, long)]
        model: Option<String>,
    },
    /// Run health checks and verify credentials
    Doctor,
    /// Execute a multi-agent team DAG
    Team {
        #[command(subcommand)]
        action: TeamCommands,
    },
}
```

---

## 4. Verification & Testing

1. **Boyut Testi:** `cargo build --release` sonrası `target/release/baoclaw-core` boyutunun <15MB olduğunu doğrula.
2. **Hafıza Testi:** Daemon 50 eşzamanlı istek aldığında bellek tüketimini ve RSS büyümesini gözlemle.
3. **Native Run:** `baoclaw-core run "Hello world"` komutunun daemon olmadan doğrudan modele ulaşıp yanıt döndürdüğünü doğrula.
4. **Soket İzinleri:** `ls -la /tmp/baoclaw-sockets/` ile soket izninin `srw-------` (0600) olduğunu doğrula.

---

## 5. Risks & Mitigation

- **Risk:** `panic = "abort"` ayarı bazı test fixture'larında testlerin crash olmasına yol açabilir.
  - _Çözüm:_ Sadece `[profile.release]` için aktif edilecek, `[profile.test]` default unwinding'de bırakılacak.
