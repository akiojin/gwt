// SPEC-3064 Phase 3 (E2) — terminal attachments & clipboard surface
// extracted from app.js: clipboard image paste, browser/native file drop
// bridges, attachment upload progress UI, the upload token + XHR path,
// clipboard read/write/copy helpers, and the per-terminal handler
// installers called from createTerminalRuntime. Attachment operations retain
// their original target across upload and accept only correlated delivery
// progress; reconnect never replays an attachment body.
import { uploadAttachmentFile } from "./attachment-upload.js";
import { classifyTerminalCopyKeyEvent } from "/terminal-copy-shortcut.js";
import { createTerminalContextMenuController } from "/terminal-context-menu.js";
import { createUiStateStore } from "/ui-state-store.js";
import { copyThroughSelection, createIslandContainer, focusTerminal, mountIsland } from "/react/islands.js";
import { say, said } from "/say.js";

// deps:
// - send(message): forward a frontend event over the WebSocket bridge.
// - terminalMap / windowMap: the live windowId -> terminal runtime / DOM
//   element registries owned by app.js (stable Map references).
// - workspaceWindowById(id) / isAgentWindowPreset(preset) /
//   workspaceWindowElement(id): workspace lookups owned by app.js.
// - scheduleTerminalViewportRefresh(id): viewport refresh scheduler owned
//   by the app.js terminal host.
// - TERMINAL_SELECTION_DRAG_THRESHOLD: drag-vs-click pixel threshold const
//   shared with the app.js terminal selection handling.
export function createTerminalAttachments({
  send,
  captureAttachmentTarget,
  reportAttachmentNotice,
  dismissAttachmentNotice,
  terminalMap,
  windowMap,
  workspaceWindowById,
  isAgentWindowPreset,
  workspaceWindowElement,
  scheduleTerminalViewportRefresh,
  TERMINAL_SELECTION_DRAG_THRESHOLD,
  signal,
}) {
      const SUPPORTED_IMAGE_PASTE_MIME_TYPES = new Set([
        "image/png",
        "image/jpeg",
        "image/webp",
      ]);
      const MAX_FILE_DROP_COUNT = 16;
      const FILE_DROP_AGENT_TARGET_MESSAGE = say`Drop files on a conversation, or on the terminal of a running agent.`;
      const FILE_DROP_COUNT_MESSAGE = say`Drop up to ${MAX_FILE_DROP_COUNT} files at once.`;
      const FILE_DROP_UPLOAD_FAILURE_MESSAGE = say`Could not upload dropped file.`;

      function findClipboardImagePasteItem(items) {
        for (const item of Array.from(items || [])) {
          if (
            item?.kind === "file" &&
            SUPPORTED_IMAGE_PASTE_MIME_TYPES.has(item.type)
          ) {
            return item;
          }
        }
        return null;
      }

      function defaultImagePasteFilename(mimeType) {
        switch (mimeType) {
          case "image/jpeg":
            return "clipboard-image.jpg";
          case "image/webp":
            return "clipboard-image.webp";
          case "image/png":
          default:
            return "clipboard-image.png";
        }
      }

      function uploadFileFromImageBlob(blob, mimeType, filename) {
        const type = mimeType || blob?.type || "";
        const name = filename || blob?.name || defaultImagePasteFilename(type);
        if (typeof File === "function" && (!(blob instanceof File) || !blob.name)) {
          return new File([blob], name, { type });
        }
        return blob;
      }

      function dataTransferHasFiles(dataTransfer) {
        const types = Array.from(dataTransfer?.types || []);
        return types.includes("Files") || Boolean(dataTransfer?.files?.length);
      }

      function droppedFilesWithinCountLimit(files) {
        return files.length <= MAX_FILE_DROP_COUNT;
      }

      function droppedFilesValidationFailure(files) {
        if (!droppedFilesWithinCountLimit(files)) {
          return FILE_DROP_COUNT_MESSAGE;
        }
        return null;
      }

      function showFileDropNotice(message) {
        reportAttachmentNotice?.({ windowId: "files", operationId: "drop", message });
      }

      function totalFileBytes(files) {
        return files.reduce((total, file) => total + (file.size || 0), 0);
      }

      function displayAttachmentBasename(filename) {
        const value = String(filename || "").trim();
        const parts = value.split(/[\\/]+/).filter(Boolean);
        return parts.at(-1) || "file";
      }

      function attachmentFileCountLabel(count) {
        return count === 1 ? say`1 file` : say`${count} files`;
      }

      function createAttachmentOperationId() {
        const random =
          typeof globalThis.crypto?.randomUUID === "function"
            ? globalThis.crypto.randomUUID()
            : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
        return `attachment-${random}`;
      }

      const attachmentProgressControllers = new Map();
      const currentAttachmentOperations = new Map();
      const attachmentProgressModel = createUiStateStore(null);
      attachmentProgressModel.subscribe(progress => progress, progress => {
        if (progress) renderAttachmentProgress(progress);
      });

      function sameAttachmentTarget(left, right) {
        return !!left && !!right && left.project_key === right.project_key
          && left.session_id === right.session_id && left.host_id === right.host_id
          && left.runtime_incarnation === right.runtime_incarnation;
      }

      function attachmentProgressHost(windowId) {
        const terminalHost = terminalMap.get(windowId)?.terminalContainer;
        // A retained native root can be temporarily detached. Its cached chrome
        // is not a second status host while that association survives.
        if (terminalHost && !terminalHost.isConnected) return null;
        if (terminalHost?.dataset.windowId === windowId) return terminalHost;
        const workspaceHost = workspaceWindowElement(windowId);
        return workspaceHost?.isConnected ? workspaceHost : null;
      }

      // One notice for each host. It outlives the operation it shows, so that
      // the next one is announced in the same live region.
      const attachmentNotices = new WeakMap();
      function showAttachmentNotice(host, view) {
        let notice = attachmentNotices.get(host);
        if (notice?.container.parentElement === host) {
          notice.island.update(view);
        } else {
          notice?.island.unmount();
          const container = createIslandContainer(host);
          notice = { container, island: mountIsland("attachment-progress", container, view) };
          attachmentNotices.set(host, notice);
        }
        notice.view = view;
      }
      function hideAttachmentNotice(host) {
        const notice = host && attachmentNotices.get(host);
        if (!notice || notice.view.hidden) return;
        notice.view = { ...notice.view, hidden: true };
        notice.island.update(notice.view);
      }

      function attachmentPhaseLabel(phase) {
        return { staging: say`Staging`, injecting: say`Injecting` }[phase] || say`Queued`;
      }

      function createAttachmentProgressController(windowId, files, intent) {
        const operationId = createAttachmentOperationId();
        const captured = intent === undefined ? captureAttachmentTarget?.(windowId) : intent?.captured;
        const expectedTarget = captured?.expected_target ? { ...captured.expected_target } : null;
        const connectionEpoch = captured?.connection_epoch;
        if (intent !== undefined) {
          const current = captureAttachmentTarget?.(windowId);
          if (!sameAttachmentTarget(expectedTarget, current?.expected_target)
              || connectionEpoch !== current?.connection_epoch) {
            // A stale pending clipboard intent owns no replacement slot or DOM.
            reportAttachmentNotice?.({ windowId, operationId, message: expectedTarget
              ? say`Attachment target changed. File not sent.` : say`Attachment target unavailable. File not sent.` });
            return { operationId, canUpload: () => false };
          }
        }
        const previous = currentAttachmentOperations.get(windowId);
        if (previous && !previous.supersede()) attachmentProgressControllers.delete(previous.operationId);
        dismissAttachmentNotice?.(windowId, previous?.operationId);
        const abortController = new AbortController();
        const fileCount = files.length;
        let host = null, successTimerHost = null;
        const state = {
          phase: say`Uploading`, filename: fileCount === 1 ? displayAttachmentBasename(files[0]?.name) : "",
          totalBytes: totalFileBytes(files), loadedBytes: 0,
          submission: "not_attempted", terminal: null, visible: true, retired: false, superseded: false,
        };

        function isCurrent() { return currentAttachmentOperations.get(windowId) === controller; }
        function targetIsCurrent() {
          const current = captureAttachmentTarget?.(windowId);
          return sameAttachmentTarget(expectedTarget, current?.expected_target)
            && connectionEpoch === current.connection_epoch;
        }
        function percent() {
          return state.totalBytes > 0 ? Math.max(0, Math.min(100, Math.round(state.loadedBytes / state.totalBytes * 100)))
            : state.terminal === "attached" ? 100 : 0;
        }
        function scheduleSuccessHide() {
          if (state.terminal !== "attached" || !state.visible || !host || successTimerHost === host) return;
          const ownHost = host;
          successTimerHost = host;
          setTimeout(() => {
            if (!isCurrent() || state.retired || state.terminal !== "attached" || host !== ownHost
                || attachmentProgressHost(windowId) !== ownHost) return;
            state.visible = false;
            hideAttachmentNotice(ownHost);
            attachmentProgressControllers.delete(operationId);
          }, 700);
        }
        function render() {
          if (!isCurrent() || state.retired) return;
          if (expectedTarget && !targetIsCurrent()) { retire(); return; }
          const currentHost = attachmentProgressHost(windowId);
          if (currentHost !== host) {
            hideAttachmentNotice(host);
            host = currentHost;
            successTimerHost = null;
          }
          if (!host || !state.visible) return;
          const value = percent(), filename = state.filename ? ` · ${state.filename}` : "";
          const suffix = state.totalBytes > 0 ? ` · ${value}%` : "";
          showAttachmentNotice(host, {
            hidden: false,
            tone: state.terminal === "attached" ? "done" : state.terminal ? "error" : "active",
            label: `${state.phase} ${attachmentFileCountLabel(fileCount)}${filename}${suffix}`,
            percent: value,
          });
          scheduleSuccessHide();
        }
        function settle(outcome, message) {
          if (state.terminal || state.retired || !isCurrent()) return;
          state.terminal = outcome;
          state.phase = message;
          if (outcome === "attached") state.loadedBytes = state.totalBytes;
          render();
        }
        function fail(message) { settle("failed", message); }
        function unknown(message = say`Outcome unknown. Check the original terminal before attaching again.`) {
          settle("outcome_unknown", message);
        }
        function retire(report = true) {
          if (state.retired) return;
          if (!state.terminal) {
            state.terminal = state.submission === "not_attempted" ? "failed" : "outcome_unknown";
            state.phase = state.terminal === "failed" ? say`Attachment target changed. File not sent.`
              : say`Outcome unknown. Check the original terminal before attaching again.`;
          }
          // Retiring owns only the old surface: never render into a replacement.
          state.retired = true;
          abortController.abort();
          hideAttachmentNotice(host);
          if (report && state.terminal !== "attached") reportAttachmentNotice?.({ windowId, operationId, message: state.phase });
        }
        // A newer attachment takes the surface. Whether this one, already sent,
        // still has an outcome to report.
        function supersede() {
          state.superseded = state.submission === "sent" && !state.terminal;
          retire(false);
          return state.superseded;
        }
        function applySupersededProgress(event) {
          if (!sameAttachmentTarget(expectedTarget, event.expected_target)) return;
          if (!["attached", "failed", "outcome_unknown"].includes(event.phase)) return;
          attachmentProgressControllers.delete(operationId);
          if (event.phase === "attached") return;
          const outcome = event.phase === "failed" ? say`Could not attach` : say`Outcome unknown`;
          const message = [outcome, state.filename, said(event.message)].filter(Boolean).reduce((all, part) => say`${all}. ${part}`);
          reportAttachmentNotice?.({ windowId, operationId, message });
        }
        function reconcile() {
          if (state.retired || !isCurrent()) return;
          if (!targetIsCurrent()) retire();
          else render();
        }
        function submit(message) {
          if (state.terminal || state.retired || !isCurrent()) return;
          if (!targetIsCurrent()) { retire(); return; }
          // The bridge distinguishes a known pre-send refusal from an invoked send.
          let result;
          try { result = send({ ...message, operation_id: operationId, expected_target: expectedTarget }); }
          catch { result = "outcome_unknown"; }
          if (result === "unavailable") { fail(say`Attachment not sent. Reconnect and try again.`); return; }
          state.submission = result === "sent" ? "sent" : "send_attempt_unknown";
          if (result !== "sent") { unknown(); return; }
          state.phase = say`Queued`;
          render();
        }
        function applyBackendProgress(event) {
          if (state.superseded) { applySupersededProgress(event); return; }
          if (!isCurrent() || state.retired || state.terminal || event.id !== windowId || state.submission === "not_attempted") return;
          if (!targetIsCurrent()) { retire(); return; }
          if (!event.expected_target) { unknown(say`Outcome unknown. Refresh the application before attaching again.`); return; }
          if (!sameAttachmentTarget(expectedTarget, event.expected_target)) return;
          if (!["queued", "staging", "injecting", "attached", "failed", "outcome_unknown"].includes(event.phase)) return;
          if (event.filename) state.filename = displayAttachmentBasename(event.filename);
          if (Number.isFinite(event.bytes_total)) state.totalBytes = event.bytes_total;
          if (Number.isFinite(event.bytes_done)) state.loadedBytes = event.bytes_done;
          if (event.phase === "attached") settle("attached", say`Attached`);
          else if (event.phase === "failed") fail(said(event.message) || say`Could not attach`);
          else if (event.phase === "outcome_unknown") unknown(event.message ? `${say`Outcome unknown.`} ${said(event.message)}` : undefined);
          else { state.phase = attachmentPhaseLabel(event.phase); render(); }
        }
        const controller = {
          operationId, signal: abortController.signal, retire, supersede, reconcile, submit, fail, applyBackendProgress,
          canUpload: () => !!expectedTarget && !state.terminal && !state.retired,
          setUploadProgress(loadedBytes, totalBytes = null) {
            if (state.terminal || state.retired || !isCurrent()) return;
            if (Number.isFinite(totalBytes) && totalBytes >= 0) state.totalBytes = totalBytes;
            state.loadedBytes = Math.max(0, loadedBytes || 0);
            render();
          },
          transportLost() {
            if (state.superseded) {
              applySupersededProgress({ expected_target: expectedTarget, phase: "outcome_unknown" });
              return;
            }
            if (state.submission === "not_attempted") fail(say`Attachment not sent. Reconnect and try again.`);
            else unknown();
            abortController.abort();
          },
        };
        currentAttachmentOperations.set(windowId, controller);
        attachmentProgressControllers.set(operationId, controller);
        render();
        if (!expectedTarget) {
          fail(say`Attachment target unavailable. File not sent.`);
          if (!host) retire();
        }
        return controller;
      }

      function handleAttachmentProgress(event) {
        if (!event?.operation_id || !attachmentProgressControllers.has(event.operation_id)) return;
        attachmentProgressModel.update(() => ({ ...event }));
      }
      function renderAttachmentProgress(event) {
        attachmentProgressControllers.get(event.operation_id)?.applyBackendProgress(event);
      }
      function reconcileAttachmentProgress() {
        for (const controller of currentAttachmentOperations.values()) controller.reconcile();
      }
      function handleAttachmentTransportChange(connected) {
        // Every operation still open, not only the one each window shows.
        if (!connected) for (const controller of [...attachmentProgressControllers.values()]) controller.transportLost();
      }
      function disposeAttachmentProgress() {
        for (const controller of currentAttachmentOperations.values()) controller.retire(false);
        currentAttachmentOperations.clear();
        attachmentProgressControllers.clear();
        attachmentProgressModel.dispose();
      }

      function attachmentFilesFromNativePaths(paths) {
        return paths.map((path) => ({
          name: displayAttachmentBasename(path),
          size: 0,
        }));
      }

      async function uploadFilesAsAttachments(files, progress) {
        const totalBytes = totalFileBytes(files);
        let completedBytes = 0;
        const attachments = [];
        for (const file of files) {
          const uploaded = await uploadAttachmentFile(file, {
            signal: progress.signal,
            onProgress: ({ loaded }) => {
              progress.setUploadProgress(completedBytes + (loaded || 0), totalBytes);
            },
          });
          completedBytes += file.size || uploaded?.size || 0;
          progress.setUploadProgress(
            totalBytes > 0 ? Math.min(completedBytes, totalBytes) : 0,
            totalBytes,
          );
          attachments.push({
            source: "uploaded",
            upload_id: uploaded.upload_id,
            filename: uploaded.filename || file.name || "file",
            mime_type: uploaded.mime_type ?? (file.type || null),
            size: uploaded.size ?? file.size ?? 0,
          });
        }
        return attachments;
      }

      // One upload at a time per window: a second paste or drop waits for the
      // first instead of cancelling it. It keeps the target it was made for.
      const attachmentUploads = new Map();
      function uploadInOrder(windowId, intent, upload) {
        const previous = attachmentUploads.get(windowId);
        if (previous) intent ??= { captured: captureAttachmentTarget?.(windowId) ?? null };
        const run = () => upload(intent);
        const current = previous ? previous.then(run, run) : run();
        attachmentUploads.set(windowId, current);
        const done = () => { if (attachmentUploads.get(windowId) === current) attachmentUploads.delete(windowId); };
        current.then(done, done);
        return current;
      }

      function uploadPastedImage(windowId, blob, { mimeType, filename, intent } = {}) {
        const file = uploadFileFromImageBlob(blob, mimeType, filename);
        return uploadInOrder(windowId, intent, captured => sendPastedImage(windowId, file, { mimeType, filename, intent: captured }));
      }

      async function sendPastedImage(windowId, file, { mimeType, filename, intent }) {
        const progress = createAttachmentProgressController(windowId, [file], intent);
        if (!progress.canUpload()) return;
        try {
          const uploaded = await uploadAttachmentFile(file, {
            signal: progress.signal,
            onProgress: ({ loaded, total }) => progress.setUploadProgress(loaded || 0, total),
          });
          progress.submit({
            kind: "paste_image_uploaded",
            id: windowId,
            operation_id: progress.operationId,
            upload_id: uploaded.upload_id,
            mime_type: uploaded.mime_type ?? file.type ?? mimeType ?? "",
            filename: uploaded.filename || file.name || filename || null,
            size: uploaded.size ?? file.size ?? 0,
          });
        } catch (error) {
          if (!progress.canUpload()) return;
          const reason = error?.message || String(error);
          progress.fail(`${say`Could not upload pasted image.`} ${said(reason)}`);
          // gwt's log takes the English words.
          send({ kind: "attachment_upload_failed", id: windowId,
            operation_id: progress.operationId, message: `Could not upload pasted image. ${reason}` });
        }
      }

      async function readNavigatorClipboardItems() {
        if (!navigator.clipboard?.read) {
          return [];
        }
        return navigator.clipboard.read();
      }

      async function readNavigatorClipboardText() {
        if (!navigator.clipboard?.readText) {
          return "";
        }
        return navigator.clipboard.readText();
      }

      async function writeClipboardText(text, restoreFocus = null) {
        if (!text) {
          return false;
        }
        if (navigator.clipboard?.writeText) {
          try {
            await navigator.clipboard.writeText(text);
            restoreFocus?.();
            return true;
          } catch (_error) {
            // Fall back to a temporary textarea when the async clipboard API is unavailable.
          }
        }

        const copied = copyThroughSelection(document, text);
        restoreFocus?.();
        return copied;
      }

      async function copyTerminalSelection(windowId, { clearSelectionAfterCopy = false } = {}) {
        const runtime = terminalMap.get(windowId);
        if (!runtime || !runtime.terminal.hasSelection()) {
          return false;
        }
        const selection = runtime.terminal.getSelection();
        if (!selection) {
          return false;
        }
        const copied = await writeClipboardText(selection, () => focusTerminal(runtime.terminal));
        if (copied && clearSelectionAfterCopy) {
          runtime.terminal.clearSelection();
        }
        return copied;
      }

      // The session header's Paste, the same as the one in the terminal's menu:
      // what each open terminal does with the clipboard, by window.
      const pasters = new Map();
      const pasteIntoTerminal = async windowId => (await pasters.get(windowId)?.()) === true;

      // The session header's Copy: the selection, or the lines on screen.
      async function copyTerminalOutput(windowId, terminal = terminalMap.get(windowId)?.terminal) {
        if (!terminal) return false;
        if (terminal.hasSelection()) return writeClipboardText(terminal.getSelection(), () => focusTerminal(terminal));
        const buffer = terminal.buffer.active;
        let text = "";
        for (let row = 0; row < terminal.rows; row += 1) {
          const line = buffer.getLine(buffer.viewportY + row);
          text += `${row > 0 && !line?.isWrapped ? "\n" : ""}${line?.translateToString(true) ?? ""}`;
        }
        return writeClipboardText(text.trimEnd(), () => focusTerminal(terminal));
      }

      function installTerminalCopyHandlers(windowId, terminalRoot, terminal) {
        const copyState = {
          mouseDown: false,
          dragged: false,
          startX: 0,
          startY: 0,
        };

        function resetCopyState() {
          copyState.mouseDown = false;
          copyState.dragged = false;
          copyState.startX = 0;
          copyState.startY = 0;
        }

        const handleMouseDown = (event) => {
          if (event.button !== 0) {
            return;
          }
          copyState.mouseDown = true;
          copyState.dragged = false;
          copyState.startX = event.clientX;
          copyState.startY = event.clientY;
        };

        const handleMouseMove = (event) => {
          if (!copyState.mouseDown || copyState.dragged) {
            return;
          }
          const movedX = Math.abs(event.clientX - copyState.startX);
          const movedY = Math.abs(event.clientY - copyState.startY);
          if (
            movedX >= TERMINAL_SELECTION_DRAG_THRESHOLD ||
            movedY >= TERMINAL_SELECTION_DRAG_THRESHOLD
          ) {
            copyState.dragged = true;
          }
        };

        const handleMouseUp = (event) => {
          if (!copyState.mouseDown) {
            return;
          }
          const shouldCopy = event.button === 0 && copyState.dragged;
          resetCopyState();
          if (!shouldCopy) {
            return;
          }
          requestAnimationFrame(() => {
            if (!terminal.hasSelection()) {
              return;
            }
            void copyTerminalSelection(windowId);
          });
        };

        const handleWindowBlur = () => {
          resetCopyState();
        };

        terminal.attachCustomKeyEventHandler((event) => {
          const copyDecision = classifyTerminalCopyKeyEvent(event, {
            hasSelection: terminal.hasSelection(),
          });
          if (!copyDecision.copy) {
            return true;
          }
          event.preventDefault();
          event.stopPropagation();
          if (!terminal.hasSelection()) {
            return false;
          }
          void copyTerminalSelection(windowId, {
            clearSelectionAfterCopy: copyDecision.clearSelectionAfterCopy,
          });
          return false;
        });

        // xterm stops forced-selection mousedown from bubbling in mouse mode.
        terminalRoot.addEventListener("mousedown", handleMouseDown, true);
        window.addEventListener("mousemove", handleMouseMove, true);
        window.addEventListener("mouseup", handleMouseUp, true);
        window.addEventListener("blur", handleWindowBlur);

        return () => {
          terminal.attachCustomKeyEventHandler(() => true);
          terminalRoot.removeEventListener("mousedown", handleMouseDown, true);
          window.removeEventListener("mousemove", handleMouseMove, true);
          window.removeEventListener("mouseup", handleMouseUp, true);
          window.removeEventListener("blur", handleWindowBlur);
        };
      }

      function installTerminalImagePasteHandlers(windowId, terminalRoot, terminal) {
        const handlePaste = (event) => {
          const item = findClipboardImagePasteItem(event.clipboardData?.items);
          if (!item) {
            return;
          }
          const file = item.getAsFile?.();
          if (!file) {
            return;
          }
          event.preventDefault();
          event.stopPropagation();

          void uploadPastedImage(windowId, file, {
            mimeType: file.type || item.type,
            filename: file.name || null,
          }).finally(() => {
            focusTerminal(terminal);
          });
        };

        terminalRoot.addEventListener("paste", handlePaste, true);
        return () => {
          terminalRoot.removeEventListener("paste", handlePaste, true);
        };
      }

      function installTerminalFileDropHandlers(windowId, terminalRoot, terminal) {
        const handleDragOver = (event) => {
          if (!dataTransferHasFiles(event.dataTransfer)) {
            return;
          }
          event.preventDefault();
          event.stopPropagation();
          event.dataTransfer.dropEffect = "copy";
        };

        const handleDrop = (event) => {
          const files = Array.from(event.dataTransfer?.files || []);
          if (files.length === 0) {
            return;
          }
          event.preventDefault();
          event.stopPropagation();
          if (!isAgentWindowPreset(workspaceWindowById(windowId)?.preset)) {
            showFileDropNotice(FILE_DROP_AGENT_TARGET_MESSAGE);
            focusTerminal(terminal);
            return;
          }
          const failure = droppedFilesValidationFailure(files);
          if (failure) {
            showFileDropNotice(failure);
            focusTerminal(terminal);
            return;
          }

          void sendDroppedFileAttachments(windowId, files).finally(() => {
            focusTerminal(terminal);
          });
        };

        terminalRoot.addEventListener("dragover", handleDragOver, true);
        terminalRoot.addEventListener("drop", handleDrop, true);
        return () => {
          terminalRoot.removeEventListener("dragover", handleDragOver, true);
          terminalRoot.removeEventListener("drop", handleDrop, true);
        };
      }

      function installTerminalContextMenuHandlers(windowId, terminalRoot, terminal) {
        const controller = createTerminalContextMenuController({
          document,
          window,
          terminalRoot,
          hasSelection: () => terminal.hasSelection(),
          copySelection: () => copyTerminalSelection(windowId),
          readClipboardText: readNavigatorClipboardText,
          readClipboardItems: readNavigatorClipboardItems,
          supportedImageTypes: SUPPORTED_IMAGE_PASTE_MIME_TYPES,
          pasteText: (text) => terminal.paste(text),
          beforePaste: () => {
            const captured = captureAttachmentTarget?.(windowId);
            return { captured: captured ? { expected_target: { ...captured.expected_target },
              connection_epoch: captured.connection_epoch } : null };
          },
          pasteImage: ({ blob, mimeType, filename }, intent) =>
            uploadPastedImage(windowId, blob, { mimeType, filename, intent }),
          focusTerminal: () => focusTerminal(terminal),
        });
        pasters.set(windowId, controller.pasteFromClipboard);
        return () => {
          if (pasters.get(windowId) === controller.pasteFromClipboard) pasters.delete(windowId);
          controller.dispose();
        };
      }

      function installTerminalViewportRefreshHandlers(windowId, terminal) {
        const viewportScrollDisposable = terminal.onScroll(() => {
          scheduleTerminalViewportRefresh(windowId);
        });

        return () => {
          viewportScrollDisposable.dispose();
        };
      }

      function attachmentWindowIdFromElement(element) {
        // A task's screen borrows the terminal from its agent's window.
        const screen = element?.closest?.(".task-talk__terminal");
        if (screen) return screen.querySelector(".terminal-root[data-window-id]")?.dataset.windowId || null;
        return element?.closest?.(".workspace-window")?.dataset?.id || null;
      }

      function terminalWindowIdFromPoint(x, y) {
        if (!Number.isFinite(x) || !Number.isFinite(y)) {
          return null;
        }
        const target = document.elementFromPoint(x, y);
        const terminalRoot = target?.closest?.(".terminal-root");
        const windowId = attachmentWindowIdFromElement(terminalRoot);
        if (!windowId || !terminalMap.has(windowId)) {
          return null;
        }
        return windowId;
      }

      function workspaceWindowIdFromDropEvent(event) {
        const targetWindowId = attachmentWindowIdFromElement(event.target);
        if (targetWindowId) {
          return targetWindowId;
        }
        const x = Number(event.clientX);
        const y = Number(event.clientY);
        if (!Number.isFinite(x) || !Number.isFinite(y)) {
          return null;
        }
        const pointTarget = document.elementFromPoint(x, y);
        return attachmentWindowIdFromElement(pointTarget);
      }

      function agentWindowIdFromDropEvent(event) {
        const windowId = workspaceWindowIdFromDropEvent(event);
        if (!windowId || !terminalMap.has(windowId)) {
          return null;
        }
        const windowData = workspaceWindowById(windowId);
        if (!isAgentWindowPreset(windowData?.preset)) {
          return null;
        }
        return windowId;
      }

      function eventTargetsTerminalRoot(event) {
        return Boolean(event.target?.closest?.(".terminal-root"));
      }

      // A conversation on the page takes what is dropped on it for its own
      // message. A terminal shown inside one stays the terminal's.
      function conversationTakesDrop(event) {
        return Boolean(event.target?.closest?.("[data-takes-files]")) && !event.target.closest(".task-talk__terminal");
      }

      function focusTerminalForWindow(windowId) {
        focusTerminal(terminalMap.get(windowId)?.terminal);
      }

      async function sendDroppedFileAttachments(windowId, files) {
        const failure = droppedFilesValidationFailure(files);
        if (failure) {
          showFileDropNotice(failure);
          focusTerminalForWindow(windowId);
          return;
        }

        await uploadInOrder(windowId, undefined, intent => uploadDroppedFiles(windowId, files, intent));
      }

      async function uploadDroppedFiles(windowId, files, intent) {
        const progress = createAttachmentProgressController(windowId, files, intent);
        if (!progress.canUpload()) return;
        try {
          const attachments = await uploadFilesAsAttachments(files, progress);
          progress.submit({
            kind: "attach_files",
            id: windowId,
            operation_id: progress.operationId,
            files: attachments,
          });
        } catch (_error) {
          if (!progress.canUpload()) return;
          progress.fail(FILE_DROP_UPLOAD_FAILURE_MESSAGE);
        } finally {
          focusTerminalForWindow(windowId);
        }
      }

      function installBrowserFileDropBridge() {
        const handleDragOver = (event) => {
          if (!dataTransferHasFiles(event.dataTransfer) || eventTargetsTerminalRoot(event) || conversationTakesDrop(event)) {
            return;
          }
          event.preventDefault();
          event.stopPropagation();
          if (agentWindowIdFromDropEvent(event)) {
            event.dataTransfer.dropEffect = "copy";
          } else {
            event.dataTransfer.dropEffect = "none";
          }
        };

        const handleDrop = (event) => {
          if (!dataTransferHasFiles(event.dataTransfer) || eventTargetsTerminalRoot(event) || conversationTakesDrop(event)) {
            return;
          }
          const files = Array.from(event.dataTransfer?.files || []);
          if (files.length === 0) {
            return;
          }
          event.preventDefault();
          event.stopPropagation();
          const windowId = agentWindowIdFromDropEvent(event);
          if (!windowId) {
            showFileDropNotice(FILE_DROP_AGENT_TARGET_MESSAGE);
            return;
          }
          void sendDroppedFileAttachments(windowId, files);
        };

        window.addEventListener("dragover", handleDragOver, { capture: true, signal });
        window.addEventListener("drop", handleDrop, { capture: true, signal });
      }

      function installNativeFileDropBridge() {
        window.addEventListener("gwt:native-file-drop", (event) => {
          const detail = event.detail || {};
          const paths = Array.isArray(detail.paths)
            ? detail.paths.filter((path) => typeof path === "string" && path.length > 0)
            : [];
          if (paths.length === 0) {
            return;
          }
          const windowId = terminalWindowIdFromPoint(Number(detail.x), Number(detail.y));
          if (!windowId) {
            return;
          }
          const progress = createAttachmentProgressController(
            windowId,
            attachmentFilesFromNativePaths(paths),
          );
          progress.submit({
            kind: "attach_files",
            id: windowId,
            operation_id: progress.operationId,
            files: paths.map((path) => ({
              source: "native_path",
              path,
            })),
          });
          focusTerminal(terminalMap.get(windowId)?.terminal);
        }, { signal });
      }

      return {
        writeClipboardText,
        copyTerminalOutput,
        pasteIntoTerminal,
        installTerminalCopyHandlers,
        installTerminalImagePasteHandlers,
        installTerminalFileDropHandlers,
        installTerminalContextMenuHandlers,
        installTerminalViewportRefreshHandlers,
        handleAttachmentProgress,
        reconcileAttachmentProgress,
        handleAttachmentTransportChange,
        disposeAttachmentProgress,
        sendDroppedFileAttachments,
        installBrowserFileDropBridge,
        installNativeFileDropBridge,
      };
}
