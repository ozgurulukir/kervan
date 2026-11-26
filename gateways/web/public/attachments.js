/**
 * Pending image and document attachments + preview strips (#726).
 */
(function () {
  "use strict";

  const MAX_DOC_SIZE = 10 * 1024 * 1024;
  const ALLOWED_DOC_TYPES = {
    "application/pdf": "application/pdf",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document":
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  };

  function getDocMediaType(file) {
    if (file.type && ALLOWED_DOC_TYPES[file.type]) return file.type;
    const ext = file.name.split(".").pop().toLowerCase();
    if (ext === "pdf") return "application/pdf";
    if (ext === "docx")
      return "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
    return null;
  }

  function formatFileSize(bytes) {
    if (bytes < 1024) return bytes + " B";
    if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + " KB";
    return (bytes / (1024 * 1024)).toFixed(1) + " MB";
  }

  function create(deps) {
    const {
      uploadBtn,
      imageInput,
      imagePreviewEl,
      docUploadBtn,
      docInput,
      docPreviewEl,
    } = deps;

    let pendingImages = [];
    let pendingDocuments = [];

    function renderImagePreview() {
      imagePreviewEl.innerHTML = "";
      if (!pendingImages.length) {
        imagePreviewEl.style.display = "none";
        return;
      }
      imagePreviewEl.style.display = "flex";
      const doc = imagePreviewEl.ownerDocument;
      pendingImages.forEach((img, idx) => {
        const wrap = doc.createElement("div");
        wrap.className = "preview-thumb-wrap";
        const thumb = doc.createElement("img");
        thumb.className = "preview-thumb";
        thumb.src = img.dataUrl;
        thumb.title = img.file.name || "image";
        const del = doc.createElement("button");
        del.className = "preview-thumb-del";
        del.textContent = "\u2715";
        del.title = "Remove attachment";
        del.onclick = () => {
          pendingImages.splice(idx, 1);
          renderImagePreview();
        };
        wrap.appendChild(thumb);
        wrap.appendChild(del);
        imagePreviewEl.appendChild(wrap);
      });
    }

    function renderDocPreview() {
      docPreviewEl.innerHTML = "";
      if (!pendingDocuments.length) {
        docPreviewEl.style.display = "none";
        return;
      }
      docPreviewEl.style.display = "flex";
      const docEl = docPreviewEl.ownerDocument;
      pendingDocuments.forEach((item, idx) => {
        const wrap = docEl.createElement("div");
        wrap.className = "preview-doc-wrap";
        const icon = docEl.createElement("span");
        icon.className = "preview-doc-icon";
        icon.textContent =
          item.mediaType === "application/pdf" ? "\u{1F4D5}" : "\u{1F4D8}";
        const info = docEl.createElement("span");
        info.className = "preview-doc-info";
        info.textContent =
          item.file.name + " (" + formatFileSize(item.file.size) + ")";
        const del = docEl.createElement("button");
        del.className = "preview-thumb-del";
        del.textContent = "\u2715";
        del.title = "Remove attachment";
        del.onclick = () => {
          pendingDocuments.splice(idx, 1);
          renderDocPreview();
        };
        wrap.appendChild(icon);
        wrap.appendChild(info);
        wrap.appendChild(del);
        docPreviewEl.appendChild(wrap);
      });
    }

    function buildAttachments() {
      const attachments = [];
      for (const img of pendingImages) {
        attachments.push({
          type: "image",
          source: {
            type: "base64",
            media_type: img.mediaType,
            data: img.base64,
          },
        });
      }
      for (const item of pendingDocuments) {
        attachments.push({
          type: "document",
          source: {
            type: "base64",
            media_type: item.mediaType,
            data: item.base64,
          },
        });
      }
      return attachments.length ? attachments : undefined;
    }

    function clearPendingImages() {
      pendingImages = [];
      renderImagePreview();
    }

    function clearPendingDocuments() {
      pendingDocuments = [];
      renderDocPreview();
    }

    uploadBtn.addEventListener("click", () => imageInput.click());
    imageInput.addEventListener("change", () => {
      const files = Array.from(imageInput.files || []);
      if (!files.length) return;
      for (const file of files) {
        if (!file.type.startsWith("image/")) continue;
        const reader = new FileReader();
        reader.onload = (e) => {
          const dataUrl = e.target.result;
          const base64 = dataUrl.split(",")[1];
          pendingImages.push({ file, dataUrl, mediaType: file.type, base64 });
          renderImagePreview();
        };
        reader.readAsDataURL(file);
      }
      imageInput.value = "";
    });

    docUploadBtn.addEventListener("click", () => docInput.click());
    docInput.addEventListener("change", () => {
      const files = Array.from(docInput.files || []);
      if (!files.length) return;
      for (const file of files) {
        const mediaType = getDocMediaType(file);
        if (!mediaType) {
          alert(
            "Unsupported file type: " +
              file.name +
              "\nOnly PDF and DOCX are accepted.",
          );
          continue;
        }
        if (file.size > MAX_DOC_SIZE) {
          alert(
            "File too large: " +
              file.name +
              " (" +
              formatFileSize(file.size) +
              ")\nThe limit is 10 MB.",
          );
          continue;
        }
        const reader = new FileReader();
        reader.onload = (e) => {
          const bytes = new Uint8Array(e.target.result);
          let binary = "";
          for (let i = 0; i < bytes.length; i++)
            binary += String.fromCharCode(bytes[i]);
          pendingDocuments.push({ file, mediaType, base64: btoa(binary) });
          renderDocPreview();
        };
        reader.readAsArrayBuffer(file);
      }
      docInput.value = "";
    });

    return {
      getPendingImages: () => pendingImages,
      getPendingDocuments: () => pendingDocuments,
      buildAttachments,
      clearPendingImages,
      clearPendingDocuments,
      renderImagePreview,
      renderDocPreview,
    };
  }

  window.KervanAttachments = { create, getDocMediaType, formatFileSize };
})();
