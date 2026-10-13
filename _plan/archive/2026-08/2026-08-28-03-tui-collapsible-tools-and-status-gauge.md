# Plan 03: TUI Collapsible Tool Accordions, Context Gauge & Modal Ergonomics

- **ID:** `2026-08-28-03`
- **Date:** `2026-08-28`
- **Area:** `ts-ipc/tui` (`baoclaw-tui` - Ink/React)
- **Priority:** P1 (Yüksek UX Değeri)
- **Estimated Effort:** 2 Gün

---

## 1. Goal

`baoclaw-tui` arayüzünü LazyGit ve K9s seviyesinde modern bir terminal paneline dönüştürmek; araç çıktılarının ekranı boğmasını engellemek, canlı token/bağlam kullanımını görselleştirmek ve klavye odaklı gezinme sağlamak.

---

## 2. Scope

### Quick Wins (Minimum Efor ile Hemen Eklenebilecekler)

1. **Katlanabilir Araç Çıktıları (Collapsible Tool Accordion):**
   - [ToolsPanel.tsx](file:///home/aristo/Projects/BaoClaw-personal/ts-ipc/tui/components/ToolsPanel.tsx) içinde uzun `FileRead`, `Bash` veya `Grep` çıktılarının tek satırlık özet (`▶ FileRead: src/main.rs (142 lines) - [Space to expand]`) olarak gösterilmesi.
2. **Canlı Bağlam (Context Window) & Maliyet Göstergesi:**
   - [StatusBar.tsx](file:///home/aristo/Projects/BaoClaw-personal/ts-ipc/tui/components/StatusBar.tsx) içine renkli doluluk çubuğu:
     `[██████░░░░] 60% (120k/200k tokens) | $0.014 | GLM-5.2`
3. **Pano Kopyalama (Clipboard):**
   - Son üretilen yanıtı veya kod bloğunu tek tuşla (`Ctrl+Y`) sistem panosuna kopyalama.

### Olmazsa Olmaz (Must-Have) İyileştirmeler

1. **Vim / Modal Gezinme Modu:**
   - `Esc`: Insert Mode'dan Normal Mode'a geçiş.
   - `j / k` veya `Yukarı / Aşağı`: Önceki mesajlar ve araç çıktıları arasında gezinme.
   - `Enter / Space`: Seçili araç çıktısını açıp/kapatma (expand/collapse).
   - `i`: Tekrar yazma moduna geçiş.
2. **Fuzzy Komut & Dosya Paleti (`Ctrl+K` / `@`):**
   - `@` yazıldığında anlık açılan dosya arama menüsü.
   - `/` yazıldığında slash komutlarını listeleyen interaktif seçim overlay'i.
3. **Ekran Yeniden Boyutlandırma (Resize) & Titreme (Flicker) Koruması:**
   - Terminal boyutu değiştiğinde React yeniden render döngüsünün throttle edilmesi ve ekran kaymalarının önlenmesi.

---

## 3. Technical Implementation Details

### A. Katlanabilir `ToolsPanel.tsx` Yapısı

```tsx
interface ToolItemState {
  id: string;
  name: string;
  input: any;
  output: string;
  isExpanded: boolean;
  status: "running" | "success" | "error";
}

export const ToolsPanel: React.FC<{
  tools: ToolItemState[];
  selectedIdx: number;
}> = ({ tools, selectedIdx }) => {
  return (
    <Box
      flexDirection="column"
      borderStyle="round"
      borderColor="cyan"
      paddingX={1}
    >
      {tools.map((tool, idx) => {
        const isSelected = idx === selectedIdx;
        const lineCount = tool.output ? tool.output.split("\n").length : 0;
        return (
          <Box key={tool.id} flexDirection="column">
            <Box>
              <Text color={isSelected ? "yellow" : "white"}>
                {isSelected ? "❯ " : "  "}
              </Text>
              <Text bold color="green">
                {tool.isExpanded ? "▼ " : "▶ "}
              </Text>
              <Text bold>{tool.name}</Text>
              <Text dimColor>
                {" "}
                ({lineCount} lines) - {tool.status}
              </Text>
            </Box>
            {tool.isExpanded && (
              <Box paddingLeft={4} marginY={1}>
                <Text>{tool.output}</Text>
              </Box>
            )}
          </Box>
        );
      })}
    </Box>
  );
};
```

### B. Görsel Durum Çubuğu (`StatusBar.tsx`)

```tsx
function renderProgressBar(
  used: number,
  total: number,
  width: number = 10,
): string {
  const ratio = Math.min(1, Math.max(0, used / total));
  const filled = Math.round(ratio * width);
  const empty = width - filled;
  return "█".repeat(filled) + "░".repeat(empty);
}
```

---

## 4. Verification & Testing

1. **Katlama Testi:** Çok satırlı bir bash komutu çalıştırıldığında TUI'da yalnızca 1 satır kapladığını, üzerine gelip `Space` basınca genişlediğini doğrula.
2. **Klavye Testi:** `Esc` -> `k` ile yukarıdaki mesajın seçildiğini, `Ctrl+Y` ile panoya kopyalandığını doğrula.
3. **Gauge Testi:** Token kullanımı arttıkça `StatusBar` üzerindeki doluluk çubuğunun ve maliyetin canlı güncellendiğini doğrula.

---

## 5. Risks & Mitigation

- **Risk:** Ink kütüphanesinde çok büyük listeler re-render edildiğinde terminalde titreme (flicker) yaşanabilir.
  - _Çözüm:_ `MessageList` içinde sadece görünür son 10 mesaj render edilecek, geçmiş sanal kaydırma (virtual scroll) ile yönetilecek.
