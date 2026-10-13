# Plan 05: Unified Gateway SDK & DRY Consolidation

- **ID:** `2026-09-11-05`
- **Date:** `2026-09-11`
- **Area:** Multi-Channel Gateways, DRY / SSOT Consolidation (`ts-ipc`, `baoclaw-*`)
- **Priority:** P2 (Bakım Kolaylığı & Kod Tekrarı Azaltma)
- **Estimated Effort:** 2.5 Gün
- **Source:** Architectural Review AST Analysis (Telegram, WhatsApp ve Feishu arasında ~2.500 satırlık yinelenen komut ve izin onay kodu)

---

## 1. Goal (Hedef)

Mesajlaşma ağ geçitleri (`baoclaw-telegram`, `baoclaw-whatsapp`, `baoclaw-feishu`, `baoclaw-web`) arasında kopyalanarak çoğaltılmış komut yönlendirme (`commands.ts`), oturum yaşam döngüsü (`session.ts`) ve izin isteme onay akışı (`permission.ts`) mantığını ortak bir **Gateway SDK** katmanında toplamak. DRY ve SSOT ilkelerine bağlı kalarak ~2.500 satır yinelenen kodu temizlemek ve yeni kanal entegrasyonu (Discord, Slack vb.) süresini dakikalara indirmek.

---

## 2. Scope & Target Areas (Kapsam ve Dosya Dağılımı)

### 2.1 Tekrarlanan Alanlar (`ast-sql` Bulguları)

1. **Slash Komutları (`commands.ts`):**
   - `baoclaw-whatsapp/src/commands.ts`: 1.109 satır
   - `baoclaw-feishu/src/commands.ts`: 880 satır
   - `baoclaw-telegram/src/commands.ts`: 513 satır
   - _Tekrar:_ `/tools`, `/model`, `/compact`, `/history`, `/search`, `/export`, `/abort`, `/git`, `/diff`, `/commit`, `/cron`, `/spec`, `/tasks` komutları her pakette aynı IPC isteklerini yapmakta ve yalnızca metin formatlaması (Markdown vs HTML vs WhatsApp bold) farklılaşmaktadır.
2. **İzin İsteme Akışı (`permission.ts`):**
   - `baoclaw-feishu/src/permission.ts`: 353 satır
   - `baoclaw-whatsapp/src/permission.ts`: 321 satır
   - `baoclaw-telegram/src/permission.test.ts` / `handlers.ts`: ~200 satır
   - _Tekrar:_ `EngineEvent::PermissionRequest` olayını yakalama, interaktif buton/mesaj basma, zaman aşımı (timeout) yönetimi ve `permissionResponse` gönderme döngüsü her üç gateway'de de baştan yazılmıştır.
3. **Oturum Yönetimi (`session.ts`):**
   - WhatsApp'ta gelişmiş `SessionManager` durum makinesi bulunurken, Telegram ve Feishu'da ad-hoc değişkenler bulunmaktadır.

### 2.2 Hedeflenen Ortak SDK Mimarisi (`ts-ipc/src/gateway/`)

```text
ts-ipc/src/gateway/
├── index.ts               # Dışa aktarılan Gateway SDK
├── sessionManager.ts      # Reconnect, durum makinesi ve oturum izolasyonu
├── commandBridge.ts       # Tüm slash komutlarının IPC çağrılarını yöneten çekirdek
├── permissionBridge.ts    # İzin onay döngüsü, zaman aşımı ve kontrol kanalı yönetimi
└── formatters/            # Çıktı formatlayıcı adaptörler
    ├── plain.ts           # Düz metin adaptörü
    ├── markdown.ts        # Standart Markdown (CLI, Web, Feishu)
    ├── telegramHtml.ts    # Telegram HTML etiket adaptörü (<b>, <code>)
    └── whatsappText.ts    # WhatsApp format adaptörü (*bold*, _italic_)
```

---

## 3. Technical Implementation Details (Teknik Tasarım)

### 3.1 Soyut `GatewayCommandBridge`

```typescript
// ts-ipc/src/gateway/commandBridge.ts
import type { IpcClient } from "../client.js";

export interface ChannelFormatter {
  bold: (text: string) => string;
  code: (text: string) => string;
  codeBlock: (text: string, lang?: string) => string;
  link: (text: string, url: string) => string;
}

export class GatewayCommandBridge {
  constructor(
    private client: IpcClient,
    private formatter: ChannelFormatter,
  ) {}

  async handleTools(): Promise<string> {
    const result = await this.client.request<{
      tools: Array<{ name: string; description: string }>;
    }>("listTools");
    let out = `${this.formatter.bold("Kayıtlı Araçlar")} (${result.tools.length}):\n\n`;
    for (const t of result.tools) {
      out += `• ${this.formatter.code(t.name)}: ${t.description}\n`;
    }
    return out;
  }

  async handleGitStatus(cwd?: string): Promise<string> {
    const res = await this.client.request<{
      branch: string;
      clean: boolean;
      diff_stat: string;
    }>("gitStatus", { cwd });
    return `Dal: ${this.formatter.code(res.branch)}\nDurum: ${res.clean ? "Temiz" : "Değişiklik var"}\n${res.diff_stat}`;
  }
}
```

### 3.2 İnce Ağ Geçidi Entegrasyonu (Gateway Thin Wrapper)

```typescript
// baoclaw-telegram/src/commands.ts (YENİ - ~50 satır)
import {
  GatewayCommandBridge,
  telegramHtmlFormatter,
} from "baoclaw-ipc/gateway";

export function createTelegramCommands(client: IpcClient) {
  return new GatewayCommandBridge(client, telegramHtmlFormatter);
}
```

---

## 4. Verification & Testing (Doğrulama ve Testler)

1. **Birim Testleri (`ts-ipc/gateway/*.test.ts`):**
   - Ortak `GatewayCommandBridge` için tek bir kapsamlı test takımı yazılır.
   - Farklı formatlayıcıların (Telegram HTML, WhatsApp text) çıktı doğrulaması yapılır.
2. **Ağ Geçidi Regresyon Testleri:**
   ```bash
   npm run test --workspace=baoclaw-telegram
   npm run test --workspace=baoclaw-whatsapp
   npm run test --workspace=baoclaw-feishu
   npm run typecheck
   ```
3. **Kod Azaltım Metriği:**
   - Gateway `commands.ts` dosyalarının toplam satır sayısının **2.500 satırdan 300 satırın altına** inmesi.

---

## 5. Risks & Mitigation (Riskler ve Azaltma)

- **Risk:** Her mesajlaşma platformunun kendine has kısıtlamaları (Telegram 4096 karakter limiti, WhatsApp buton eksikliği, Feishu kart arayüzü).
- **Önlem:** Formatlayıcı ve onay köprüsü, platforma özel callback hook'ları (`onInteractiveCard`, `onSplitChunk`) ile genişletilebilir (open-closed principle) tasarlanacaktır.

---

## 6. Execution & Progress Log (Uygulama Log'u)

| Tarih / Saat     | Adım                     | Değiştirilen Dosyalar     | Durum      | Açıklama                                                                                                                                                                      |
| :--------------- | :----------------------- | :------------------------ | :--------- | :---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 2026-09-11 15:35 | 1. Mimari Tasarım        | `_plan/2026-09-11-05-...` | TAMAMLANDI | Ortak SDK ve formatlayıcı mimarisi modellendi.                                                                                                                                |
| 2026-09-11 16:40 | 2. Gateway SDK Çekirdeği | `ts-ipc/gateway/*`        | TAMAMLANDI | `types.ts`, formatters (`plain`, `markdown`, `telegramHtml`, `whatsappText`), `sessionManager`, `permissionBridge`, `commandBridge` ve testleri eklendi.                      |
| 2026-09-11 17:00 | 3. Telegram Göçü         | `baoclaw-telegram/src/*`  | TAMAMLANDI | Telegram onay köprüsü ortak SDK'ya bağlandı, 38/38 test geçti.                                                                                                                |
| 2026-09-11 17:15 | 4. Feishu Göçü           | `baoclaw-feishu/src/*`    | TAMAMLANDI | Feishu `permission.ts` ve `commands.ts` (880 -> 184 satır) ortak SDK'ya taşındı, 40/40 test geçti.                                                                            |
| 2026-09-11 17:20 | 5. WhatsApp Göçü         | `baoclaw-whatsapp/src/*`  | TAMAMLANDI | WhatsApp `permission.ts` ve `commands.ts` (1109 -> 180 satır) ortak SDK'ya taşındı, 64/64 test geçti.                                                                         |
| 2026-09-11 17:23 | 6. Doğrulama & Regresyon | Tüm çalışma alanları      | TAMAMLANDI | `npm run test` (tüm workspace'ler), `npm run typecheck` (0 hata), `cargo test` (1133 test), `cargo clippy` & `fmt` tamamen temiz geçti. Toplam 2.270+ satır kopya kod elendi. |
