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
      onPendingChange,
    } = deps || {};

    let pendingImages = [];
    let pendingDocuments = [];

    function notifyPendingChange() {
      if (typeof onPendingChange === "function") {
        try {
          onPendingChange(!!pendingImages.length || !!pendingDocuments.length);
        } catch (_) {}
      }
    }

    function renderImagePreview() {
      notifyPendingChange();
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
      notifyPendingChange();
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

    function addImageFile(file) {
      if (!file.type.startsWith("image/")) return { ok: false, reason: "type" };
      const reader = new FileReader();
      reader.onload = (e) => {
        const dataUrl = e.target.result;
        const base64 = dataUrl.split(",")[1];
        pendingImages.push({ file, dataUrl, mediaType: file.type, base64 });
        renderImagePreview();
      };
      reader.readAsDataURL(file);
      return { ok: true };
    }

    function addDocumentFile(file) {
      const mediaType = getDocMediaType(file);
      if (!mediaType) return { ok: false, reason: "type" };
      if (file.size > MAX_DOC_SIZE) return { ok: false, reason: "size" };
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
      return { ok: true };
    }

    /// One refusal dialog for a whole batch (#1089): every refused file
    /// named with its own reason, so a mixed drop (unknown types +
    /// oversized documents) raises exactly one modal.
    function refusalNotice(refused) {
      const lines = refused.map((r) =>
        r.reason === "size"
          ? r.name +
            " is too large (" +
            formatFileSize(r.size) +
            ") — the limit is 10 MB"
          : r.name + " has an unsupported type",
      );
      alert(
        "Some files were not attached:\n" +
          lines.join("\n") +
          "\nOnly images, PDF and DOCX up to 10 MB are accepted.",
      );
    }

    /**
     * Stage dropped/pasted files through the same gates as the pickers
     * (#1083): images by MIME, documents PDF/DOCX ≤10 MB. Folders are
     * refused, never traversed. Returns true when at least one file
     * staged; the operator-facing refusal names the file either way.
     */
    function addFiles(files) {
      let staged = false;
      const refused = [];
      for (const file of Array.from(files || [])) {
        let result;
        if (file.type.startsWith("image/")) result = addImageFile(file);
        else if (getDocMediaType(file)) result = addDocumentFile(file);
        else result = { ok: false, reason: "type" };
        if (result.ok) staged = true;
        else
          refused.push({
            name: file.name,
            reason: result.reason,
            size: file.size,
          });
      }
      // One dialog for the whole batch: a dropped folder of unknown types
      // and oversized documents must not raise a modal per file (#1089).
      if (refused.length) refusalNotice(refused);
      return staged;
    }

    uploadBtn.addEventListener("click", () => imageInput.click());
    imageInput.addEventListener("change", () => {
      const files = Array.from(imageInput.files || []);
      if (!files.length) return;
      const refused = [];
      for (const file of files) {
        const result = addImageFile(file);
        if (!result.ok)
          refused.push({
            name: file.name,
            reason: result.reason,
            size: file.size,
          });
      }
      if (refused.length) refusalNotice(refused);
      imageInput.value = "";
    });

    docUploadBtn.addEventListener("click", () => docInput.click());
    docInput.addEventListener("change", () => {
      const files = Array.from(docInput.files || []);
      if (!files.length) return;
      const refused = [];
      for (const file of files) {
        const result = addDocumentFile(file);
        if (!result.ok)
          refused.push({
            name: file.name,
            reason: result.reason,
            size: file.size,
          });
      }
      if (refused.length) refusalNotice(refused);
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
      addFiles,
    };
  }

  window.KervanAttachments = { create, getDocMediaType, formatFileSize };
})();
