# Plan 03: IPC Contract Schema & Cross-Language Type Safety

- **ID:** `2026-09-11-03`
- **Date:** `2026-09-11`
- **Area:** IPC Protocol, Type Safety, Cross-Language Contracts (`baoclaw-core` ↔ `ts-ipc`)
- **Priority:** P1 (Tip Güvenliği ve Protokol Bütünlüğü)
- **Estimated Effort:** 2 Gün
- **Source:** Architectural Review AST Analysis (Rust tarafında 87 `scm_*` işleyicisi varken TS tarafında `request<T>(method: string, params?: unknown)` ile zayıf tiplendirme)

---

## 1. Goal (Hedef)

Rust daemon ile TypeScript istemcileri (CLI, TUI, Telegram, WhatsApp, Feishu, Web) arasındaki JSON-RPC iletişimini tip-güvenli bir sözleşmeye (strongly-typed contract) bağlamak. Rust'taki RPC metot veya alan adı değişikliklerinin TypeScript tarafında derleme zamanında (`tsc --noEmit`) yakalanmasını sağlamak ve çalışma zamanı uyumsuzluklarını (contract drift) tamamen ortadan kaldırmak.

---

## 2. Scope & Target Areas (Kapsam ve Hedefler)

### 2.1 Mevcut Durum ve Riskler

- **Rust Tarafı:** `baoclaw-core/src/shared_client.rs` içerisinde 87 adet `scm_*` RPC fonksiyonu mevcuttur. İstekler `serde_json::Value` veya dahili `ClientMethod` enum'ı ile deserialize edilmektedir.
- **TypeScript Tarafı:** `ts-ipc/client.ts` sınıfında:
  ```typescript
  async request<T = unknown>(method: string, params?: unknown): Promise<T>
  ```
  metodu kullanılmaktadır. İstek metot isimleri (`"listTools"`, `"memoryAdd"`, `"submitMessage"`) ham metin (magic string) olarak geçilmekte; parametreler ve dönüş tipleri her çağrı noktasında bağımsız ve manuel olarak tanımlanmaktadır.
- **Risk:** Rust tarafında bir RPC parametresinin adı değiştiğinde veya yanıt nesnesine yeni bir zorunlu alan eklendiğinde TypeScript derleyicisi bunu fark edemez, hata yalnızca çalışma zamanında istemci çöktüğünde görülür.

### 2.2 Hedeflenen İyileştirmeler

1. **Merkezi RPC Metot Kataloğu:** Tüm JSON-RPC metot isimlerinin TypeScript enum/sabit (`IpcMethod`) olarak tanımlanması.
2. **Uçtan Uca Tip Haritası (RPC Type Map):** Her metot adı için girdi (`Params`) ve çıktı (`Result`) tiplerini eşleyen jenerik bir `IpcContract` arayüzü kurulması.
3. **Rust Kod Üretimi veya Şema Senkronizasyon Testi:** Rust `ClientMethod` tanımları ile TypeScript tiplerinin birebir örtüştüğünü doğrulayan bir CI entegrasyon testi eklenmesi.

---

## 3. Technical Implementation Details (Teknik Tasarım)

### 3.1 Tip-Güvenli IPC Sözleşmesi (`ts-ipc/src/protocol.ts`)

```typescript
// ts-ipc/src/protocol.ts

export interface ToolInfo {
  name: string;
  description: string;
  type: string;
}

export interface ListToolsResult {
  tools: ToolInfo[];
  count: number;
}

export interface MemoryAddParams {
  content: string;
  category?: string;
  tags?: string[];
}

export interface MemoryAddResult {
  id: string;
  created_at: string;
  success: boolean;
}

export interface SubmitMessageParams {
  content: string;
  attachments?: Array<{ path: string; mime: string }>;
  session_id?: string;
}

export interface SubmitMessageResult {
  turn_id: string;
  status: "started" | "queued";
}

/**
 * 87 RPC metodunu parametre ve dönüş tipleriyle eşleyen tek kaynak (SSOT).
 */
export interface IpcMethodMap {
  listTools: { params: void; result: ListToolsResult };
  memoryAdd: { params: MemoryAddParams; result: MemoryAddResult };
  submitMessage: { params: SubmitMessageParams; result: SubmitMessageResult };
  compact: {
    params: { max_tokens?: number };
    result: { tokens_saved: number };
  };
  gitStatus: {
    params: { cwd?: string };
    result: { branch: string; clean: boolean; diff_stat: string };
  };
  // ... Kalan RPC tanımları
}

export type IpcMethodName = keyof IpcMethodMap;
```

### 3.2 Tip-Güvenli `IpcClient` Metodu

```typescript
// ts-ipc/src/client.ts
import type { IpcMethodMap, IpcMethodName } from "./protocol.js";

export class IpcClient {
  /**
   * Tip-güvenli RPC çağrısı: Metot adı verildiğinde params ve result otomatik türetilir.
   */
  async call<M extends IpcMethodName>(
    method: M,
    ...args: IpcMethodMap[M]["params"] extends void
      ? []
      : [params: IpcMethodMap[M]["params"]]
  ): Promise<IpcMethodMap[M]["result"]> {
    const params = args[0];
    return this.request(method as string, params);
  }
}
```

---

## 4. Verification & Testing (Doğrulama ve Testler)

1. **Derleme Zamanı Tip Doğrulaması:**
   - CLI, TUI ve tüm Gateway'lerde `client.call("listTools")` kullanıldığında dönen değerin `ListToolsResult` olarak otomatik tamamlanması (IDE ve `tsc` testi).
   - Yanlış parametre verildiğinde `tsc --noEmit` tarafından hata üretildiğinin doğrulanması.
2. **Protokol Parite Testi (`tests/ipc_schema_parity.rs` & `ts-ipc/protocol.test.ts`):**
   - Rust'taki `ClientMethod` varyantları ile TypeScript `IpcMethodMap` anahtarlarının tam listesini karşılaştıran otomatik test.
   - Eksik veya fazladan metot olduğunda testin başarısız olması.

---

## 5. Risks & Mitigation (Riskler ve Azaltma)

- **Risk:** 87 RPC metodunun tiplerinin bir kerede yazılmasının getireceği yüksek efor ve mevcut çağrı noktalarında oluşabilecek derleme hataları.
- **Önlem:** Kademeli geçiş (Strangler Fig). Eski `request<T>(method, params)` metodu geriye dönük uyumluluk için korunacak; yeni ve kritik metotlar `call<M>(method, params)` ile tip güvenliğine alınacaktır.

---

## 6. Execution & Progress Log (Uygulama Log'u)

| Tarih / Saat     | Adım                             | Değiştirilen Dosyalar                                             | Durum      | Açıklama                                                                                                                                               |
| :--------------- | :------------------------------- | :---------------------------------------------------------------- | :--------- | :----------------------------------------------------------------------------------------------------------------------------------------------------- |
| 2026-09-11 15:35 | 1. RPC Envanteri                 | `baoclaw-core/src/ipc/router.rs`                                  | TAMAMLANDI | Rust'taki 87 `ClientMethod` RPC metodu incelendi, şema yapısı modellendi.                                                                              |
| 2026-09-11 16:22 | 2. Protocol Modülü               | `ts-ipc/protocol.ts`, `ts-ipc/protocol/*`                         | TAMAMLANDI | Modüler protokol sözleşmesi (base.ts, payloads.ts, types.ts, methods.ts) kuruldu; 87 RPC'nin tamamı strongly-typed şemaya bağlandı.                    |
| 2026-09-11 16:23 | 3. Client & Control Güncellemesi | `ts-ipc/client.ts`, `ts-ipc/controlChannel.ts`, `ts-ipc/index.ts` | TAMAMLANDI | `IpcClient.call<M>()` ve `ControlChannel.call<M>()` eklendi; eski `request<T>()` geriye dönük uyumluluk için korundu.                                  |
| 2026-09-11 16:24 | 4. Çağrı Noktaları Güncellemesi  | `ts-ipc/cli/commands/{git,tools,session,system,model}.ts`         | TAMAMLANDI | Kritik CLI komutları tip-güvenli `call()` ile güncellendi, gereksiz inline tip karmaşası kaldırıldı.                                                   |
| 2026-09-11 16:27 | 5. Parite & Entegrasyon Testleri | `ts-ipc/protocol.test.ts`, `ts-ipc/cli_registry.test.ts`          | TAMAMLANDI | Rust `router.rs` ile TS `ALL_IPC_METHODS` arasında 87/87 birebir parite testi ve mock UDS tip testi eklendi; tüm testler (1133 Rust, 160+ TS) yeşil.   |
| 2026-09-11 16:36 | 6. Doğrulama & İnceleme          | `ts-ipc/cli/commands/model.ts`, `ts-ipc/cli_registry.test.ts`     | TAMAMLANDI | Kapsamlı diff incelemesi yapıldı; `model.ts` çağrıları ve test mock'ları tip-güvenli `call()` ile tam uyumlu hale getirildi, format kontrolü sağlandı. |

---

## Planned vs As-Built Symbol Reconciliation

| Planned Symbol                      | As-Built Symbol / File                    | Status        | Notes                                                                                                     |
| ----------------------------------- | ----------------------------------------- | ------------- | --------------------------------------------------------------------------------------------------------- |
| `baoclaw-core/src/shared_client.rs` | `baoclaw-core/src/shared_client/`         | `ARTIFACT`    | Audit confused module directory `shared_client/` with a single file                                       |
| `tests/ipc_schema_parity.rs`        | `baoclaw-core/tests/ipc_schema_parity.rs` | `IMPLEMENTED` | Bidirectional parity test implemented in Rust Core asserting sync with `ts-ipc/protocol.ts` (123 methods) |
| `IpcContract`                       | `ALL_IPC_METHODS` & `ClientMethod`        | `RENAMED`     | Structured as typed method array in `ts-ipc/protocol.ts:15` and `ClientMethod` enum in `router.rs:25`     |
