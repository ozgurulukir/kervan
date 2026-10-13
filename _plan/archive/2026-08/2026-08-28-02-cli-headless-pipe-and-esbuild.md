# Plan 02: CLI Headless/Pipe Execution, Bundling & Doctor Diagnostics

- **ID:** `2026-08-28-02`
- **Date:** `2026-08-28`
- **Area:** `ts-ipc` / `cli.ts` (TypeScript CLI)
- **Priority:** P0 (Kritik / High ROI)
- **Estimated Effort:** 1-2 Gün

---

## 1. Goal

Terminal CLI (`baoclaw`) deneyimini salt interaktif bir sohbet arayüzünden çıkarıp; Unix pipe akışlarını destekleyen, CI/CD pipeline'larında çalışabilen, anında (<50ms) açılan ve yerleşik sistem sağlığı kontrolü (`doctor`) sunan endüstri standardı bir CLI aracına dönüştürmek.

---

## 2. Scope

### Quick Wins (Minimum Efor ile Hemen Eklenebilecekler)

1. **`esbuild` ile Tek Dosya Paketleme (Cold-Start Hızlandırma):**
   - `ts-ipc` altında `npm run build` ile `dist/baoclaw.cjs` üretilmesi.
   - `install.sh` içindeki launcher scriptinin `npx tsx` yerine `node "$BAOCLAW_HOME/dist/baoclaw.cjs"` çalıştırması.
   - Başlatma gecikmesinin 1.2 saniyeden <40ms'ye indirilmesi.
2. **TTY ve Pipe Algılama (`process.stdin.isTTY`):**
   - Stdin terminal değilse (`git diff | baoclaw "mesaj yaz"`) veriyi buffer'a toplayıp otomatik prompt olarak iletme.
   - Stdout terminal değilse ANSI kaçış karakterlerini, ekran temizlemeyi (`\x1b[2J`) ve logo çizimini devre dışı bırakma.
3. **Standart Unix Çıkış Kodları (Exit Codes):**
   - Başarılı tamamlama: `0`
   - Model / Araç / Çalışma hatası: `1`
   - Geçersiz parametre / Argüman hatası: `2`
   - `SIGINT` / `Ctrl+C`: `130`

### Olmazsa Olmaz (Must-Have) İyileştirmeler

1. **Tek Seferlik (One-Shot) Komut Desteği (`baoclaw -p "prompt"` veya `baoclaw "prompt"`):**
   - Argüman olarak prompt verildiğinde REPL başlatmadan doğrudan sorguyu yürütüp sonucu stdout'a akıtma ve çıkış yapma.
2. **`baoclaw doctor` Teşhis Komutu:**
   - [x] Rust çekirdeği binary kontrolü
   - [x] Arka plan daemon soket bağlantısı ve ping testi
   - [x] Aktif model profili ve API anahtarı testi
   - [x] SQLite bellek veritabanı bütünlüğü
   - [x] Bubblewrap / Docker sandbox hazır olma durumu
3. **Yapılandırılmış Çıktı Modu (`--json` & `--output-format`):**
   - Sonucu saf metin veya JSON (`{ text, usage: { prompt_tokens, completion_tokens, cost }, tools_used }`) olarak döndürme.
4. **`NO_COLOR` & Secret Maskeleme:**
   - `NO_COLOR=1` veya `TERM=dumb` olduğunda tüm renkleri kapatma.
   - Terminale veya loglara yazılan metinlerde `sk-...`, `Bearer ...`, API anahtarlarını otomatik `[REDACTED]` yapma.

---

## 3. Technical Implementation Details

### A. CLI Argüman ve Pipe İşleme Akışı (`cli.ts`)

```typescript
async function main() {
  const isInputPiped = !process.stdin.isTTY;
  const isOutputPiped = !process.stdout.isTTY;
  const args = process.argv.slice(2);

  // 1. Doctor komutu
  if (args[0] === "doctor") {
    await runDoctorCheck();
    process.exit(0);
  }

  // 2. Pipe girdisi veya Tek Seferlik Prompt tespiti
  let initialPrompt = "";
  if (isInputPiped) {
    initialPrompt = await readAllStdin();
  }
  const positionalPrompt = args.filter((a) => !a.startsWith("-")).join(" ");
  if (positionalPrompt) {
    initialPrompt = initialPrompt
      ? `${initialPrompt}\n\n${positionalPrompt}`
      : positionalPrompt;
  }

  // 3. Headless / One-Shot Mod
  if (initialPrompt.trim().length > 0) {
    await executeOneShot(initialPrompt, { json: args.includes("--json") });
    process.exit(0);
  }

  // 4. Standart İnteraktif REPL (Sadece TTY ortamında)
  await startInteractiveRepl();
}
```

### B. `esbuild` Entegrasyonu (`ts-ipc/package.json`)

```json
{
  "scripts": {
    "build": "esbuild cli.ts --bundle --platform=node --target=node18 --outfile=dist/baoclaw.cjs --external:mammoth --external:pdf-parse",
    "start": "node dist/baoclaw.cjs"
  }
}
```

---

## 4. Verification & Testing

1. **Pipe Testi:** `echo "Say 42" | baoclaw` komutunun ekranda sadece cevabı üretip 0 koduyla çıktığını doğrula.
2. **One-Shot Testi:** `baoclaw "1+1 kaç eder?"` komutunun REPL açmadan doğrudan cevabı yazdırdığını doğrula.
3. **JSON Testi:** `baoclaw "selam" --json | jq .` ile geçerli JSON çıktısı alındığını doğrula.
4. **Hız Testi:** `time baoclaw --version` süresinin <50ms olduğunu doğrula.
5. **Doctor Testi:** `baoclaw doctor` komutunun tüm bileşenleri yeşil/kırmızı tiklerle raporladığını doğrula.

---

## 5. Risks & Mitigation

- **Risk:** Dinamik modüller (`pdf-parse`, `mammoth`) esbuild ile bundle edilirken CJS/ESM hatası verebilir.
  - _Çözüm:_ Bu bağımlılıklar `--external` olarak işaretlenip runtime'da dinamik import edilmeye devam edilecek.
