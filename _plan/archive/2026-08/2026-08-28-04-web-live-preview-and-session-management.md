# Plan 04: Web Client Live Diff Preview, Session Switcher & Usability

- **ID:** `2026-08-28-04`
- **Date:** `2026-08-28`
- **Area:** `baoclaw-web` (Web UI / WebSocket Server)
- **Priority:** P1 (Yüksek Kullanılabilirlik Değeri)
- **Estimated Effort:** 2 Gün

---

## 1. Goal

`baoclaw-web` tarayıcı arayüzünü salt bir chat kutusundan çıkarıp; ajan kod yazarken anlık `git diff` ve dosya önizlemesi sunan, birden çok proje dizini (`cwd`) arasında tek tıkla geçiş sağlayan modern bir AI çalışma paneline dönüştürmek.

---

## 2. Scope

### Quick Wins (Minimum Efor ile Hemen Eklenebilecekler)

1. **Canlı Bağlantı Durumu & Otomatik Yeniden Bağlanma (Reconnect):**
   - WebSocket koptuğunda (örn. daemon restart) üst barda sarı `Yeniden bağlanıyor...` rozeti ve üstel geri çekilmeyle otomatik bağlantı sağlama.
2. **Model ve Profil Seçici Dropdown:**
   - Üst bardan doğrudan model profili (`glm52`, `claude-sonnet`, `deepseek`) seçip tek tıkla `switchModel` IPC çağrısı yapma.
3. **Karanlık / Aydınlık Tema & Monospace Kod Blokları:**
   - Kod bloklarında "Copy" butonu ve Prism.js / Highlight.js ile sözdizimi renklendirmesi.

### Olmazsa Olmaz (Must-Have) İyileştirmeler

1. **Canlı Dosya ve Git Diff Önizleme Paneli (Split View):**
   - Ajan `FileEdit` veya `FileWrite` aracı çalıştırdığında sağ panelde anlık renklendirilmiş `+/-` diff bloklarını görüntüleme.
2. **Oturum ve Dizin (CWD) Yöneticisi (Sidebar):**
   - Sol kenar çubuğunda aktif daemon oturumlarının ve geçmiş projelerin listelenmesi; tek tıkla oturum değiştirme.
3. **Maliyet ve Token Analitiği:**
   - Oturum boyunca harcanan tokenların, API çağrı sürelerinin ve tahmini maliyetin mini grafik/istatistik olarak gösterilmesi.

---

## 3. Technical Implementation Details

### A. WebSocket Olay Dinleme ve Diff Akışı (`server.ts` & `public/app.js`)

```javascript
// public/app.js
ws.onmessage = (event) => {
  const data = JSON.parse(event.data);
  if (
    data.type === "tool_call" &&
    (data.tool === "FileEdit" || data.tool === "FileWrite")
  ) {
    renderDiffPreview(data.input.file_path, data.input.diff_or_content);
  }
  if (data.type === "session_stats") {
    updateUsageBar(data.total_tokens, data.cost);
  }
};
```

### B. Oturum Değiştirme IPC Entegrasyonu

- `baoclaw-web` sunucusu üzerinden Rust daemon'a `sessionList` ve `sessionResume` RPC isteklerinin yönlendirilmesi.

---

## 4. Verification & Testing

1. **Diff Testi:** Ajan bir dosyayı düzenlediğinde web arayüzünün sağ panelinde yeşil/kırmızı diff'in anında belirdiğini doğrula.
2. **Oturum Testi:** Sol panelden başka bir proje oturumuna tıklandığında sohbet geçmişinin eksiksiz yüklendiğini doğrula.
3. **Kopma Testi:** `pkill -f baoclaw-core` yapıldığında web arayüzünün hata vermeyip, daemon tekrar kalkınca otomatik bağlandığını doğrula.

---

## 5. Risks & Mitigation

- **Risk:** Çok büyük dosya diff'leri tarayıcı DOM'unu yavaşlatabilir.
  - _Çözüm:_ 500 satırdan uzun diff'ler sanallaştırılacak veya "Daha fazlasını göster" ile sınırlandırılacak.
