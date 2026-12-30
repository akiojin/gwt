import { say } from "./say.js";

let attachmentUploadTokenPromise = null;

function attachmentUploadToken() {
  if (!attachmentUploadTokenPromise) {
    attachmentUploadTokenPromise = fetch("/internal/attachment-upload-token", {
      credentials: "same-origin",
    }).then(async (response) => {
      if (!response.ok) {
        throw new Error(`attachment upload token failed: ${response.status}`);
      }
      const payload = await response.json();
      if (!payload?.token) {
        throw new Error("attachment upload token missing");
      }
      return payload.token;
    }).catch((error) => {
      // A transient failure must not poison every later user paste/drop.
      attachmentUploadTokenPromise = null;
      throw error;
    });
  }
  return attachmentUploadTokenPromise;
}

// A later attachment waits for this one, so an upload that has stopped moving
// must end. A large file that keeps moving is never cut off.
const UPLOAD_STALL_MS = 60_000;

export async function uploadAttachmentFile(file, options = {}) {
  if (typeof window.__gwtAttachmentUploader === "function") {
    return window.__gwtAttachmentUploader({ file, ...options });
  }
  const usedToken = attachmentUploadToken();
  try {
    return await uploadOnce(file, options, usedToken);
  } catch (error) {
    if (error?.status !== 401) throw error;
    // gwt makes a new token when it restarts, while this page stays open.
    // Another attachment may already have asked for the new one.
    if (attachmentUploadTokenPromise === usedToken) attachmentUploadTokenPromise = null;
    return uploadOnce(file, options, attachmentUploadToken());
  }
}

function uploadOnce(file, { onProgress, signal }, uploadToken) {
  return new Promise((resolve, reject) => {
    void uploadToken
      .then((token) => {
        if (signal?.aborted) {
          reject(new Error("upload aborted"));
          return;
        }
        const params = new URLSearchParams({
          filename: file.name || "file",
          size: String(file.size || 0),
        });
        if (file.type) {
          params.set("mime_type", file.type);
        }
        const xhr = new XMLHttpRequest();
        xhr.open("POST", `/internal/attachments/upload?${params.toString()}`);
        xhr.setRequestHeader("x-gwt-upload-token", token);
        // Keep failure bodies too: storage errors are plain-text responses.
        xhr.responseType = "text";
        let stallTimer = null;
        const watchForStall = () => {
          clearTimeout(stallTimer);
          stallTimer = setTimeout(() => {
            reject(new Error("attachment upload stopped making progress"));
            xhr.abort();
          }, UPLOAD_STALL_MS);
        };
        xhr.upload.onprogress = (event) => {
          watchForStall();
          onProgress?.({
            loaded: event.loaded || 0,
            total: event.lengthComputable ? event.total : file.size || 0,
          });
        };
        xhr.onload = () => {
          clearTimeout(stallTimer);
          if (xhr.status < 200 || xhr.status >= 300) {
            const detail = typeof xhr.response === "string" ? xhr.response : xhr.responseText;
            reject(Object.assign(new Error(`HTTP ${xhr.status}: ${detail || xhr.statusText || "attachment upload failed"}`),
              { status: xhr.status }));
            return;
          }
          try {
            resolve(typeof xhr.response === "object" && xhr.response
              ? xhr.response : JSON.parse(xhr.responseText || xhr.response || "{}"));
          } catch (error) {
            reject(new Error(say`Invalid attachment upload response (HTTP ${xhr.status}): ${error.message}`));
          }
        };
        xhr.onerror = () => {
          clearTimeout(stallTimer);
          reject(new Error("attachment upload network error (HTTP 0)"));
        };
        xhr.onabort = () => {
          clearTimeout(stallTimer);
          reject(new Error("upload aborted"));
        };
        signal?.addEventListener("abort", () => xhr.abort(), { once: true });
        watchForStall();
        xhr.send(file);
      })
      .catch(reject);
  });
}
