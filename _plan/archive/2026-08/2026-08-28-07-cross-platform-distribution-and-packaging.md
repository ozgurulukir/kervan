# Plan 07: Cross-Platform Distribution & Packaging Standardization

- **ID:** `2026-08-28-07`
- **Date:** `2026-08-28`
- **Area:** Packaging & Distribution (Rust Core, CI/CD, Scripts)
- **Priority:** P1 (Dağıtım & Kullanılabilirlik)
- **Estimated Effort:** 1-2 Gün

---

## 1. Goal

BaoClaw'un Linux, macOS ve Windows ortamlarında tek komutla kurulabilmesini (`curl -fsSL ... | sh`), XDG Base Directory standartlarına tam uyumlu çalışmasını ve kabuk otomatik tamamlama (shell completions) desteği sunmasını sağlamak.

---

## 2. Scope

### Quick Wins (Minimum Efor ile Hemen Eklenebilecekler)

1. **Kabuk Otomatik Tamamlama (Shell Completions Generator):**
   - `baoclaw completion bash`, `baoclaw completion zsh`, `baoclaw completion fish` komutları ile dinamik tab tamamlama betikleri üretme.
2. **XDG Base Directory Standartları:**
   - Sabit `~/.baoclaw/` yerine:
     - Config: `$XDG_CONFIG_HOME/baoclaw/` (`~/.config/baoclaw/`)
     - Data & SQLite: `$XDG_DATA_HOME/baoclaw/` (`~/.local/share/baoclaw/`)
     - Logs & Sockets: `$XDG_RUNTIME_DIR/baoclaw/` veya `/tmp/baoclaw-sockets/`
     - _Geriye dönük uyumluluk:_ Eğer `~/.baoclaw/` mevcutsa öncelikli olarak kullanılmaya devam edilir.

### Olmazsa Olmaz (Must-Have) İyileştirmeler

1. **Çoklu Platform CI/CD Matrisi (`cargo-dist` & GitHub Actions):**
   - Linux (x86_64-unknown-linux-gnu, x86_64-unknown-linux-musl)
   - macOS (x86_64-apple-darwin, aarch64-apple-darwin / Apple Silicon)
   - Windows (x86_64-pc-windows-msvc)
   - Otomatik arşiv (`.tar.gz` / `.zip`) ve SHA256 checksum üretimi.
2. **Sağlamlaştırılmış Tek Satırlık Kurulum Betiği (`install.sh` / `baoclaw.sh`):**
   - İşletim sistemi ve mimariyi (`uname -sm`) otomatik tespit edip en uygun release binary'sini indiren, yetki kontrolleri yapan kurulum altyapısı.
3. **NPM Küresel Paketi (`npm i -g baoclaw`):**
   - `package.json` üzerinden `optionalDependencies` ile platform ikililerini yükleyen hafif NPM sarmalayıcısı.

---

## 3. Technical Implementation Details

### A. XDG Yol Çözümleme (`baoclaw-core/src/config.rs`)

```rust
pub fn resolve_config_dir() -> PathBuf {
    if let Ok(home) = std::env::var("BAOCLAW_HOME") {
        return PathBuf::from(home);
    }
    // Geriye dönük uyumluluk: ~/.baoclaw mevcutsa koru
    if let Some(home) = dirs::home_dir() {
        let legacy = home.join(".baoclaw");
        if legacy.exists() {
            return legacy;
        }
    }
    // XDG Standart Yolu
    dirs::config_dir()
        .map(|c| c.join("baoclaw"))
        .unwrap_or_else(|| PathBuf::from("/etc/baoclaw"))
}
```

### B. Clap Shell Completion Üretimi (`baoclaw-core/src/cli.rs`)

```rust
use clap_complete::{generate, shells::{Bash, Zsh, Fish}};

pub fn print_completion(shell: &str) {
    let mut cmd = CliArgs::command();
    match shell {
        "bash" => generate(Bash, &mut cmd, "baoclaw", &mut std::io::stdout()),
        "zsh" => generate(Zsh, &mut cmd, "baoclaw", &mut std::io::stdout()),
        "fish" => generate(Fish, &mut cmd, "baoclaw", &mut std::io::stdout()),
        _ => eprintln!("Unsupported shell: {}", shell),
    }
}
```

---

## 4. Verification & Testing

1. **XDG Doğrulama:** Temiz ortamda `~/.config/baoclaw/` dizininin doğru yapılandırıldığını doğrula.
2. **Completion Doğrulama:** `baoclaw completion zsh` çıktısının geçerli Zsh completion sentaksı ürettiğini test et.
3. **Kurulum Doğrulama:** `install.sh` betiğinin temiz bir Linux/macOS ortamında bağımlılıkları eksiksiz kurduğunu doğrula.

---

## 5. Risks & Mitigation

- **Risk:** Farklı platformlarda (Windows pathing, macOS gatekeeper) imzalama ve çalıştırma izinleri.
  - _Çözüm:_ Dağıtım betiklerinde `chmod +x` ve Windows için `.exe` uzantı kontrolleri eksiksiz uygulanacaktır.

---

## Planned vs As-Built Symbol Reconciliation

| Planned Symbol            | As-Built Symbol / File                       | Status       | Notes                                                                                                            |
| ------------------------- | -------------------------------------------- | ------------ | ---------------------------------------------------------------------------------------------------------------- |
| `baoclaw-core/src/cli.rs` | `baoclaw-core/src/main.rs` & `ts-ipc/cli.ts` | `SUPERSEDED` | CLI entrypoints consolidated into Rust daemon binary and TypeScript CLI; release documented in `docs/RELEASE.md` |
