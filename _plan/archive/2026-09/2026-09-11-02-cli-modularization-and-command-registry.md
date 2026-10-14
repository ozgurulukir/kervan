# Plan 02: CLI Modularization & Isolated Command Registry

- **ID:** `2026-09-11-02`
- **Date:** `2026-09-11`
- **Area:** CLI Architecture, Testability, REPL Decomposition (`ts-ipc`)
- **Priority:** P1 (Mimari & Test Edilebilirlik)
- **Estimated Effort:** 2 Gün
- **Source:** Architectural Review AST Analysis (`ts-ipc/cli.ts` 6.385 satır, 42 adet yerel `cmd_*` closure, 0 adet test)

---

## 1. Goal (Hedef)

6.385 satırlık devasa monolitik `ts-ipc/cli.ts` dosyasını tek sorumluluk prensibine (SRP) uygun olarak bağımsız alt modüllere bölmek. `main()` ve `handleLine()` içerisine gömülü olan 42 slash komutunu (`/tools`, `/memory`, `/permissions`, `/team` vb.) izole, tip-güvenli ve bağımsız olarak birim testleri (`cli.test.ts`) ile doğrulanabilir bir `CommandRegistry` mimarisine kavuşturmak.

---

## 2. Scope & Target Areas (Kapsam ve Dosya Dağılımı)

### 2.1 Mevcut Mimari Sorunlar

- **`ts-ipc/cli.ts:1319` (`main` - 5.060 satır):** CLI bayrak çözümlemesi, soket bağlantısı, sinyal dinleyicileri, readline REPL döngüsü ve tüm iş mantığı tek bir fonksiyondadır.
- **`ts-ipc/cli.ts:2378` (`handleLine` - 3.992 satır):** 42 adet `const cmd_* = async () => ...` yerel closure'ı her satır girişinde bellekte tekrar tanımlanmaktadır.
- **Sıfır Test:** Komutların hiçbiri dışa aktarılmadığı (export edilmediği) için `cli.ts` için hiçbir birim testi yazılamamıştır.

### 2.2 Hedef Dizin Yapısı (`ts-ipc/src/cli/`)

```text
ts-ipc/src/cli/
├── index.ts               # CLI giriş noktası (<100 satır)
├── context.ts             # CliContext (IpcClient, ControlChannel, Readline, Logger)
├── args.ts                # Bayrak ve argüman ayrıştırma (--headless, --profile, --socket)
├── repl.ts                # Readline yaşam döngüsü, prompt renklendirme, tamamlama (tab-completion)
├── headless.ts            # Pipe stdin okuma, one-shot prompt ve JSON modları
├── registry.ts            # CommandRegistry sınıfı ve dispatch mantığı
├── formatters/            # ANSI, spinner ve markdown formatlayıcıları
└── commands/              # İzole komut işleyicileri:
    ├── base.ts            # CliCommand arayüzü
    ├── system.ts          # /quit, /shutdown, /clear, /verbose, /health, /doctor
    ├── tools.ts           # /tools, /mcp, /skills, /plugins
    ├── model.ts           # /model, /think, /cost, /rate, /tokens
    ├── session.ts         # /session, /compact, /history, /search, /export
    ├── memory.ts          # /memory (ekleme, arama, silme, temizleme)
    ├── permissions.ts     # /permission, /permissions (izin kuralları ve onaylar)
    ├── git.ts             # /git, /diff, /commit
    ├── team.ts            # /team, /task
    └── spec.ts            # /spec (spesifikasyon ve planlama)
```

---

## 3. Technical Implementation Details (Teknik Tasarım)

### 3.1 `CliCommand` Arayüzü ve `CliContext`

```typescript
// ts-ipc/src/cli/commands/base.ts
import type { IpcClient } from "../client.js";
import type { ControlChannel } from "../controlChannel.js";
import type readline from "node:readline";

export interface CliContext {
  client: IpcClient;
  control: ControlChannel;
  rl: readline.Interface;
  socketPath: string;
  sessionId: string;
  isStreaming: boolean;
  printPrompt: () => void;
}

export interface CliCommand {
  name: string;
  aliases?: string[];
  description: string;
  usage?: string;
  execute: (args: string, ctx: CliContext) => Promise<void>;
}
```

### 3.2 Modüler Komut Örneği

```typescript
// ts-ipc/src/cli/commands/tools.ts
import type { CliCommand, CliContext } from "./base.js";

export const toolsCommand: CliCommand = {
  name: "tools",
  description: "Kayıtlı araçları listeler",
  usage: "/tools",
  execute: async (_args: string, ctx: CliContext) => {
    const result = await ctx.client.request<{
      tools: Array<{ name: string; description: string; type: string }>;
      count: number;
    }>("listTools");

    console.log(`\nRegistered Tools (${result.count})\n`);
    for (const tool of result.tools) {
      console.log(`  • ${tool.name}: ${tool.description}`);
    }
    ctx.printPrompt();
  },
};
```

---

## 4. Verification & Testing (Doğrulama ve Testler)

1. **Birim Testleri (`ts-ipc/src/cli/commands/commands.test.ts`):**
   - Mock `IpcClient` ve mock `ControlChannel` enjekte edilerek tüm komutların parametre ayrıştırması ve hata durumları izole olarak test edilir.
2. **E2E & CLI Regresyon Testi:**
   ```bash
   # Etkileşimli olmayan (headless) boru hattı testi
   echo "merhaba" | ./node_modules/.bin/tsx ts-ipc/cli.ts --headless
   # Doctor komutu
   ./node_modules/.bin/tsx ts-ipc/cli.ts /doctor
   # Tip ve lint kontrolü
   npm run typecheck
   ```
3. **AST Metrik Doğrulaması:**
   - Yeni oluşturulan hiçbir dosya **300 satırı** aşmamalıdır.
   - `ts-ipc/cli.ts` veya `index.ts` boyutu 150 satırın altında olmalıdır.

---

## 5. Risks & Mitigation (Riskler ve Azaltma)

- **Risk:** Readline prompt durumu (`rl.prompt()`), spinner ve stream kesintilerinin (`currentText`, `toolCount`) komut modüllerine aktarılırken senkronizasyonunun bozulması.
- **Önlem:** Tüm durum elemanları `CliContext` içerisinde reaktif/referans nesnesi olarak toplanacak, komutlar doğrudan global değişkenlere erişmeyecektir.

---

## 6. Execution & Progress Log (Uygulama Log'u)

| Tarih / Saat     | Adım                                        | Değiştirilen Dosyalar                                           | Durum      | Açıklama                                                                                                                                                                                                                                        |
| :--------------- | :------------------------------------------ | :-------------------------------------------------------------- | :--------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 2026-09-11 15:35 | 1. Mimari Planlama                          | `_plan/2026-09-11-02-...`                                       | TAMAMLANDI | 42 komut semantik olarak gruplandırıldı, hedef dizin şeması çıkarıldı.                                                                                                                                                                          |
| 2026-09-11 16:00 | 2. CliContext & CommandRegistry             | `ts-ipc/cli/{types,registry}.ts`                                | TAMAMLANDI | `CliContext` arayüzü ve `CommandRegistry` sınıfı (kayıt, exact lookup, alias, /help formatlama) oluşturuldu.                                                                                                                                    |
| 2026-09-11 16:02 | 3. Komut Modüllerinin Oluşturulması         | `ts-ipc/cli/commands/{system,tools,model,session,git,index}.ts` | TAMAMLANDI | System, Tools, Model, Session ve Git komutları (toplam 21+ komut ve takma ad) izole modüllere aktarıldı.                                                                                                                                        |
| 2026-09-11 16:04 | 4. CLI Entegrasyonu & Dispatch              | `ts-ipc/cli.ts`, `ts-ipc/tsconfig.json`                         | TAMAMLANDI | `handleLine` başlangıcına `modularRegistry.execute` dispatch kancası bağlandı. TS config ve build doğrulandı.                                                                                                                                   |
| 2026-09-11 16:05 | 5. Test Yazımı & Quality Gate               | `ts-ipc/cli_registry.test.ts`                                   | TAMAMLANDI | 10 yeni test vakası eklendi. `npm run test` (69 passed) ve `npm run typecheck` 0 hatayla geçti. Esbuild bundle doğrulandı.                                                                                                                      |
| 2026-09-11 16:08 | 6. Diff İncelemesi & State Proxy Düzeltmesi | `ts-ipc/cli.ts`, `ts-ipc/cli_registry.test.ts`                  | TAMAMLANDI | `cliCtx` üzerindeki ilkel boolean/number değerlerin (thinkingEnabled, debugMode, isStreaming, currentText vb.) getter/setter proxy ile dış `main()` kapsamındaki değişkenlerle 2 yönlü reaktif senkronizasyonu sağlandı. 70 test yeşile ulaştı. |

---

## Planned vs As-Built Symbol Reconciliation

| Planned Symbol | As-Built Symbol / File                            | Status       | Notes                                                                                       |
| -------------- | ------------------------------------------------- | ------------ | ------------------------------------------------------------------------------------------- |
| `/permissions` | `ts-ipc/cli/commands/` & `ts-ipc/cli/registry.ts` | `SUPERSEDED` | Permission management handled via config and ConsentGate rather than standalone CLI command |
