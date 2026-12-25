use super::{
    app_js, index_html, project_route_response, root_js_module_assets, root_js_module_response,
    static_asset_response, static_asset_text, static_assets, AssetBody,
};

fn root_js_module_source(path: &str) -> &'static str {
    root_js_module_assets()
        .iter()
        .find(|asset| asset.path == path)
        .unwrap_or_else(|| panic!("root JS module manifest has no entry for {path}"))
        .source
}

fn js_braced_block_after<'a>(source: &'a str, marker: &str) -> Option<&'a str> {
    let marker_start = source.find(marker)?;
    let search_start = marker_start + marker.len();
    let open = search_start + source[search_start..].find('{')?;
    let mut depth = 0_u32;
    for (offset, byte) in source.as_bytes()[open..].iter().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return source.get((open + 1)..(open + offset));
                }
            }
            _ => {}
        }
    }
    None
}

fn terminal_context_menu_js() -> &'static str {
    root_js_module_source("/terminal-context-menu.js")
}

/// SPEC-3015 — window runtime state helpers extracted from app.js.
fn window_runtime_state_js() -> &'static str {
    root_js_module_source("/window-runtime-state.js")
}

#[test]
fn embedded_web_status_strip_has_no_runtime_completion_indicator() {
    for source in [
        index_html(),
        styles_components_css(),
        root_js_module_source("/operator-shell.js"),
    ] {
        assert!(!source.contains("op-strip-mission"));
        assert!(!source.contains("op-status-strip__cell--mission"));
        assert!(!source.contains("op-status-strip__cell--complete"));
    }
    assert!(!app_js().contains("counts.done"));
    assert!(!app_js().contains("counts?.done"));
    assert!(index_html().contains("id=\"op-briefing\""));
    assert!(index_html().contains("id=\"op-strip-branches\""));
    assert!(static_asset_text("/styles/tokens.css").contains("--color-state-done"));
}

/// Issue #7633 (SPEC #7007 T-015, AC-6/AC-7): the shared status bar and the
/// tab title read the one shared summary in plain English words. The old
/// abbreviations and the encoded `Q9 A3/6` monitor value must not come back.
#[test]
fn embedded_web_status_strip_and_tab_title_use_plain_words() {
    let html = index_html();
    let strip_start = html
        .find("id=\"op-status-strip\"")
        .expect("status strip markup");
    let strip_end = strip_start + html[strip_start..].find("</footer>").expect("strip end");
    let strip = &html[strip_start..strip_end];
    assert!(strip.contains("data-role=\"connection-label\">Connected</span>"));
    for label in [
        "Project", "Running", "Idle", "Blocked", "Work", "Auto-run", "Load",
    ] {
        assert!(
            strip.contains(&format!(
                "<span class=\"op-status-strip__label\">{label}</span>"
            )),
            "status strip must label `{label}` in plain words"
        );
    }
    // Issue #8516: the error cell counts agents, distinct from error notifications.
    assert!(strip.contains(">Agent errors</span>"));
    for abbreviation in [
        ">ONLINE<",
        ">PROJECT<",
        ">RUNNING<",
        ">IDLE<",
        ">BLOCK<",
        ">ERROR<",
        ">WORK<",
        ">ISSUES<",
        ">PERF<",
    ] {
        assert!(
            !strip.contains(abbreviation),
            "status strip must not show the abbreviation {abbreviation}"
        );
    }
    let metadata = root_js_module_source("/project-page-metadata.js");
    assert!(metadata.contains("${running} running · ${blocked} blocked"));
    assert!(!metadata.contains("RUN ${running}"));
    let shell = root_js_module_source("/operator-shell.js");
    assert!(!shell.contains("Q${queue} A${active}"));
    assert!(shell.contains("${queue} queued · ${active} of ${maxActive} active"));
    assert!(!app_js().contains("\"ONLINE\" : \"OFFLINE\""));
}

/// SPEC-3064 Phase 3 (E3) — Project Index window surface extracted from
/// app.js.
fn project_index_search_surface_js() -> &'static str {
    root_js_module_source("/project-index-search-surface.js")
}

/// SPEC-3064 Phase 3 (E4) — Settings windows surface extracted from app.js.
fn settings_surface_js() -> &'static str {
    root_js_module_source("/settings-surface.js")
}

/// SPEC-3064 Phase 3 (E7) — Project & workspace shell chrome surface
/// extracted from app.js.
fn project_shell_surface_js() -> &'static str {
    root_js_module_source("/project-shell-surface.js")
}

/// SPEC-3015 — generated protocol enum contract (see web_protocol_enums.rs).
fn protocol_enums_js() -> &'static str {
    root_js_module_source("/protocol-enums.js")
}

fn workspace_resume_picker_js() -> &'static str {
    root_js_module_source("/workspace-resume-picker-modal.js")
}

fn launch_wizard_surface_js() -> &'static str {
    root_js_module_source("/launch-wizard-surface.js")
}

fn workspace_kanban_surface_js() -> &'static str {
    root_js_module_source("/issue-other-surface.js")
}

fn styles_components_css() -> &'static str {
    static_asset_text("/styles/components.css")
}

fn xterm_js() -> &'static str {
    static_asset_text("/assets/xterm/xterm.mjs")
}

fn xterm_fit_js() -> &'static str {
    static_asset_text("/assets/xterm/addon-fit.mjs")
}

fn xterm_css() -> &'static str {
    static_asset_text("/assets/xterm/xterm.css")
}

#[test]
fn embedded_web_registers_the_browser_favicon_as_a_binary_asset() {
    let asset = static_assets()
        .iter()
        .find(|asset| asset.route == "/favicon.ico")
        .expect("favicon must be served by the embedded asset manifest");

    assert!(
        matches!(asset.body, AssetBody::Bytes(bytes) if !bytes.is_empty()),
        "favicon must embed the packaged application icon",
    );

    let response = static_asset_response(asset, &axum::http::HeaderMap::new());
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("image/x-icon"),
    );
}

fn frontend_bundle_source() -> &'static str {
    concat!(
        include_str!("../web/index.html"),
        "\n",
        include_str!("../web/styles/app.css"),
        "\n",
        include_str!("../web/app.js"),
        "\n",
        include_str!("../web/frontend-route.js"),
        "\n",
        include_str!("../web/branch-list-state.js"),
        "\n",
        include_str!("../web/board-surface.js"),
        "\n",
        include_str!("../web/agent-kanban-surface.js"),
        "\n",
        include_str!("../web/issue-other-surface.js"),
        "\n",
        include_str!("../web/update-cta.js"),
        "\n",
        include_str!("../web/terminal-context-menu.js"),
        "\n",
        // SPEC-3064 Phase 3 (E2) — terminal attachment/clipboard handlers
        // moved out of app.js; bundle-level content contracts keep matching
        // against the shipped module set.
        include_str!("../web/terminal-attachments.js"),
        "\n",
        include_str!("../web/attachment-upload.js"),
        "\n",
        // SPEC-3064 Phase 3 (E3) — Project Index window surface moved out
        // of app.js.
        include_str!("../web/project-index-search-surface.js"),
        "\n",
        // SPEC-3064 Phase 3 (E4) — Settings windows surface moved out of
        // app.js.
        include_str!("../web/settings-surface.js"),
        "\n",
        // SPEC-3064 Phase 3 (E5) — Launch Wizard surface moved out of
        // app.js.
        include_str!("../web/launch-wizard-surface.js"),
        "\n",
        // SPEC-3064 Phase 3 (E6b) — Branches window & cleanup surface moved
        // out of app.js.
        include_str!("../web/branches-cleanup-surface.js"),
        "\n",
        // SPEC-3064 Phase 3 (E6c) — Board & Logs window surface moved out
        // of app.js.
        include_str!("../web/board-logs-surface.js"),
        "\n",
        // SPEC-3064 Phase 3 (E6d) — Knowledge Bridge (Kanban) window
        // surface moved out of app.js.
        include_str!("../web/knowledge-kanban-surface.js"),
        "\n",
        // SPEC-3064 Phase 3 (E6e) — Profile window surface moved out of
        // app.js.
        include_str!("../web/profile-window-surface.js"),
        "\n",
        // SPEC-3064 Phase 3 (E7) — Project & workspace shell chrome surface
        // moved out of app.js.
        include_str!("../web/project-shell-surface.js")
    )
}

/// Issue #2694 Phase D: surface that combines the embedded HTML with the
/// stylesheets served via separate routes (`/styles/{tokens,typography,
/// components,app}.css`). Tests that previously grepped the inline
/// `<style>` block in `index.html` continue to find the same selectors and
/// custom properties after that block was moved to `/styles/app.css`.
fn frontend_styles_bundle() -> &'static str {
    concat!(
        include_str!("../web/index.html"),
        "\n",
        include_str!("../web/styles/tokens.css"),
        "\n",
        include_str!("../web/styles/typography.css"),
        "\n",
        include_str!("../web/styles/components.css"),
        "\n",
        include_str!("../web/styles/app.css")
    )
}

#[test]
fn embedded_web_terminal_copy_shortcut_uses_ctrl_shift_c() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("function installTerminalCopyHandlers"),
        "expected web terminal copy handler bootstrap in embedded html",
    );
    assert!(
        html.contains("terminal.attachCustomKeyEventHandler"),
        "expected xterm custom key handler for copy shortcut",
    );
    assert!(
        html.contains("event.ctrlKey"),
        "expected Ctrl modifier handling in embedded html",
    );
    assert!(
        html.contains("event.shiftKey"),
        "expected Shift modifier handling in embedded html",
    );
}

#[test]
fn embedded_web_terminal_copy_shortcut_module_is_registered() {
    let paths: Vec<&str> = root_js_module_assets()
        .iter()
        .map(|asset| asset.path)
        .collect();
    assert!(
        paths.contains(&"/terminal-copy-shortcut.js"),
        "expected terminal copy shortcut helper to be served as a root JS module",
    );
}

#[test]
fn embedded_web_issue_monitor_is_integrated_into_the_issue_surface() {
    let paths: Vec<&str> = root_js_module_assets()
        .iter()
        .map(|asset| asset.path)
        .collect();
    assert!(
        !paths.contains(&"/issue-monitor-surface.js"),
        "the retired independent Issues asset must not be served"
    );

    let html = app_js();
    assert!(
        !html.contains("createIssueMonitorSurface"),
        "app.js must not import or instantiate the retired monitor presenter"
    );
    assert!(
        !html.contains("surface === \"issue-monitor\""),
        "the canvas must not mount a second Issues surface"
    );
    assert!(
        html.contains("preset === \"issue_monitor\"") && html.contains("return \"knowledge\";"),
        "legacy issue_monitor windows must render through the Knowledge Issue surface"
    );
    assert!(
        !index_html().contains("data-preset=\"issue_monitor\""),
        "the retired issue_monitor preset must not be exposed"
    );
    let surface_js = root_js_module_source("/knowledge-kanban-surface.js");
    assert!(
        surface_js.contains("applyIssueMonitorStatus")
            && surface_js.contains("scheduleIssueMonitorProjectionRefresh")
            && surface_js.contains("monitorStateView"),
        "the canonical Issue surface must own monitor status, invalidation, and row rendering"
    );
    assert!(
        html.contains("applyKnowledgeIssueMonitorStatus(event.status || {})"),
        "status events must update the canonical Issue surface"
    );
    assert!(
        html.contains("case \"open-issue-monitor\":")
            && html.contains("focusOrSpawnPreset(\"issue\")"),
        "the operator status strip must focus or spawn the canonical Issue preset"
    );
    assert!(
        html.contains("case \"issue_monitor_status\""),
        "app.js must handle Issues status events"
    );
    assert!(
        html.contains("case \"issue_monitor_inbox\""),
        "app.js must handle Issues inbox events"
    );
    assert!(
        html.contains("case \"issue_monitor_toast\""),
        "app.js must handle Issues toast events"
    );
}

#[test]
fn embedded_web_issue_surface_exposes_monitor_priority_and_project_controls() {
    let surface_js = root_js_module_source("/knowledge-kanban-surface.js");
    let settings_js = settings_surface_js();

    assert!(
        surface_js.contains("settings:open")
            && surface_js.contains(r#"section: "issues""#)
            && settings_js.contains("set_issue_monitor_autonomous_mode")
            && settings_js.contains("set_project_autonomy")
            && !surface_js.contains("set_issue_monitor_enabled")
            && !settings_js.contains("set_issue_monitor_enabled")
            && settings_js.contains("set_issue_monitor_max_active_agents")
            && !surface_js.contains("set_issue_monitor_max_active_agents"),
        "Issues must delegate project controls to Settings without duplicate capacity editing"
    );
    assert!(
        surface_js.contains("issue_monitor_queue_move"),
        "Issues must send terminal queue move events"
    );
    assert!(
        surface_js.contains("↑")
            && surface_js.contains("↓")
            && surface_js.contains("Move up")
            && surface_js.contains("Move down"),
        "Issue rows must expose icon priority controls with accessible labels"
    );
    assert!(
        surface_js.contains("Start") && surface_js.contains("Stop"),
        "Issues processing control must use Start/Stop labels"
    );
    assert!(
        surface_js.contains("Agent settings")
            && surface_js.contains("Project Agent settings")
            && surface_js.contains("issue_monitor_configure_profile"),
        "Issue surface must retain row Agent settings and shortcut configuration"
    );
    assert!(
        surface_js.contains("exclusion_reason") && surface_js.contains("Unknown (${state})"),
        "Issue rows must show exclusion reasons and preserve unknown monitor states"
    );
}

#[test]
fn embedded_web_issue_monitor_allowed_labels_reuses_operator_controls() {
    let surface_js = root_js_module_source("/knowledge-kanban-surface.js");
    let settings_js = settings_surface_js();
    assert!(
        settings_js.contains("set_issue_monitor_allowed_labels")
            && settings_js.contains("allowed_labels")
            && surface_js.contains("label_excluded_count")
            && surface_js.contains("label_excluded_issues"),
        "Settings must edit allowed labels while Issues retains server exclusion evidence"
    );
    assert!(
        settings_js.contains(r#"labels.setAttribute("role", "group")"#)
            && settings_js.contains(r#"checkbox.type = "checkbox""#)
            && settings_js.contains("settings-label-options")
            && settings_js.contains("createRepositoryLabelChip")
            && settings_js.contains("get_repository_labels")
            && settings_js.contains("settings-field")
            && !settings_js.contains(r#"field(group("Target"), "Allowed labels", "text""#)
            && !surface_js
                .contains(r#"<details class="knowledge-monitor-labels knowledge-monitor-candidate">"#),
        "allowed labels must use existing Operator Settings controls instead of inline Issue details"
    );
}

#[test]
fn embedded_web_terminal_windows_ctrl_c_copy_clears_selection() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("from \"/terminal-copy-shortcut.js\""),
        "expected app.js to import the terminal copy shortcut classifier",
    );
    assert!(
        html.contains("classifyTerminalCopyKeyEvent"),
        "expected app.js to classify Windows Ctrl+C terminal copy before xterm handles input",
    );
    assert!(
        html.contains("clearSelectionAfterCopy"),
        "expected Windows Ctrl+C terminal copy to carry a selection-clear decision",
    );
    assert!(
        html.contains("terminal.clearSelection"),
        "expected Windows Ctrl+C terminal copy to clear the terminal selection after copying",
    );
}

#[test]
fn embedded_web_terminal_drag_selection_copies_on_mouseup() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("terminalRoot.addEventListener(\"mousedown\""),
        "expected drag selection tracking in embedded html",
    );
    assert!(
        html.contains("window.addEventListener(\"mouseup\"") && html.contains("handleMouseUp"),
        "expected mouse release copy handling in embedded html",
    );
    assert!(
        html.contains("function copyTerminalSelection"),
        "expected clipboard copy helper in embedded html",
    );
    assert!(
        html.contains("navigator.clipboard.writeText"),
        "expected clipboard write path in embedded html",
    );
}

#[test]
fn embedded_web_terminal_clipboard_fallback_restores_terminal_focus() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("restoreFocus"),
        "expected clipboard fallback to invoke restoreFocus after textarea copy",
    );
    assert!(
        html.contains("writeClipboardText(selection") && html.contains("runtime.terminal.focus()"),
        "expected selection copy path to pass terminal focus restoration",
    );
}

#[test]
fn embedded_web_terminal_clipboard_async_path_restores_focus() {
    let html = frontend_bundle_source();
    let async_copy = regex::Regex::new(
            r"await\s+navigator\.clipboard\.writeText\(text\);\s*restoreFocus\?\.\(\);\s*return\s+true;",
        )
        .expect("valid regex");

    assert!(
        async_copy.is_match(html),
        "expected async clipboard success path to restore terminal focus before returning",
    );
}

#[test]
fn embedded_web_terminal_overlay_text_is_copyable() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("className = \"overlay-copy-button\"")
            && html.contains("Copy")
            && html.contains("copyTerminalOverlayMessage"),
        "expected terminal overlay to expose an explicit copy button wired to the overlay message",
    );
    assert!(
        html.contains(".terminal-overlay.visible")
            && html.contains("user-select: text")
            && html.contains("pointer-events: auto"),
        "expected visible terminal overlays to allow normal text selection",
    );
    assert!(
        html.contains("writeClipboardText(messageEl.textContent"),
        "expected overlay copy to reuse the shared clipboard writer",
    );
}

#[test]
fn embedded_web_terminal_image_paste_sends_backend_event_without_text_fallback() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("function installTerminalImagePasteHandlers"),
        "expected terminal image paste handler bootstrap in embedded html",
    );
    assert!(
        html.contains("terminalRoot.addEventListener(\"paste\""),
        "expected paste listener to be installed on the terminal root",
    );
    assert!(
        html.contains("event.clipboardData?.items"),
        "expected paste handler to inspect clipboard items",
    );
    assert!(
        html.contains("SUPPORTED_IMAGE_PASTE_MIME_TYPES"),
        "expected paste handler to constrain supported image MIME types",
    );
    assert!(
        html.contains("event.preventDefault();") && html.contains("event.stopPropagation();"),
        "expected image paste to suppress duplicate text paste injection",
    );
    assert!(
        html.contains("kind: \"paste_image_uploaded\"")
            && html.contains("uploadPastedImage")
            && html.contains("uploadAttachmentFile")
            && html.contains("mime_type")
            && html.contains("filename"),
        "expected image paste backend event with uploaded payload, MIME type, and filename",
    );
}

#[test]
fn embedded_web_terminal_file_drop_sends_attach_files_event() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("function installTerminalFileDropHandlers"),
        "expected terminal file drop handler bootstrap in embedded html",
    );
    assert!(
        html.contains("terminalRoot.addEventListener(\"dragover\"")
            && html.contains("terminalRoot.addEventListener(\"drop\""),
        "expected dragover/drop listeners to be scoped to the terminal root",
    );
    assert!(
        html.contains("event.dataTransfer?.files")
            && html.contains("uploadFilesAsAttachments")
            && html.contains("createAttachmentProgressController"),
        "expected browser file drops to upload files with visible progress",
    );
    assert!(
        html.contains("kind: \"attach_files\"")
            && html.contains("source: \"uploaded\"")
            && html.contains("upload_id")
            && html.contains("operation_id"),
        "expected browser file drops to send uploaded attach_files payloads with operation ids",
    );
    assert!(
        html.contains("attachmentProgressControllers")
            && html.contains("handleAttachmentProgress")
            && html.contains("workspaceWindowElement")
            && !html.contains("attachment-progress__cancel"),
        "expected attachment progress to be scoped to the Agent window without a Cancel action",
    );
    let drop_start = html
        .find("function installTerminalFileDropHandlers")
        .expect("file drop handler source");
    let drop_end = html[drop_start..]
        .find("function installTerminalContextMenuHandlers")
        .expect("next terminal handler source")
        + drop_start;
    let drop_source = &html[drop_start..drop_end];
    assert!(
        !drop_source.contains("SUPPORTED_IMAGE_PASTE_MIME_TYPES"),
        "generic file drops must not inherit the clipboard image MIME allow-list",
    );
    assert!(
        !drop_source.contains("MAX_TOTAL_FILE_DROP_BYTES")
            && !drop_source.contains("droppedFilesWithinTotalSizeLimit"),
        "browser file drops must not enforce the legacy total payload guard",
    );
    assert!(
        !drop_source.contains("Promise.all("),
        "browser file drops must not read every dropped file concurrently",
    );
    assert!(
        html.contains("terminal.focus();"),
        "expected file drop paths to restore terminal focus after sending",
    );
}

#[test]
fn embedded_web_native_file_drop_maps_pointer_to_terminal() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("window.addEventListener(\"gwt:native-file-drop\""),
        "expected native WebView file drops to be bridged through a frontend custom event",
    );
    assert!(
        html.contains("document.elementFromPoint")
            && html.contains(".terminal-root")
            && html.contains(".workspace-window"),
        "expected native drops to map the WebView pointer to the terminal under it",
    );
    assert!(
        html.contains("source: \"native_path\"")
            && html.contains("kind: \"attach_files\"")
            && html.contains("operation_id"),
        "expected native drops to send native_path attach_files payloads with operation ids",
    );
}

#[test]
fn embedded_web_terminal_context_menu_pastes_text_and_images() {
    let html = frontend_bundle_source();
    let context_menu_source = terminal_context_menu_js();

    assert!(
        html.contains("createTerminalContextMenuController"),
        "expected app.js to install the terminal context menu controller",
    );
    assert!(
        html.contains("terminal.paste(text)"),
        "expected context menu text paste to flow through xterm paste",
    );
    assert!(
        html.contains("navigator.clipboard?.readText")
            && html.contains("navigator.clipboard?.read"),
        "expected Paste to use async clipboard text and item APIs",
    );
    assert!(
        context_menu_source.contains("textContent = \"Paste\""),
        "terminal context menu user-facing action must be English",
    );
    assert!(
        context_menu_source.contains("readClipboardItems")
            && context_menu_source.contains("pasteImage")
            && html.contains("paste_image_uploaded"),
        "expected context menu Paste to preserve uploaded image paste routing",
    );
}

#[test]
fn embedded_web_terminal_writes_refresh_viewport_after_xterm_parse() {
    let html = frontend_bundle_source();
    let streaming_merge = regex::Regex::new(
            r"(?s)const terminalOutputBatcher = createTerminalOutputBatcher\(\{[\s\S]*?mergeChunks:\s*\(chunks,\s*windowId\)\s*=>\s*\{[\s\S]*?decoderMap\.get\(windowId\)[\s\S]*?chunks\s*\.\s*map\(\(chunk\) => decoder\.decode\(decodeBase64\(chunk\),\s*\{\s*stream:\s*true\s*\}\)\)",
        )
        .expect("valid regex");
    let streaming_enqueue = regex::Regex::new(
            r"(?s)function writeOutput\(windowId, base64\) \{[\s\S]*?terminalOutputBatcher\.enqueue\(\s*windowId,\s*base64\s*\);",
        )
        .expect("valid regex");
    let streaming_hidden_pending = regex::Regex::new(
            r"(?s)function writeOutput\(windowId, base64\) \{[\s\S]*?terminalOutputBatcher\.enqueue\(\s*windowId,\s*base64\s*\);\s*if \(!canRefreshTerminalViewport\(windowId\)\) \{\s*markTerminalViewportRefreshPending\(windowId\);",
        )
        .expect("valid regex");
    let streaming_write = regex::Regex::new(
            r"(?s)const terminalOutputBatcher = createTerminalOutputBatcher\(\{[\s\S]*?write:\s*\(windowId,\s*text,\s*onWritten\)\s*=>\s*\{[\s\S]*?runtime\.outputWrites\+\+;\s*try\s*\{\s*runtime\.terminal\.write\(text,\s*\(\)\s*=>\s*\{\s*runtime\.outputWrites--;\s*onWritten\(\);\s*\}\);[\s\S]*?onFlush:\s*\(windowId\)\s*=>\s*\{[\s\S]*?scheduleTerminalViewportRefresh\(windowId\);[\s\S]*?\},[\s\S]*?\}\);",
        )
        .expect("valid regex");
    // SPEC-2008 Phase 26.B / FR-056: snapshot replays must force the
    // activation sequence (refresh -> fit -> sendGeometry) or mark a
    // pending refresh if the terminal is hidden, otherwise the hidden
    // short-circuit on a background tab leaves xterm with stale cell
    // metrics and dead scrollback wheel until the next OS resize.
    let snapshot_write = regex::Regex::new(
            r"(?s)createTerminalSnapshotWriteCoordinator\(\{[\s\S]*?onLatestSnapshotWritten:\s*\(\)\s*=>\s*\{[\s\S]*?try\s*\{\s*terminalOutputBatcher\.finishSnapshot\(windowId\);\s*forceTerminalViewportRefresh\(windowId,\s*\{\s*shouldPersistGeometry:\s*true\s*\}\);[\s\S]*?\}\s*finally\s*\{[\s\S]*?terminalOutputBatcher\.schedulePending\(windowId\);",
        )
        .expect("valid regex");
    let snapshot_activation = regex::Regex::new(
            r"(?s)function forceTerminalViewportRefresh\(windowId,[\s\S]*?viewportRefreshPending = true[\s\S]*?runTerminalActivationSequence\(\{[\s\S]*?shouldFocus:\s*false,[\s\S]*?shouldPersistGeometry,[\s\S]*?sendGeometry,[\s\S]*?\}\);",
        )
        .expect("valid regex");
    let refresh_call =
        regex::Regex::new(r"runtime\.terminal\.refresh\(0,\s*runtime\.terminal\.rows\s*-\s*1\);")
            .expect("valid regex");

    assert!(
        html.contains("function scheduleTerminalViewportRefresh(windowId)"),
        "expected terminal viewport refresh scheduling helper",
    );
    assert!(
        html.contains("createTerminalViewportRefreshScheduler({")
            && html.contains("terminalViewportRefreshScheduler.enqueue(windowId)"),
        "expected terminal runtime to route viewport refreshes through the shared scheduler",
    );
    assert!(
        html.contains(
            r#"import { createTerminalOutputBatcher } from "/terminal-output-buffer.js";"#
        ),
        "expected app.js to import the terminal output batcher root module",
    );
    assert!(
        streaming_merge.is_match(html),
        "expected terminal output batcher to decode encoded chunks during scheduled flush",
    );
    assert!(
        streaming_enqueue.is_match(html),
        "expected streaming terminal output to enqueue encoded chunks without receive-path decode",
    );
    assert!(
        streaming_hidden_pending.is_match(html),
        "expected streaming terminal output to mark hidden terminals for pending viewport refresh",
    );
    assert!(
        streaming_write.is_match(html),
        "expected terminal output batch flushes to refresh viewport after xterm parses them",
    );
    assert!(
        snapshot_write.is_match(html),
        "expected terminal snapshots to refresh viewport after xterm parses them",
    );
    assert!(
            snapshot_activation.is_match(html),
            "expected terminal snapshots to force runTerminalActivationSequence when visible and mark pending while hidden (FR-056)",
        );
    assert!(
        html.contains("viewportRefreshPending: false")
            && html.contains("runtime.viewportRefreshPending = true")
            && html.contains("consumePendingTerminalViewportRefresh")
            && html.contains("rearmRefreshOnVisible({"),
        "expected hidden viewport refreshes to stay pending, then be consumed before the shared activation scheduler runs",
    );
    assert!(
        html.contains("document.addEventListener(\"visibilitychange\"")
            && html.contains("rearmVisibleTerminalViewportRefreshes();"),
        "expected document visibility restore to re-arm visible terminal refreshes",
    );
    assert!(
        html.contains("terminalOutputBatcher.beginSnapshot(windowId);")
            && html.contains("terminalOutputBatcher.finishSnapshot(windowId);"),
        "expected snapshot receipt to discard old output and completion to resume its bounded suffix",
    );
    assert!(
        html.contains("terminalViewportRefreshScheduler?.clear(windowId);"),
        "expected terminal cleanup to clear pending shared viewport refreshes",
    );
    assert!(
        html.contains("function canRefreshTerminalViewport(windowId)")
            && html.contains("viewportEligibleForRefresh({")
            && refresh_call.is_match(html),
        "expected terminal viewport refresh predicate to delegate to viewportEligibleForRefresh",
    );
    assert!(
            !html.contains(
                "runtime.terminal.write(decoder.decode(decodeBase64(base64), { stream: true }), () => {\n          fitTerminal(windowId, false);"
            ) && !html.contains(
                "runtime.terminal.write(decoder.decode(decodeBase64(base64)), () => {\n          fitTerminal(windowId, false);"
            ),
            "expected terminal output refresh to avoid geometry refits on every PTY chunk",
        );
    // Fixed panes fit the terminal grid without persisting old canvas geometry.
    assert!(
        html.contains("scheduleTerminalFit(windowData.id, true)")
            && html.contains("send(updateTerminalGridMessage(windowId, cols, rows))"),
        "expected fitted terminals to update their grid in the fixed surface host",
    );
    assert!(
        !html.contains("element.classList.contains(\"minimized\")")
            && !html.contains("const wasMinimized ="),
        "expected the restore-from-minimized resize branch to be removed under camera-focus",
    );
}

#[test]
fn embedded_web_terminal_runtime_buffers_writes_until_initial_fit_handshake() {
    // SPEC-2008 Phase 26.A / FR-057 — writeOutput and
    // replaceTerminalSnapshot must hold incoming bytes until the
    // initial runTerminalActivationSequence has run, otherwise the
    // first Claude Code bytes (generated at the backend's spawn
    // cols/rows) get written into xterm's default 80×24 grid and
    // stay layout-locked there until the next manual resize.
    let html = frontend_bundle_source();
    // The initial-fit reservation must dispatch to completeInitialFitHandshake,
    // including when rAF stalls, keeping the handshake gated on real layout (see helper
    // below). Works caches keep a layout box while hidden; ordinary hidden
    // windows still wait for reveal. Inlining replay before fit would
    // defeat the bounded output queue (CodeRabbit PR #2693 concern).
    let create_runtime_handshake = regex::Regex::new(
            r#"(?s)isReady: false,[\s\S]*?handshakeAttempts: 0,[\s\S]*?\};\s*terminalMap\.set\(windowId, runtime\);\s*if \(typeof reconcileAttachmentProgress === "function"\) reconcileAttachmentProgress\(\);\s*decoderMap\.set\(windowId, new TextDecoder\(\)\);[\s\S]*?scheduleInitialFitHandshake\(windowId\);\s*if \(replacedSession\) requestSocketSnapshots\(\);\s*return runtime;"#,
        )
        .expect("valid regex");
    let scheduled_handshake = regex::Regex::new(
            r#"(?s)function scheduleInitialFitHandshake\(windowId\) \{[\s\S]*?runtime\.initialFitCancel = scheduleTerminalInitialFit\(\(\) => \{\s*runtime\.initialFitCancel = null;\s*if \(terminalMap\.get\(windowId\) === runtime\) completeInitialFitHandshake\(windowId\);"#,
        )
        .expect("valid regex");
    // The helper must (a) bail on hidden windows outside the measurable
    // Works cache layout, and (b) mark ready only after activation succeeds.
    let handshake_helper = regex::Regex::new(
            r#"(?s)function completeInitialFitHandshake\(windowId\) \{[\s\S]*?if \(!runtime \|\| runtime\.isReady\) \{[\s\S]*?return;[\s\S]*?\}[\s\S]*?if \(!\(worksHost && worksSurface\?\.contains\(windowId\)\) && !canRefreshTerminalViewport\(windowId\)\) \{[\s\S]*?return;[\s\S]*?\}[\s\S]*?const activation = runTerminalActivationSequence\(\{[\s\S]*?\}\);\s*if \(!activation\.ran\) \{[\s\S]*?retryInitialFitHandshake\(windowId, runtime,[\s\S]*?return;[\s\S]*?\}\s*runtime\.handshakeAttempts = 0;\s*runtime\.isReady = true;[\s\S]*?if \(pendingSnapshotMap\.has\(windowId\)\) \{\s*runtime\.snapshotWriteCoordinator\.start\(\);\s*\}[\s\S]*?terminalOutputBatcher\.schedulePending\(windowId\);"#,
        )
        .expect("valid regex");
    // Hidden → visible activation path also needs to drive the
    // handshake — otherwise a window created hidden never drains
    // its deferred buffer until the user manually resizes.
    let reveal_completes_handshake = regex::Regex::new(
            r#"(?s)function scheduleTerminalFocusActivation\(\s*windowId,[\s\S]*?\)\s*\{[\s\S]*?runTerminalActivationSequence\(\{[\s\S]*?\}\);[\s\S]*?if \(activeRuntime\.isReady === false\) \{\s*completeInitialFitHandshake\(windowId\);"#,
        )
        .expect("valid regex");
    let write_gate = regex::Regex::new(
            r#"(?s)canWrite: \(windowId\) => \{\s*const runtime = terminalMap\.get\(windowId\);\s*return runtime\?\.isReady === true\s*&& runtime\.snapshotWriteCoordinator\?\.shouldDeferOutput\(\) !== true"#,
        )
        .expect("valid regex");
    let snapshot_gate = regex::Regex::new(
            r#"(?s)function replaceTerminalSnapshot\(windowId, base64\) \{[\s\S]*?pendingSnapshotMap\.set\(windowId, base64\);[\s\S]*?if \(!runtime \|\| runtime\.isReady === false\) \{\s*return;\s*\}[\s\S]*?runtime\.snapshotWriteCoordinator\.start\(\);"#,
        )
        .expect("valid regex");

    assert!(
            create_runtime_handshake.is_match(html),
            "expected createTerminalRuntime to dispatch its initial-fit handshake through completeInitialFitHandshake instead of inlining the replay (FR-057, CodeRabbit fix)",
        );
    assert!(
            scheduled_handshake.is_match(html),
            "expected the frame/timer reservation to dispatch the initial-fit handshake only for the current runtime (Issue #5016 CFIT)",
        );
    assert!(
            handshake_helper.is_match(html),
            "expected completeInitialFitHandshake to defer ordinary hidden windows, permit measurable Works caches, and only set isReady=true after activation succeeds (FR-057)",
        );
    assert!(
            reveal_completes_handshake.is_match(html),
            "expected scheduleTerminalFocusActivation to invoke completeInitialFitHandshake on hidden -> visible so windows created hidden can drain bounded output (FR-057, CodeRabbit fix)",
        );
    assert!(
            write_gate.is_match(html),
            "expected the bounded queue to write only after real initial fit and snapshot completion (FR-057)",
        );
    assert!(
        !html.contains("pendingOutputMap") && !html.contains("deferredWrites"),
        "expected one bounded RAW queue across missing, unfit and hidden terminals",
    );
    assert!(
            snapshot_gate.is_match(html),
            "expected replaceTerminalSnapshot to re-queue into pendingSnapshotMap when runtime.isReady === false (FR-057)",
        );
    // Sanity: legacy "snapshot replay runs synchronously before fit"
    // structure must no longer be present, otherwise the regression
    // can land alongside the new gate and still cause the bug.
    let legacy_sync_replay = regex::Regex::new(
            r#"(?s)requestAnimationFrame\(\(\) => fitTerminal\(windowId,\s*true\)\);\s*const snapshot = pendingSnapshotMap\.get\(windowId\);"#,
        )
        .expect("valid regex");
    assert!(
            !legacy_sync_replay.is_match(html),
            "legacy synchronous snapshot replay before initial fit must be removed (FR-057 regression guard)",
        );

    // Issue #2832 — SPEC-2008 Phase 26.A regression fix: the
    // visibility predicate (canRefreshTerminalViewport) only checks
    // `.hidden` and `.minimized`. It does NOT catch the case where
    // the element is structurally visible but layout has not yet
    // propagated, leaving the parent container at 0×0 at the moment
    // the initial-fit rAF fires. In that state fitAddon.fit() resolves
    // against the 0-sized box and silently leaves xterm at the
    // default 80×24 grid; flushing deferredWrites then renders the
    // post-launch Claude Code output corrupted, with the
    // resize-recovers-on-move signature documented in
    // .gwt/work/memory.md 2026-05-13.
    let layout_box_gate = regex::Regex::new(
            r#"(?s)function completeInitialFitHandshake\(windowId\) \{[\s\S]*?if \(!\(worksHost && worksSurface\?\.contains\(windowId\)\) && !canRefreshTerminalViewport\(windowId\)\) \{[\s\S]*?return;[\s\S]*?\}[\s\S]*?if \(!terminalContainerHasLayoutBox\(windowId\)\) \{\s*retryInitialFitHandshake\(windowId, runtime,[\s\S]*?\);\s*return;\s*\}"#,
        )
        .expect("valid regex");
    assert!(
            layout_box_gate.is_match(html),
            "expected completeInitialFitHandshake to defer (and rAF-retry) while terminalContainerHasLayoutBox returns false so deferredWrites do not flush into xterm's default 80x24 grid before fit can resolve real cols/rows (Issue #2832)",
        );
    assert!(
            html.contains("elementHasLayoutBox,"),
            "expected app.js to import elementHasLayoutBox from terminal-viewport-reflow.js (Issue #2832)",
        );
    assert!(
            html.contains("function terminalContainerHasLayoutBox(windowId)"),
            "expected app.js to expose terminalContainerHasLayoutBox so the handshake can gate on layout (Issue #2832)",
        );
    assert!(
            html.contains("const terminalHost = runtime?.terminal?.element?.parentElement;")
                && html.contains("return elementHasLayoutBox(terminalHost);"),
            "expected terminalContainerHasLayoutBox to measure the actual xterm host before falling back to the outer workspace window (Issue #2839)",
        );
    assert!(
            html.contains("const HANDSHAKE_RETRY_LIMIT ="),
            "expected app.js to declare HANDSHAKE_RETRY_LIMIT so the retry loop has a ceiling (Issue #2832)",
        );
}

#[test]
fn embedded_web_focus_activation_retries_on_unsettled_layout_box() {
    // Issue #2937 (#2832 parity for the focus trigger): the focus-change
    // reflow path must not be a one-shot silent no-op. When
    // runTerminalActivationSequence returns { ran: false } — e.g. a
    // tab-group member revealed before its container layout box settles —
    // scheduleTerminalFocusActivation must re-arm a bounded rAF retry
    // (activationAttempts capped by HANDSHAKE_RETRY_LIMIT), exactly like
    // completeInitialFitHandshake does for the initial fit. Without this
    // the revealed terminal keeps the stale grid until a manual resize.
    let html = frontend_bundle_source();
    let focus_retry = regex::Regex::new(
            r#"(?s)function scheduleTerminalFocusActivation\([\s\S]*?const activation = runTerminalActivationSequence\(\{[\s\S]*?\}\);[\s\S]*?if \(!activation\.ran\) \{[\s\S]*?activationAttempts[\s\S]*?HANDSHAKE_RETRY_LIMIT[\s\S]*?scheduleTerminalFocusActivation\(windowId,[\s\S]*?return;\s*\}"#,
        )
        .expect("valid regex");
    assert!(
            focus_retry.is_match(html),
            "expected scheduleTerminalFocusActivation to re-arm a bounded retry (activationAttempts <= HANDSHAKE_RETRY_LIMIT) when runTerminalActivationSequence returns !ran (Issue #2937)",
        );
    let runtime_init =
        regex::Regex::new(r#"(?s)activationFrame: null,[\s\S]*?activationAttempts: 0,"#)
            .expect("valid regex");
    assert!(
            runtime_init.is_match(html),
            "expected createTerminalRuntime to initialize activationAttempts so the focus-path retry has a bounded counter (Issue #2937)",
        );
    let refresh_settlement = regex::Regex::new(
            r#"(?s)const hasAuthoritativePendingRefresh =\s*activeRuntime\.viewportRefreshPending === true;[\s\S]*?const hasPendingRefresh =\s*hasAuthoritativePendingRefresh \|\|[\s\S]*?terminalViewportRefreshScheduler\?\.hasPending\?\.\(windowId\) === true;[\s\S]*?runTerminalActivationSequence\(\{[\s\S]*?hasPendingRefresh,[\s\S]*?\}\);[\s\S]*?const refreshSettlement = resolveTerminalViewportRefreshSettlement\(\{[\s\S]*?activationRan:\s*activation\.ran,[\s\S]*?shouldPersistGeometry,[\s\S]*?hasAuthoritativePendingRefresh,[\s\S]*?\}\);[\s\S]*?if \(refreshSettlement\.shouldUpdate\) \{[\s\S]*?activeRuntime\.viewportRefreshPending = refreshSettlement\.pending;[\s\S]*?\}[\s\S]*?if \(!activation\.ran\)[\s\S]*?if \(activation\.fastPath\)"#,
        )
        .expect("valid regex");
    assert!(
            refresh_settlement.is_match(html),
            "expected failed authoritative activation to rearm viewportRefreshPending before retry exhaustion and successful activation to clear it before the fast-path return (SPEC-2008 FR-122)",
        );
    let persisted_fit_settlement = regex::Regex::new(
            r#"(?s)runTerminalFitRequest\(\{[\s\S]*?persist,[\s\S]*?markPending:[\s\S]*?clearPending:[\s\S]*?viewportRefreshPending = false[\s\S]*?activate:"#,
        )
        .expect("valid regex");
    assert!(
            persisted_fit_settlement.is_match(html),
            "expected successful persisted fits to clear authoritative pending state while failed/hidden fits remain pending (SPEC-2008 FR-122)",
        );
    let retry_restart = regex::Regex::new(
            r#"(?s)function scheduleTerminalFocusActivation\(\s*windowId,\s*\{[\s\S]*?restartRetryBudget\s*=\s*false[\s\S]*?\}\s*=\s*\{\},\s*\)\s*\{[\s\S]*?if \(restartRetryBudget\) \{\s*runtime\.activationAttempts = 0;\s*\}[\s\S]*?if \(runtime\.activationFrame !== null\) \{\s*return;"#,
        )
        .expect("valid regex");
    assert!(
            retry_restart.is_match(html),
            "expected an external authoritative activation to restart the bounded retry budget before the coalesced-frame early return (SPEC-2008 FR-122)",
        );
    for reason in [
        "force_refresh_retry",
        "visibility_reveal",
        "visibility_restore",
    ] {
        let external_restart = regex::Regex::new(&format!(
                r#"(?s)scheduleTerminalFocusActivation\(windowId,\s*\{{[\s\S]*?reason:\s*"{reason}",\s*restartRetryBudget:\s*true"#
            ))
            .expect("valid regex");
        assert!(
            external_restart.is_match(html),
            "expected {reason} to restart a previously exhausted activation retry budget (SPEC-2008 FR-122)",
        );
    }
    assert_eq!(
        html.matches("restartRetryBudget: true").count(),
        3,
        "internal retries and topmost focus must not restart the bounded activation retry budget",
    );
}

#[test]
fn embedded_web_plain_redraw_does_not_clear_authoritative_pending_refresh() {
    let html = frontend_bundle_source();
    let fallback_start = html
        .find("function scheduleTerminalViewportRefresh(")
        .expect("scheduleTerminalViewportRefresh must exist");
    let redraw_start = html[fallback_start..]
        .find("function refreshTerminalViewport(")
        .map(|offset| fallback_start + offset)
        .expect("refreshTerminalViewport must follow the scheduler");
    assert!(
        !html[fallback_start..redraw_start].contains("viewportRefreshPending = false"),
        "plain fallback redraw must not clear authoritative pending refresh state (SPEC-2008 FR-122)",
    );

    let scheduler_start = html
        .find("terminalViewportRefreshScheduler = createTerminalViewportRefreshScheduler({")
        .expect("terminal viewport refresh scheduler must exist");
    let force_refresh_start = html[scheduler_start..]
        .find("function forceTerminalViewportRefresh(")
        .map(|offset| scheduler_start + offset)
        .expect("forceTerminalViewportRefresh must follow the scheduler");
    assert!(
        !html[scheduler_start..force_refresh_start].contains("viewportRefreshPending = false"),
        "plain scheduled redraw must not clear authoritative pending refresh state (SPEC-2008 FR-122)",
    );
}

#[test]
fn embedded_web_terminal_scrolls_refresh_viewport_after_xterm_scroll() {
    let html = frontend_bundle_source();
    let scroll_listener = regex::Regex::new(
            r"const\s+viewportScrollDisposable\s*=\s*terminal\.onScroll\(\(\)\s*=>\s*\{\s*scheduleTerminalViewportRefresh\(windowId\);\s*\}\s*\);",
        )
        .expect("valid regex");

    assert!(
        html.contains("function installTerminalViewportRefreshHandlers(windowId, terminal)"),
        "expected terminal viewport refresh event wiring to live in a named helper",
    );
    assert!(
        scroll_listener.is_match(html),
        "expected terminal scrollback movement to refresh the visible viewport",
    );
    assert!(
            html.contains("const viewportRefreshCleanup = installTerminalViewportRefreshHandlers(windowId, terminal);")
                && html.contains("viewportRefreshCleanup();"),
            "expected terminal runtime cleanup to dispose viewport refresh listeners",
        );
    assert!(
        html.contains("viewportScrollDisposable.dispose();"),
        "expected xterm scroll listener disposable to be released during cleanup",
    );
}

#[test]
fn embedded_web_terminal_assets_are_local_and_pinned() {
    let html = frontend_bundle_source();

    assert!(
        index_html().contains(r#"href="/assets/xterm/xterm.css""#),
        "expected xterm stylesheet to be served from the embedded local asset route",
    );
    assert!(
        app_js().contains(r#"from "/assets/xterm/xterm.mjs""#)
            && app_js().contains(r#"from "/assets/xterm/addon-fit.mjs""#),
        "expected xterm modules to be served from embedded local asset routes",
    );
    assert!(
        !html.contains("cdn.jsdelivr.net")
            && !html.contains("unpkg.com")
            && !html.contains("cdnjs.cloudflare.com"),
        "expected embedded terminal assets to avoid CDN/runtime network dependencies",
    );
}

#[test]
fn embedded_web_secondary_assets_are_embedded() {
    assert!(!xterm_js().is_empty());
    assert!(!xterm_fit_js().is_empty());
    assert!(xterm_css().contains(".xterm"));
    // Root module registry is the include coverage source: a missing
    // include_str! macro fails CI rather than silently 404ing in production.
    for asset in root_js_module_assets() {
        let source = asset.source;
        assert!(!source.is_empty(), "expected {} to be embedded", asset.path);
        assert!(
            source.contains(asset.marker),
            "expected {} to contain marker {}",
            asset.path,
            asset.marker,
        );
    }
}

/// SPEC-2780 follow-up — every top-level `import ... from "/x.js"` in any
/// shipped JS module must be registered in `ROOT_JS_MODULE_ASSETS` or the
/// embedded server returns 404 at runtime, the ES module load aborts, and
/// the splash hangs because no boot wiring runs. We learned this the hard
/// way when `/release-notes-window.js` was added to `app.js` without a
/// matching route; assert here so the regression cannot recur silently.
#[test]
fn every_root_js_module_import_in_app_assets_is_registered() {
    use std::collections::BTreeSet;

    // Crawl every embedded JS source registered with the server plus
    // `app.js` (the entrypoint) for `from "/X.js"` patterns.
    let mut imports: BTreeSet<String> = BTreeSet::new();
    let mut sources: Vec<(&str, &str)> = vec![("/app.js", app_js())];
    for asset in root_js_module_assets() {
        sources.push((asset.path, asset.source));
    }

    for (origin, source) in &sources {
        collect_root_js_imports(source, origin, &mut imports);
    }

    let registered: BTreeSet<String> = root_js_module_assets()
        .iter()
        .map(|asset| asset.path.to_string())
        .collect();

    let missing: Vec<String> = imports
        .difference(&registered)
        .filter(|path| *path != "/app.js")
        .cloned()
        .collect();

    assert!(
        missing.is_empty(),
        "embedded JS modules import these paths but they are not registered \
             in ROOT_JS_MODULE_ASSETS (will 404 at runtime and freeze splash): {:?}",
        missing,
    );
}

fn collect_root_js_imports(
    source: &str,
    origin: &str,
    out: &mut std::collections::BTreeSet<String>,
) {
    // Tolerant scanner for top-level absolute-path module imports of the
    // shape `from "/something.js"` or `from '/something.js'`. We do not
    // need a full JS parser here; the goal is to catch obvious 404 traps.
    for line in source.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with("import")
            && !trimmed.starts_with("} from")
            && !trimmed.contains(" from ")
        {
            continue;
        }
        for quote in ['"', '\''] {
            let mut rest = line;
            while let Some(idx) = rest.find(quote) {
                let after = &rest[idx + 1..];
                if let Some(end) = after.find(quote) {
                    let candidate = &after[..end];
                    if candidate.starts_with('/') && candidate.ends_with(".js") {
                        // Ignore the entrypoint itself; app.js is served by
                        // a dedicated handler, not via root_js_module_assets.
                        if candidate != "/app.js" {
                            out.insert(candidate.to_string());
                        }
                    }
                    rest = &after[end + 1..];
                } else {
                    break;
                }
            }
        }
        // Suppress the unused-variable lint when no match path is taken.
        let _ = origin;
    }
}

/// SPEC-3016: full snapshot of the static asset manifest. Pins every
/// served route with its content type and cache-control policy, asserts
/// non-empty embedded content, and checks the response headers built
/// from each manifest entry. Route registration iterates this manifest
/// (see embedded_server.rs), so this table is the serving contract.
#[test]
fn embedded_web_static_asset_manifest_is_complete() {
    use axum::http::header;

    const JS: &str = "text/javascript; charset=utf-8";
    const CSS: &str = "text/css; charset=utf-8";
    const FONT: &str = "font/woff2";
    const MUTABLE: Option<&str> = Some("no-cache");
    const IMMUTABLE: Option<&str> = Some("public, max-age=31536000, immutable");
    let expected: &[(&str, &str, Option<&str>)] = &[
        ("/", "text/html; charset=utf-8", MUTABLE),
        ("/app.js", JS, MUTABLE),
        ("/favicon.ico", "image/x-icon", IMMUTABLE),
        ("/assets/xterm/xterm.mjs", JS, None),
        ("/assets/xterm/addon-fit.mjs", JS, None),
        ("/assets/xterm/xterm.css", CSS, None),
        ("/assets/highlight/highlight.min.js", JS, None),
        ("/assets/highlight/github-dark.min.css", CSS, None),
        ("/styles/tokens.css", CSS, MUTABLE),
        ("/styles/typography.css", CSS, MUTABLE),
        ("/styles/components.css", CSS, MUTABLE),
        ("/styles/works-agents.css", CSS, MUTABLE),
        ("/styles/app.css", CSS, MUTABLE),
        ("/assets/fonts/MonaSans.woff2", FONT, IMMUTABLE),
        ("/assets/fonts/HubotSans-Regular.woff2", FONT, IMMUTABLE),
        ("/assets/fonts/HubotSans-Bold.woff2", FONT, IMMUTABLE),
        (
            "/assets/fonts/HubotSansCondensed-Bold.woff2",
            FONT,
            IMMUTABLE,
        ),
        ("/assets/fonts/JetBrainsMono.woff2", FONT, IMMUTABLE),
    ];

    let manifest: Vec<(&str, &str, Option<&str>)> = static_assets()
        .iter()
        .map(|asset| (asset.route, asset.content_type, asset.cache_control))
        .collect();
    assert_eq!(
        manifest, expected,
        "static asset manifest changed; URLs / content types / cache \
             policies are a serving contract — update deliberately",
    );

    for asset in static_assets() {
        let non_empty = match asset.body {
            AssetBody::Text(text) => !text.is_empty(),
            AssetBody::Bytes(bytes) => !bytes.is_empty(),
        };
        assert!(
            non_empty,
            "expected {} to have embedded content",
            asset.route,
        );

        let response = static_asset_response(asset, &axum::http::HeaderMap::new());
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            asset.content_type,
            "expected {} content type",
            asset.route,
        );
        match asset.cache_control {
            Some(cache_control) => assert_eq!(
                response.headers().get(header::CACHE_CONTROL).unwrap(),
                cache_control,
                "expected {} cache policy",
                asset.route,
            ),
            None => assert!(
                response.headers().get(header::CACHE_CONTROL).is_none(),
                "expected {} to omit cache-control",
                asset.route,
            ),
        }
    }
}

/// Issue #8106: a Project switch is a page navigation, so every asset is
/// requested again. Each one carries a validator and answers a matching
/// conditional request without a body; a changed build changes the validator.
#[test]
fn embedded_web_assets_answer_a_matching_validator_without_a_body() {
    use axum::http::{header, HeaderMap, StatusCode};

    let app = static_assets()
        .iter()
        .find(|asset| asset.route == "/app.js")
        .unwrap();
    let module = root_js_module_assets()[0];
    type Respond<'a> = Box<dyn Fn(&HeaderMap) -> axum::response::Response + 'a>;
    let responses: [(&str, Respond<'_>); 3] = [
        (
            "/app.js",
            Box::new(|headers| static_asset_response(app, headers)),
        ),
        (
            module.path,
            Box::new(move |headers| root_js_module_response(module, headers)),
        ),
        (
            "/p/<key>",
            Box::new(|headers| project_route_response("0123456789abcdef", headers)),
        ),
    ];
    for (route, respond) in responses {
        let fresh = respond(&HeaderMap::new());
        assert_eq!(fresh.status(), StatusCode::OK, "{route}");
        assert_eq!(
            fresh.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-cache",
            "{route}"
        );
        let etag = fresh
            .headers()
            .get(header::ETAG)
            .expect("validator")
            .clone();

        let mut matching = HeaderMap::new();
        matching.insert(header::IF_NONE_MATCH, etag.clone());
        let not_modified = respond(&matching);
        assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED, "{route}");
        assert_eq!(
            not_modified.headers().get(header::ETAG).unwrap(),
            &etag,
            "{route}"
        );
        assert_eq!(
            not_modified.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-cache",
            "{route}"
        );
        assert!(
            not_modified.headers().get(header::CONTENT_LENGTH).is_none(),
            "{route}"
        );

        let mut stale = HeaderMap::new();
        stale.insert(header::IF_NONE_MATCH, "\"another-build\"".parse().unwrap());
        assert_eq!(respond(&stale).status(), StatusCode::OK, "{route}");
    }
    let etag = |route: &str| {
        let asset = static_assets()
            .iter()
            .find(|asset| asset.route == route)
            .unwrap();
        static_asset_response(asset, &HeaderMap::new())
            .headers()
            .get(header::ETAG)
            .unwrap()
            .clone()
    };
    assert_ne!(
        etag("/app.js"),
        etag("/styles/app.css"),
        "the validator follows the content"
    );
}

/// Root JS modules are first-party sources: always JavaScript content
/// type and revalidated on every use, so a new build is never served stale.
#[test]
fn embedded_web_root_js_modules_use_js_content_type_and_mutable_cache() {
    use axum::http::header;

    for asset in root_js_module_assets() {
        let response = root_js_module_response(*asset, &axum::http::HeaderMap::new());
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/javascript; charset=utf-8",
            "expected {} to use JavaScript content type",
            asset.path,
        );
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-cache",
            "expected {} to avoid stale WebView cache",
            asset.path,
        );
    }
}

#[test]
fn embedded_web_fixed_surfaces_retire_canvas_assets_and_interactions() {
    let html = frontend_styles_bundle();
    let js = app_js();
    let paths: Vec<_> = root_js_module_assets()
        .iter()
        .map(|asset| asset.path)
        .collect();
    assert!(html.contains("class=\"surface-area\""));
    assert!(html.contains("id=\"split-surfaces\""));
    for legacy in [
        "id=\"canvas\"",
        "canvas-stage",
        "canvas-world-grid",
        "fleet-minimap",
        "canvas-empty-state",
        ".resize-handle",
        ".dock-target",
    ] {
        assert!(
            !html.contains(legacy),
            "retired canvas surface must be absent: {legacy}"
        );
    }
    for asset in [
        "/canvas-wheel-gesture.js",
        "/fleet-minimap.js",
        "/window-docking.js",
        "/camera-framing.js",
        "/window-geometry-sync.js",
        "/viewport-persist-throttle.js",
        "/viewport-sync.js",
    ] {
        assert!(
            !paths.contains(&asset),
            "retired canvas asset must be unregistered: {asset}"
        );
    }
    for legacy in [
        "handleCanvasWheelEvent",
        "installCanvasWheelRouting",
        "applyViewport",
        "applyWorldGridViewport",
        "finishWindowResize",
        "resize-handle",
        "data-action=\"ungroup\"",
    ] {
        assert!(
            !js.contains(legacy),
            "retired canvas interaction must be absent: {legacy}"
        );
    }
}

#[test]
fn embedded_web_window_status_chip_uses_running_idle_stopped_error_variants() {
    let html = frontend_styles_bundle();

    assert!(
        html.contains(".status-chip.idle .status-dot"),
        "expected embedded html to define an idle variant for window status chips",
    );
    assert!(
        html.contains(".status-chip.stopped .status-dot"),
        "expected embedded html to define a stopped variant for window status chips",
    );
    assert!(
        !html.contains(".status-chip.ready .status-dot")
            && !html.contains(".status-chip.exited .status-dot"),
        "expected embedded html to stop styling legacy ready/exited status chip variants",
    );
}

#[test]
fn embedded_web_project_bar_omits_index_status_badge() {
    let html = frontend_styles_bundle();
    let js = app_js();

    // SPEC-1939 Phase 13: project-bar Index badge withdrawn. The badge
    // surface and its supporting controller / progress-toast wiring must
    // not ship in the embedded assets. The aggregated payload still
    // drives the per-tab dot and the dedicated Index window Health tab.
    assert!(
        !html.contains("id=\"index-status\""),
        "SPEC-1939 Phase 13: project-bar Index badge must be removed",
    );
    assert!(
        !html.contains(".index-status ")
            && !html.contains(".index-status.")
            && !html.contains(".index-status-toast"),
        "SPEC-1939 Phase 13: index-status / toast CSS rules must be removed",
    );
    assert!(
        !html.contains("animation: index-status-spin"),
        "SPEC-1939 Phase 13: badge spinner animation must be removed",
    );
    assert!(
        !js.contains("formatIndexStatusLabel")
            && !js.contains("indexStatusLabel")
            && !js.contains("showRepairingProgressToast")
            && !js.contains("renderIndexStatus("),
        "SPEC-1939 Phase 13: badge formatter / toast helpers must be removed from app.js",
    );
    assert!(
        // SPEC-3064 Phase 3 (E3): setIndexStatus moved to the extracted
        // Project Index surface module; app.js keeps the receive() case.
        project_index_search_surface_js().contains("function setIndexStatus(projectRoot, status)")
            && js.contains("case \"project_index_status\""),
        "frontend must still consume project_index_status events for the Index Health tab",
    );
    assert!(
            // SPEC-3064 Phase 3 (E4): the Settings window renderer moved to
            // the extracted settings surface module.
            !settings_surface_js().contains("buildSettingsTab(\"index\"")
                && settings_surface_js().contains("renderIndexSettingsPanel({"),
            "SPEC-1939 Phase 15: Settings must drop Index while the Index window keeps the health panel",
        );
    assert!(!index_html().contains("id=\"project-tabs\""));
}

#[test]
fn embedded_web_window_state_visualization_uses_runtime_state_without_canvas_geometry() {
    let js = app_js();
    // SPEC-3015: the pure runtime-state helpers moved to the extracted
    // window-runtime-state.js root module; app.js keeps the call sites.
    let runtime_js = window_runtime_state_js();

    assert!(
        runtime_js.contains("export function normalizeWindowRuntimeState(status, preset)"),
        "expected the extracted module to expose a runtime-state normalization helper",
    );
    assert!(
        !js.contains("function windowGeometryLabel(windowData)"),
        "fixed rail surfaces must not expose a saved canvas geometry label helper",
    );
    assert!(
        runtime_js.contains("export function windowRuntimeLabel(status)"),
        "expected the extracted module to expose a dedicated runtime label helper",
    );
    let shell_js = project_shell_surface_js();
    assert!(
        !js.contains("function windowStateLabel(windowData)")
            && !shell_js.contains("function windowStateLabel(windowData)"),
        "expected embedded js to stop reusing one helper for both geometry and runtime labels",
    );
}

#[test]
fn embedded_web_agent_color_styles_define_palette_and_accent_surfaces() {
    let html = frontend_styles_bundle();

    assert!(
        html.contains("--agent-claude")
            && html.contains("--agent-codex")
            && html.contains("--agent-hermes")
            && html.contains("--agent-opencode")
            && html.contains("--agent-copilot")
            && html.contains("--agent-custom"),
        "expected embedded html to define the AgentColor palette variables",
    );
    assert!(
        html.contains("[data-agent-color=\"yellow\"]")
            && html.contains("[data-agent-color=\"cyan\"]")
            && html.contains("[data-agent-color=\"magenta\"]")
            && html.contains("[data-agent-color=\"green\"]")
            && html.contains("[data-agent-color=\"blue\"]")
            && html.contains("[data-agent-color=\"gray\"]"),
        "expected embedded html to map serialized AgentColor values to the shared CSS variable",
    );
    assert!(
        html.contains(".workspace-window[data-agent-color]::before"),
        "expected embedded html to expose agent-color accent bars for workspace windows",
    );
    assert!(
        html.contains(".agent-dot"),
        "expected embedded html to style the shared agent color dot surface",
    );
}

#[test]
fn embedded_web_agent_color_is_bound_for_windows_wizard_and_board() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("if (windowData.agent_color)")
            && html.contains("element.dataset.agentColor = windowData.agent_color"),
        "expected embedded bundle to bind workspace window colors from windowData.agent_color",
    );
    let timeline = include_str!("../web-react/src/surfaces/BoardTimeline.jsx");
    assert!(
        timeline.contains(r#""data-agent-color": entry.agent_color || undefined"#),
        "expected embedded bundle to bind board cards from entry.agent_color",
    );
    assert!(
        timeline.contains(r#"entry.agent_color && <span className="agent-dot" />"#),
        "expected embedded bundle to render board entry agent dots when agent_color is present",
    );
    assert!(
        html.contains("if (option.color)")
            && html.contains("button.dataset.agentColor = option.color"),
        "expected embedded bundle to bind launch wizard agent colors from option.color",
    );
}

#[test]
fn embedded_web_shell_windows_do_not_render_waiting_status() {
    // SPEC-3015: the waiting-demotion contract lives in the extracted
    // window-runtime-state.js root module.
    let runtime_js = window_runtime_state_js();

    assert!(
        runtime_js.contains("export function presetSupportsWaitingStatus(preset)"),
        "expected the extracted module to isolate the waiting-capable preset contract",
    );
    assert!(
        runtime_js.contains(
            "if (!presetSupportsWaitingStatus(preset) && normalizedState === \"waiting\")"
        ) && runtime_js.contains("return \"running\";"),
        "expected the extracted module to downgrade waiting to running for shell-like presets",
    );
}

#[test]
fn embedded_web_agent_runtime_maps_idle_to_idle_telemetry() {
    // SPEC-3015: labels are now derived from the generated wire-state list
    // (protocol-enums.js) inside the extracted window-runtime-state.js.
    let runtime_js = window_runtime_state_js();

    assert!(
        protocol_enums_js().contains("\"idle\","),
        "expected the generated protocol enum contract to carry the idle wire state",
    );
    assert!(
        runtime_js.contains("WINDOW_RUNTIME_STATES.map((state) =>"),
        "expected runtime labels to be derived from the generated wire-state list",
    );
    assert!(
        runtime_js.contains("case \"idle\":") && runtime_js.contains("return \"idle\";"),
        "expected the extracted module to count idle runtime states as idle telemetry",
    );
}

#[test]
fn embedded_web_agent_runtime_maps_starting_to_running_telemetry() {
    // SPEC-3015: the starting state ships through the generated contract and
    // the extracted window-runtime-state.js module (US-69).
    let runtime_js = window_runtime_state_js();
    let html = frontend_styles_bundle();

    assert!(
        protocol_enums_js().contains("\"starting\","),
        "expected the generated protocol enum contract to carry the starting wire state (US-69)",
    );
    assert!(
        runtime_js.contains("case \"starting\":") && runtime_js.contains("return \"running\";"),
        "expected the starting runtime state to aggregate into running telemetry",
    );
    assert!(
        !runtime_js.contains("return \"not_started\";"),
        "starting must not reintroduce the retired not_started Status Strip telemetry",
    );
    assert!(
        html.contains(".status-chip.starting .status-dot"),
        "expected embedded html to define a starting status chip variant",
    );
}

#[test]
fn embedded_web_window_role_badges_identify_every_window_surface() {
    let html = frontend_styles_bundle();
    let js = app_js();

    assert!(
        html.contains(".window-role-badge"),
        "expected role badge styling for titlebars",
    );
    assert!(
        js.contains("function presetRoleLabel(preset)"),
        "expected a shared presetRoleLabel helper",
    );
    for label in [
        "Shell",
        "Claude",
        "Codex",
        "Agent",
        "Branches",
        "Settings",
        "Environment variables",
        "Logs",
        "Issue",
        "Board",
    ] {
        assert!(
            js.contains(label),
            "expected presetRoleLabel to cover {label}",
        );
    }
    // SPEC-3671 FR-014 / 受け入れシナリオ 9: `issue` / `issue_monitor` / `spec`
    // used to collapse into a single "Issue" badge, so an open window could not
    // say which face it was. Each face now carries its own label.
    assert!(
        js.contains(r#"issue: "Issue""#)
            && js.contains(r#"issue_monitor: "Issues""#)
            && js.contains(r#"spec: "SPEC""#),
        "expected the three Issue-family presets to carry distinguishable role labels",
    );
    // SPEC-3885: legacy Work presets now open the Issue surface.
    assert!(
        js.contains(r#"work: "Issue""#) && js.contains(r#"workspace: "Issue""#),
        "expected legacy Work presets to identify the Issue surface",
    );
    assert!(
        js.contains("function shouldShowRuntimeStatus(windowData)")
            && js.contains("runtimeChip.hidden = !shouldShowRuntimeStatus(windowData)"),
        "expected non-terminal panels to hide runtime status chips",
    );
}

#[test]
fn embedded_web_window_worktree_form_module_is_registered_and_wired() {
    let paths: Vec<&str> = root_js_module_assets()
        .iter()
        .map(|asset| asset.path)
        .collect();
    assert!(
        paths.contains(&"/window-worktree-form.js"),
        "window worktree form helper must be served as a root JS module"
    );
    assert!(
        !paths.contains(&"/window-lane-identity.js"),
        "legacy lane identity module must not remain registered"
    );
    let form_module = root_js_module_assets()
        .iter()
        .find(|asset| asset.path == "/window-worktree-form.js")
        .expect("registered worktree form module");
    let js = app_js();
    let shell_js = project_shell_surface_js();
    let styles = frontend_styles_bundle();
    assert!(
        form_module.source.contains("lane_kind")
            && form_module.source.contains("laneKind")
            && form_module.source.contains("ephemeral")
            && form_module.source.contains("branch-backed"),
        "worktree form adapter must translate the legacy wire fixture to semantic values"
    );
    assert!(
        js.contains("applyWindowWorktreeData(element, windowData)")
            && js.contains("renderWindowWorktreeBadge"),
        "app.js must put data-worktree-form and the titlebar worktree badge on workspace windows"
    );
    assert!(
        styles.contains(".window-worktree-badge"),
        "titlebar worktree badge styling must ship in embedded CSS"
    );
    let consumer_wiring = format!("{js}\n{shell_js}");
    for legacy in [
        "window-lane-identity",
        "WindowLane",
        "windowLane",
        "window-lane-badge",
        "window-list-lane",
        "data-lane-kind",
        "data-lane-label",
        "data-lane-symbol",
        "Intake lane",
        "Execution lane",
    ] {
        assert!(
            !consumer_wiring.contains(legacy) && !styles.contains(legacy),
            "old production lane vocabulary must be absent: {legacy}"
        );
    }
    assert!(
        !consumer_wiring.contains("lane_kind") && !consumer_wiring.contains("laneKind"),
        "legacy backend fields must be read only by the worktree-form adapter"
    );
}

#[test]
fn embedded_web_apply_status_keeps_catalog_and_badges_in_sync() {
    let js = app_js();
    let apply_status_source = js
        .split("function applyStatus(")
        .nth(1)
        .expect("applyStatus function")
        .split("\n      function ")
        .next()
        .expect("applyStatus body");
    let apply_status = regex::Regex::new(
            r#"(?s)const runtimeState = normalizeWindowRuntimeState\(status,\s*windowData\?\.preset\);.*?windowRuntimeStateMap\.set\(windowId,\s*status\);.*?publishWindowCatalogRuntime\(windowId, status, runtimeState === "waiting" && effectiveDetail \|\| undefined,\s*HALTED_RUNTIME_STATES\.has\(runtimeState\) && effectiveDetail \|\| undefined\);.*?if \(!element\) \{\s*return;.*?label\.textContent = windowRuntimeLabel\(runtimeState\);"#,
        )
        .expect("valid regex");

    assert!(
        js.contains("const windowRuntimeStateMap = new Map();")
            && js.contains("return normalizeWindowRuntimeState(sourceState, windowData.preset);")
            && js.contains("function runtimeStateForAgentFocus(windowData)"),
        "expected embedded js to keep one source-state map, normalize display consumers, and expose raw focus state",
    );
    assert!(
            apply_status.is_match(apply_status_source),
            "expected applyStatus to publish shared catalog state before an unmounted return and update mounted badges",
        );
}

#[test]
fn embedded_web_programmatic_terminal_focus_reactivates_xterm_after_render() {
    let js = app_js();
    // SPEC-2008 Phase 26.B / FR-056: activation must delegate to
    // runTerminalActivationSequence so the render-before-fit ordering
    // is enforced. The previous Phase 24 ordering (fitTerminal → then
    // scheduleTerminalViewportRefresh → then focus) silently no-op'd
    // whenever the terminal had been display:none because xterm's
    // proposeDimensions returns undefined while cell.width === 0.
    //
    // Issue #2704: shouldFocus is now computed by the
    // clone-modal-focus-guard so modal/text-input focus is preserved
    // across `workspace_state` events. The regex accepts either the
    // shorthand `shouldFocus,` or an explicit `shouldFocus: <expr>`
    // form, but no longer pins the value to a literal `true`.
    let activation_helper = regex::Regex::new(
            r#"(?s)function scheduleTerminalFocusActivation\(\s*windowId,\s*\{[\s\S]*?shouldPersistGeometry\s*=\s*true[\s\S]*?\}\s*=\s*\{\},\s*\)\s*\{.*?requestAnimationFrame\(\(\) => \{.*?const activeRuntime = terminalMap\.get\(windowId\);.*?runTerminalActivationSequence\(\{[\s\S]*?runtime: activeRuntime,[\s\S]*?shouldFocus(?:\s*[,:])[\s\S]*?shouldPersistGeometry(?:\s*[,:])[\s\S]*?syncGeometryOnGridChange:\s*true,[\s\S]*?sendGeometry,[\s\S]*?\}\);[\s\S]*?scheduleTerminalViewportRefresh\(windowId\);"#,
        )
        .expect("valid regex");

    assert!(
            js.contains("function scheduleTerminalFocusActivation(")
                && js.contains("shouldPersistGeometry = true"),
            "expected a shared xterm activation helper for programmatic window focus with geometry persistence enabled by default",
        );
    assert!(
            activation_helper.is_match(js),
            "expected programmatic terminal activation to refit, refresh, pass computed shouldFocus, and opt into grid-change geometry sync after render",
        );
}

#[test]
fn embedded_web_socket_protocol_wiring_uses_named_handlers() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("function handleSocketOpen(recoverSnapshots = false)"),
        "expected socket open flow to live in a named handler",
    );

    assert!(
        html.contains("function handleSocketMessage(event)"),
        "expected socket message flow to live in a named handler",
    );
    assert!(
        html.contains("function handleSocketClose(recoverSnapshots = false)"),
        "expected socket close flow to live in a named handler",
    );
    assert!(
        html.contains(
            "function installSocketEventHandlers(activeSocket, recoverSnapshots = false)"
        ),
        "expected socket listener registration to be isolated behind an installer",
    );
    assert!(
        html.contains("[\"open\", () => handleSocketOpen(recoverSnapshots)]")
            && html.contains("[\"message\", handleSocketMessage]")
            && html.contains("[\"close\", () => handleSocketClose(recoverSnapshots)]")
            && html.contains("activeSocket.addEventListener(kind, (event) => {")
            && html.contains("if (socket === activeSocket) handler(event);"),
        "expected named socket handlers to ignore events from replaced connections",
    );
}

#[test]
fn embedded_web_socket_open_replays_frontend_ready_before_flushing_pending_messages() {
    let html = frontend_bundle_source();
    // Readiness and the ephemeral attention report precede queue replay, and
    // replay must match the immutable connection scope.
    let open_flow = regex::Regex::new(
        r#"function handleSocketOpen\(recoverSnapshots = false\)\s*\{[\s\S]*?setConnectionState\(true, recoverSnapshots\);\s*if \(socket !== earlyReadySocket\) send\(\{\s*kind:\s*"frontend_ready"\s*\}\);\s*earlyReadySocket = null;\s*closeProjectController\.reconnect\(\);\s*if \(socketProjectKey\) projectPageMetadata\.reportAttention\(\);\s*let replayedReleaseNotesId = null;\s*const replayedWorkAdvisoryIds = \[\];\s*for \(let index = 0; index < pendingMessages\.length;\) \{\s*const pending = pendingMessages\[index\];\s*if \(pending\.projectKey !== socketProjectKey\) \{\s*index \+= 1;\s*continue;\s*\}\s*pendingMessages\.splice\(index, 1\);\s*if \(recoverSnapshots === true && pending\.message\.kind === "load_knowledge_bridge"\) \{\s*const state = knowledgeBridgeStateMap\.get\(pending\.message\.id\);\s*if \(state\?\.loadQueued && state\.loadRequestId === pending\.message\.request_id\s*&& \(activeWorkspace\(\)\?\.windows \|\| \[\]\)\.some\(entry => entry\.id === pending\.message\.id\)\) continue;\s*\}\s*socket\.send\(JSON\.stringify\(pending\.message\)\);\s*if \(pending\.message\.kind === "open_release_notes"\) replayedReleaseNotesId = pending\.message\.id;\s*if \(pending\.message\.kind === "request_work_advisory"\) replayedWorkAdvisoryIds\.push\(pending\.message\.request_id\);\s*\}\s*resyncWorkAdvisory\(replayedWorkAdvisoryIds\);"#,
    )
    .expect("valid regex");

    assert!(
        html.contains("function connectSocket(force = false)"),
        "expected socket transport bootstrap helper in embedded html",
    );
    assert!(
            html.contains("socket = projectKey ? new WebSocket(projectionSpliceWebSocketUrl(projectKey)) : hubSocket;")
                && html.contains("setConnectionState(false);")
                && html.contains("installSocketEventHandlers(socket, force === true);"),
            "expected socket bootstrap to create the websocket, reset connection state, and install handlers",
        );
    assert!(
        open_flow.is_match(html),
        "expected socket open flow to announce frontend readiness before replaying queued messages",
    );
    // Issue #8106: the page opens its Project connection and asks for the
    // snapshot before app.js loads; app.js adopts it once and replays what it
    // buffered through the same open and message handlers.
    let index = index_html();
    assert!(
        index.contains("socket.send('{\"kind\":\"frontend_ready\"}');")
            && index.contains("hold(\"__gwtEarlyHubSocket\", origin + \"/ws\", null);")
            && index.contains("hold(\"__gwtEarlyProjectSocket\", origin + \"/ws?repo_hash=\" + match[1] + \"&projection_splice=2\", match[1]);")
            // Issue #8121: the early Project connection asks for the same
            // spliced projection frames as the one app.js would open.
            && index.contains("if (projectKey) socket.binaryType = \"arraybuffer\";"),
        "expected the entrypoint to open the Hub and Project connections early, in that order",
    );
    assert!(
        index.contains("if (early.events.length > 2048) abandon();")
            && index.contains("window.setTimeout(abandon, 30000);"),
        "expected connections the app never adopts to stop buffering",
    );
    assert!(
        html.contains("const early = projectKey ? takeEarlyProjectSocket(projectKey) : null;")
            && html.contains("window.__gwtEarlyProjectSocket = null;")
            && html.contains("handleSocketOpen(force === true);")
            && html.contains("if (socket === early.socket) handleSocketMessage(event);"),
        "expected the Project app to adopt the early connection exactly once",
    );
    // Phase C regression: when the WebSocket cycles, the dispatcher must
    // be recreated and old generations must be guarded so queued events
    // from the previous session do not flush into the new one.
    assert!(
            html.contains("socketReceiveDispatcherGeneration"),
            "expected handleSocketOpen / handleSocketClose to track a generation counter for the per-connection dispatcher",
        );
    assert!(
        html.contains("ownGeneration !== socketReceiveDispatcherGeneration"),
        "expected the dispatcher receive callback to gate on the generation captured at open time",
    );
}

#[test]
fn embedded_web_workspace_state_announces_startup_auto_resume_ready_after_render() {
    let html = frontend_bundle_source();
    let subscription = js_braced_block_after(
        html,
        "workspaceStateModel.subscribe(state => state, snapshot => ",
    )
    .expect("shared workspace state subscription");
    let mut remaining = subscription;
    for step in [
        "projectError = \"\";",
        "frontendUnits.projectWorkspaceShell.renderAppState(snapshot.workspace, true);",
        "projectPageMetadata.setProjectName(activeProjectTab()?.title);",
        "updatePmLauncher(activeWorkspace());",
        "resolvePendingWindowFrames();",
        "sendStartupAutoResumeReady();",
        "startupMetrics.onWorkspaceRendered();",
    ] {
        remaining = remaining
            .split_once(step)
            .unwrap_or_else(|| panic!("workspace subscription must preserve ordered step: {step}"))
            .1;
    }

    assert!(
        html.contains("function sendStartupAutoResumeReady()"),
        "expected a named one-shot startup auto-resume readiness helper",
    );
    assert!(
        html.contains("kind: \"startup_auto_resume_ready\""),
        "expected readiness to announce the mounted surfaces without layout coordinates",
    );
}

#[test]
fn embedded_web_websocket_contract_stays_host_neutral_for_browser_and_native_modes() {
    let html = frontend_bundle_source();
    // Issue #4538: the Project app and the Hub share one route helper.
    let delegation = regex::Regex::new(
        r#"function websocketUrl\(projectKey = activeProjectKey\(\)\)\s*\{\s*return routeWebSocketUrl\(window\.location\.href, projectKey\);\s*\}"#,
    )
    .expect("valid regex");
    let websocket_url = regex::Regex::new(
            r#"export function routeWebSocketUrl\(locationHref, projectKey\)\s*\{\s*const url = new URL\(locationHref\);\s*url\.protocol = url\.protocol === "https:" \? "wss:" : "ws:";\s*url\.pathname = "/ws";\s*url\.search = "";\s*url\.hash = "";\s*if \(projectKey\) url\.searchParams\.set\("repo_hash", projectKey\);\s*return url\.toString\(\);\s*\}"#,
        )
        .expect("valid regex");

    assert!(
            delegation.is_match(html) && websocket_url.is_match(html),
            "expected embedded bundle to derive the websocket endpoint from window.location without host-specific branches",
        );
    assert!(
        !html.contains("__TAURI__")
            && !html.contains("window.chrome.webview")
            && !html.contains("webkit.messageHandlers"),
        "expected websocket transport to avoid native-host-specific frontend branches",
    );
}

#[test]
fn embedded_web_workspace_state_renders_active_workspace_through_app_state_helper() {
    let html = frontend_bundle_source();
    // SPEC #5016: the receiver commits data; its synchronous subscription
    // retains app-state rendering and the startup readiness ordering above.
    let workspace_state_flow = regex::Regex::new(
            r#"case\s*"workspace_state":\s*\{\s*workspaceStateModel\.update\(\(\) => \(\{ workspace: event\.workspace \}\)\);\s*break;"#,
        )
        .expect("valid regex");

    assert!(
        html.contains("function emptyWorkspace()"),
        "expected workspace rendering fallback helper in embedded html",
    );
    assert!(
        html.contains("function renderAppState(nextState, incomingRuntimeStatus = false)"),
        "expected app state rendering to live in a named helper",
    );
    assert!(
            html.contains("const tab = activeProjectTab();")
                && html.contains("renderProjectOnboarding(tab);")
                && html.contains("renderWorkspace(tab?.workspace || emptyWorkspace());"),
            "expected app state rendering to drive onboarding and workspace updates from the active tab",
        );
    assert!(
        html.contains("function renderWorkspace(workspace)"),
        "expected workspace painting to stay isolated behind a named helper",
    );
    assert!(
            workspace_state_flow.is_match(html),
            "expected workspace_state events to commit a fresh shared receipt before subscribed rendering",
        );
}

#[test]
fn embedded_web_project_bar_includes_app_version_surface() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("id=\"app-version\""),
        "expected embedded html to expose a project bar surface for the app version",
    );
    assert!(
        html.contains("function formatVersionLabel()"),
        "expected version label formatting to live in a named helper",
    );
    assert!(
        html.contains("function renderAppVersion()"),
        "expected project bar version rendering to live in a named helper",
    );
    assert!(
        html.contains("function setVersionState(current, latest = null)"),
        "expected version state updates to be centralized behind a helper",
    );
    assert!(
        html.contains("setVersionState(appState.app_version, versionState.latest);"),
        "expected workspace state rendering to seed the current app version",
    );
    assert!(
        html.contains("setVersionState(event.current, event.latest);"),
        "expected update events to refresh both current and latest version labels",
    );
}

#[test]
fn embedded_web_branches_surface_includes_scope_filter_controls() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("data-branch-filter=\"local\""),
        "expected Local branch filter control in embedded html",
    );
    assert!(
        html.contains("data-branch-filter=\"remote\""),
        "expected Remote branch filter control in embedded html",
    );
    assert!(
        html.contains("data-branch-filter=\"all\""),
        "expected All branch filter control in embedded html",
    );
}

#[test]
fn embedded_web_branches_surface_includes_cleanup_flow_contract() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("branch-cleanup-modal"),
        "expected cleanup modal scaffold in embedded html",
    );
    assert!(
        html.contains("run_branch_cleanup"),
        "expected branch cleanup frontend event in embedded html",
    );
    assert!(
        html.contains("branch_cleanup_result"),
        "expected branch cleanup result handler in embedded html",
    );
    assert!(
        html.contains("target.reference"),
        "expected branch cleanup copy to render the actual merge target ref from the wire payload",
    );
    assert!(
        !html.contains("merged to main") && !html.contains("merged to develop"),
        "expected cleanup copy to stop collapsing merge targets into abstract labels",
    );
    assert!(
        !html.contains("Branch cleanup timed out"),
        "expected cleanup result handling to be driven by backend events, not a frontend timer"
    );
    assert!(
        !html.contains("BRANCH_CLEANUP_TIMEOUT_MS"),
        "expected branch cleanup to avoid a hard-coded frontend failure timeout"
    );
}

#[test]
fn embedded_web_branches_surface_remains_branch_browser() {
    // SPEC-3064 Phase 3 (E6b): the Branches mount moved into the branches
    // cleanup surface module (mountBranchesWindow), so the render block is
    // anchored on the extracted function instead of the app.js dispatch.
    let html = frontend_bundle_source();
    let branches_block = html
        .split("function mountBranchesWindow(")
        .nth(1)
        .and_then(|tail| tail.split("function clearBranchCleanupForWindow(").next())
        .expect("branches render block");

    assert!(
        branches_block.contains("Repository branches")
            && branches_block.contains("branch-list")
            && branches_block.contains("open-branch-cleanup"),
        "expected Branches surface to stay branch-list oriented",
    );
    assert!(
        !branches_block.contains("Planning Session")
            && !branches_block.contains("active_work_projection")
            && !branches_block.contains("workspace-card"),
        "expected Branches surface not to render Workspace or Planning Session cards",
    );
}

#[test]
fn embedded_web_serves_every_root_module_import() {
    let embedded_web_source = include_str!("embedded_web.rs");
    let embedded_server_source = include_str!("embedded_server.rs");
    // index.html loads the route bootstrap, which loads app.js / hub-app.js.
    let mut module_graph_source = format!("{}\n{}", index_html(), app_js());
    for asset in root_js_module_assets() {
        module_graph_source.push('\n');
        module_graph_source.push_str(asset.source);
    }

    assert!(
        embedded_server_source.contains("root_js_module_assets()"),
        "expected embedded server root module routes to be registry-driven",
    );
    assert!(
        embedded_server_source.contains("static_assets()"),
        "expected embedded server static asset routes to be manifest-driven (SPEC-3016)",
    );

    for asset in root_js_module_assets() {
        let module_path = asset.path;
        let relative_module_path = format!("./{}", module_path.trim_start_matches('/'));
        assert!(
            module_graph_source.contains(module_path)
                || module_graph_source.contains(&relative_module_path),
            "expected frontend module graph to import {module_path}",
        );

        // SPEC-3016: the root_js_modules! manifest derives the route and
        // the include_str! path from one file-name literal, so each
        // registered module must appear as exactly that literal.
        let manifest_entry = format!("\"{}\"", module_path.trim_start_matches('/'));
        assert!(
            embedded_web_source.contains(&manifest_entry),
            "expected embedded web manifest entry {manifest_entry} for {module_path}",
        );
    }
}

#[test]
fn embedded_web_root_js_module_registry_covers_app_imports() {
    let registry_paths: Vec<&str> = root_js_module_assets()
        .iter()
        .map(|asset| asset.path)
        .collect();

    for module_path in [
        "/branch-cleanup-modal.js",
        "/close-project-confirm-modal.js",
        "/migration-modal.js",
        "/board-surface.js",
        "/update-cta.js",
        "/theme-manager.js",
        "/theme-toggle.js",
        "/hotkey.js",
        "/operator-shell.js",
        "/focus-trap.js",
        "/terminal-context-menu.js",
        "/terminal-copy-shortcut.js",
        "/terminal-wheel-scroll.js",
        "/custom-agent-env-editor.js",
    ] {
        assert!(
            registry_paths.contains(&module_path),
            "expected root JS registry to include {module_path}",
        );
    }
}

#[test]
fn embedded_web_branches_surface_keeps_loading_while_cleanup_hydration_is_pending() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("!entry.cleanup_ready"),
        "expected embedded html to branch on cleanup hydration readiness",
    );
    assert!(
        html.contains("const phase = String(event.phase || \"hydrated\").toLowerCase();"),
        "expected branch entries handler to normalize the explicit event phase before using it",
    );
    assert!(
        html.contains("state.loading = phase !== \"hydrated\";"),
        "expected branch entries handler to derive loading state from the normalized phase",
    );
    assert!(
        html.contains("Loading branch details"),
        "expected embedded html to surface loading copy while branch hydration continues",
    );
}

#[test]
fn embedded_web_branches_surface_explains_detail_check_state() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("branchLoadStatusSummary"),
        "expected Branches bundle to derive a compact load status summary",
    );
    for expected in [
        "Checking branch details",
        // SPEC-2009 FR-066: the interrupted detail check now self-heals on
        // reconnect, so the copy is reassuring rather than alarming.
        "Reconnecting branch details",
        "Recovering automatically",
        "Safety unknown",
    ] {
        assert!(
            html.contains(expected),
            "expected Branches bundle to include clarity copy: {expected}",
        );
    }
    // FR-066: the manual "Refresh to verify cleanup safety" banner copy is
    // gone — the detail check recovers without a user-driven refresh.
    assert!(
        !html.contains("Refresh to verify cleanup safety"),
        "expected the manual-refresh detail-check banner copy to be removed",
    );
    assert!(
        !html.contains("Cleanup status unavailable"),
        "expected Branches bundle to avoid ambiguous cleanup unavailable copy",
    );
}

#[test]
fn embedded_web_branches_surface_animates_only_checking_detail_state() {
    let html = frontend_bundle_source();

    for expected in [
        "@keyframes branch-detail-check-sweep",
        "@keyframes branch-cleanup-checking-pulse",
        r#".branch-notice[data-branch-status="checking"]::before"#,
        ".branch-cleanup-badge.loading",
        "prefers-reduced-motion: reduce",
    ] {
        assert!(
            html.contains(expected),
            "expected Branches bundle to include checking animation contract: {expected}",
        );
    }
}

#[test]
fn embedded_web_branches_surface_keeps_inventory_failures_blocking_until_fresh_rows_arrive() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("state.receivedFreshEntries = false;"),
        "expected each branch load request to reset fresh-entry tracking",
    );
    assert!(
        html.contains("state.receivedFreshEntries = true;"),
        "expected branch entries handler to mark when the current request delivered fresh rows",
    );
    assert!(
        html.contains("if (state.receivedFreshEntries) {"),
        "expected branch errors to downgrade to notices only after fresh rows were delivered",
    );
}

#[test]
fn embedded_web_knowledge_bridge_surface_uses_cache_backed_contract() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("knowledge-root"),
        "expected knowledge bridge root scaffold in embedded html",
    );
    assert!(
        html.contains("load_knowledge_bridge"),
        "expected knowledge bridge load event in embedded html",
    );
    assert!(
        html.contains("select_knowledge_bridge_entry"),
        "expected knowledge bridge detail selection event in embedded html",
    );
    assert!(
        html.contains("open_issue_launch_wizard"),
        "expected issue launch wizard event in embedded html",
    );
    assert!(
        html.contains("Refresh cached knowledge"),
        "expected knowledge bridge refresh affordance to describe cache-backed reloads",
    );
    assert!(
        !html.contains("data-knowledge-scope="),
        "expected Kanban bridge to remove legacy open/closed cache tabs",
    );
    assert!(
        !html.contains("list_scope"),
        "expected Kanban bridge requests to omit legacy issue list scope",
    );
    assert!(
        html.contains("Loading cache-backed data"),
        "expected knowledge bridge loading copy to describe cache-backed reads",
    );
    assert!(
        html.contains("No cached items"),
        "expected knowledge bridge empty copy to stay cache-backed",
    );
    assert!(
        !html.contains("gh issue") && !html.contains("gh pr"),
        "expected knowledge bridge guidance to avoid direct gh issue/pr commands",
    );
    assert!(
        html.contains(
            "[\"issue\", \"issue_monitor\", \"spec\", \"work\", \"workspace\", \"branches\"].includes(preset)",
        ) && html.contains("return \"issue\";"),
        "expected Issue and legacy aliases to share Issue knowledge contracts",
    );
}

#[test]
fn embedded_web_knowledge_bridge_surface_uses_semantic_search_contract() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("search_knowledge_bridge"),
        "expected knowledge bridge search input to call the semantic search backend",
    );
    assert!(
        html.contains("knowledge_search_results"),
        "expected frontend to handle semantic search result events",
    );
    assert!(
        html.contains("request_id"),
        "expected semantic search requests to carry request ids for stale-response guards",
    );
    let knowledge_status_block = html
        .split("function renderKnowledgeStatusOnly")
        .nth(1)
        .and_then(|tail| tail.split("function renderIssueRow").next())
        .expect("knowledge status renderer");
    assert!(
        knowledge_status_block.contains("!issueSurface && state.searching")
            && knowledge_status_block.contains("Searching semantic index"),
        "expected semantic progress to stay invisible on the Issue/SPEC surface",
    );
    let direct_send_block = js_braced_block_after(html, "function sendKnowledgeSemanticSearchNow(")
        .expect("semantic direct-send helper");
    assert!(
        direct_send_block.contains("activeSocket.readyState !== WebSocket.OPEN")
            && direct_send_block.contains("activeSocket.send(JSON.stringify(message))")
            && !direct_send_block.contains("pendingMessages.push"),
        "expected semantic search to use an OPEN-only direct send that cannot enter the generic queue",
    );
    assert!(
        html.contains("% match"),
        "expected semantic search result rows to show percentage similarity",
    );
    assert!(
        !html.contains("No matching cached items"),
        "expected semantic search to stop presenting substring-filter empty copy",
    );
}

#[test]
fn embedded_web_index_window_exposes_project_index_search_contract() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("data-cmd=\"open-index\""),
        "expected sidebar to expose the Index command",
    );
    assert!(
        html.contains("search_project_index"),
        "expected Index surface search input to call the project index search backend",
    );
    assert!(
        html.contains("project_index_search_results"),
        "expected frontend to handle Index search result events",
    );
    assert!(
        html.contains("index-search-root"),
        "expected a dedicated Index window surface instead of overloading Settings",
    );
    let window = include_str!("../web-react/src/surfaces/SearchWindow.jsx");
    assert!(
        window.contains("data-index-panel=\"health\"") && window.contains("<IndexSettings"),
        "expected Index window to host the existing health/rebuild table",
    );
    assert!(
        window.contains("index-search-toolbar")
            && window.contains("index-health-toolbar")
            && window.contains("index-health-table"),
        "Index Search and Health controls must be visually separated instead of sharing one toolbar"
    );
    assert!(
        window.contains("event.key === \"Enter\"")
            && html.contains("% match")
            && window.contains("Worktree to search files in"),
        "Index Search must search on Enter and show friendly match scores and file-only worktree context"
    );
    assert!(
        window.contains("{result.openable ? <button type=\"button\""),
        "only a result that has a screen may offer Open"
    );
    assert!(
        html.contains(".index-search-panel:has(.index-result-detail)")
            && html.contains("@container (max-width: 719px)"),
        "Index Search must show the text beside the list only where it fits"
    );
    assert!(
        html.contains("INDEX_SEARCH_DEFAULT_SCOPES")
            && html.contains("selectedScopes: new Set(INDEX_SEARCH_DEFAULT_SCOPES)"),
        "Index Search must default to lightweight scopes while leaving files/docs opt-in"
    );
    assert!(
        !html.contains("buildSettingsTab(\"index\""),
        "Settings must no longer expose its own Index tab",
    );
}

#[test]
fn embedded_web_knowledge_bridge_cancels_pending_semantic_search_on_window_teardown() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("function clearKnowledgeBridgeState(windowId)"),
        "expected knowledge bridge teardown to clear pending timers before deleting state",
    );
    assert!(
        html.contains("clearKnowledgeBridgeState(windowId);"),
        "expected workspace window removal to use knowledge bridge cleanup",
    );
    assert!(
        html.contains("if (!workspaceWindowById(windowId))"),
        "expected debounced semantic search to verify the window still exists before sending",
    );
}

#[test]
fn embedded_web_knowledge_bridge_waits_for_initial_cache_load_before_semantic_search() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("state.loading && state.baseEntries.length === 0"),
        "expected semantic search scheduling to wait for initial cache load before sending",
    );
    assert!(
        // SPEC-3064 Phase 3 (E6d): the knowledge_entries body lives in the
        // knowledge kanban surface and calls scheduleKnowledgeSearch
        // directly instead of going through the frontendUnits registry.
        html.contains("const queuedQuery = state.query.trim();")
            && html.contains("if (queuedQuery)")
            && html.contains("scheduleKnowledgeSearch("),
        "expected knowledge entries response to resume queued semantic search after cache load",
    );
}

#[test]
fn embedded_web_knowledge_surface_receives_index_open_handoff_targets() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("pendingIndexOpenTargetsByPreset,")
            && html.contains(
                "const pendingIndexTarget = pendingIndexOpenTargetsByPreset.get(windowData.preset);",
            ),
        "expected extracted Knowledge surface to receive pending index-open targets before mounting",
    );
}

#[test]
fn embedded_web_knowledge_bridge_coalesces_inflight_search_and_preserves_results() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("searchInFlight") && html.contains("inFlightSearchRequestId"),
        "expected semantic search state to track the single in-flight backend request",
    );
    assert!(
        html.contains("searchGeneration")
            && html.contains("inFlightSearchIntent")
            && html.contains("queuedSearchIntent"),
        "expected semantic search to coalesce one physical request plus one generation-fenced latest intent",
    );
    assert!(
            !html.contains("state.entries = [];\n        state.emptyMessage = \"\";\n        state.pendingSearchTimer"),
            "expected semantic search scheduling to preserve visible entries while searching",
        );
}

#[test]
fn embedded_web_knowledge_bridge_correlates_detail_selection_without_resetting_refresh() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("detailRequestId") && html.contains("knowledgeDetailRequestMatches"),
        "expected entry selection to use a separate detail request correlation id",
    );
    assert!(
        html.contains("request_id: requestId,\n          number,"),
        "expected select_knowledge_bridge_entry requests to carry the detail request id",
    );
    let load_request_block = html
        .split("function requestKnowledgeBridge")
        .nth(1)
        .and_then(|tail| tail.split("\n      }").next())
        .expect("knowledge load request block");
    assert!(
        load_request_block.contains("state.loadSelectionGeneration = state.selectionGeneration;")
            && !load_request_block.contains("state.detailRequestId = 0;"),
        "expected refresh to preserve an independently correlated detail request",
    );
    assert!(
        html.contains("const matchesLoadRequest =") && html.contains("if (matchesLoadRequest)"),
        "expected detail responses to avoid clearing refresh loading for detail-only replies",
    );
    let search_block = html
        .split("case \"knowledge_search_results\":")
        .nth(1)
        .and_then(|tail| tail.split("case \"knowledge_detail\":").next())
        .expect("knowledge search results block");
    assert!(
        !search_block.contains("state.loading = false;")
            && !search_block.contains("state.refreshing = false;"),
        "expected search results to leave active refresh loading state untouched",
    );
}

#[test]
fn embedded_web_board_surface_uses_cache_backed_contract() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("board-root"),
        "expected Board root scaffold in embedded html",
    );
    assert!(
        html.contains("load_board"),
        "expected Board load event in embedded html",
    );
    assert!(
        html.contains("post_board_entry"),
        "expected Board post event in embedded html",
    );
    assert!(
        html.contains("runtime_hook_event") && html.contains("coordination_event"),
        "expected Board surface to react to live coordination hook events",
    );
}

#[test]
fn embedded_web_board_composer_textarea_keeps_scroll_surface_marker() {
    // SPEC-2008 FR-032 retired the per-class wheel whitelist; the
    // `.board-scroll-surface` marker is now informational only but is
    // still applied to the composer textarea so any future Board-specific
    // styling can hang off it without reintroducing the whitelist.
    let js = root_js_module_source("/react/islands.js");

    assert!(
        js.contains("board-textarea board-scroll-surface"),
        "expected Board composer textarea to retain its scroll surface marker class",
    );
}

#[test]
fn embedded_web_board_surface_uses_chat_first_layout() {
    let timeline = root_js_module_source("/react/islands.js");
    let html = frontend_bundle_source();

    assert!(
        html.contains("board-chat-shell")
            && html.contains("board-timeline-scroll")
            && html.contains("board-composer-bar"),
        "expected Board scaffold to be a chat timeline with a bottom-fixed composer",
    );
    assert!(
        timeline.contains("board-message ${") && timeline.contains("board-replies"),
        "expected Board entries to render as threads of posts and their replies",
    );
    assert!(
        html.contains("board-works") && !html.contains("board-side-pane"),
        "expected the Works column, not the old dashboard sidebar, beside the timeline",
    );
}

#[test]
fn embedded_web_board_surface_exposes_audience_reply_and_notification_ui() {
    let timeline = root_js_module_source("/react/islands.js");
    let html = frontend_bundle_source();

    assert!(
        timeline.contains("For you (${")
            && timeline.contains("board-audience-badge")
            && timeline.contains("board-reply-button")
            && timeline.contains("board-reply-box")
            && timeline.contains("board-reply-quote")
            && html.contains("showBoardMentionNotification"),
        "expected Board UI to expose mention audience, reply, quote, and notification affordances",
    );
}

#[test]
fn embedded_web_board_surface_does_not_render_workspace_or_planning_cards() {
    // SPEC-3064 Phase 3 (E6c): the Board mount moved into the board & logs
    // surface module (mountBoardWindow), so the render block is anchored on
    // the extracted function instead of the app.js dispatch.
    let html = frontend_bundle_source();
    let board_block = html
        .split("function mountBoardWindow(")
        .nth(1)
        .and_then(|tail| tail.split("function mountLogsWindow(").next())
        .expect("board render block");

    assert!(
        board_block.contains("board-chat-shell")
            && board_block.contains("board-timeline")
            && board_block.contains("board-composer"),
        "expected Board surface to remain a chat/event log",
    );
    assert!(
        !board_block.contains("Planning Session")
            && !board_block.contains("workspace-card")
            && !board_block.contains("active_work_projection"),
        "expected Board surface not to render Workspace or Planning Session cards",
    );
}

/// SPEC-2359 Phase W-12 Slice 3 (FR-351): the sidebar Active Works overview
/// is removed and the Work surface (Workspace Overview / Kanban) is now the
/// single home for Work lifecycle. The legacy sidebar render entrypoints and
/// the `op-active-work` DOM section must no longer ship in the bundle.
#[test]
fn embedded_web_active_work_sidebar_overview_is_removed() {
    let html = frontend_bundle_source();

    assert!(
        !html.contains("function renderActiveWorkOverview")
            && !html.contains("function renderActiveWorkAgentCard")
            && !html.contains("id=\"op-active-work\""),
        "sidebar Active Works overview must be removed in favor of the Work surface",
    );
}

/// SPEC-2359 Phase W-12 Slice 3 (FR-351): the sidebar-only `op-active-work`
/// CSS is removed when the section is retired so no orphaned styles linger.
#[test]
fn embedded_web_active_work_sidebar_css_is_removed() {
    let css = styles_components_css();

    assert!(
        !css.contains(".op-active-work"),
        "retired Active Works sidebar must not leave orphaned op-active-work CSS",
    );
}

/// SPEC-2359 Phase W-12 Slice 3 (FR-351): the Work surface renders each Work
/// card with its agent-session lifecycle state badge (Active / Paused / Done
/// / Discarded).
#[test]
fn embedded_web_work_surface_renders_lifecycle_state_badge() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("workspace-overview-lifecycle") && html.contains("formatLifecycleStateLabel"),
        "Work surface must render a lifecycle_state badge on each Work card",
    );
}

#[test]
fn embedded_web_work_detail_keeps_task_first_action_and_session_open_contract() {
    let js = workspace_kanban_surface_js();
    let css = styles_components_css();

    assert!(
        js.contains("workspace-detail-work-action-rail")
            && js.contains("workspace-detail-work-primary-action")
            && js.contains("Open session")
            && js.contains("No previous session to open. Continue work can start a new one."),
        "embedded Work detail must keep producing continuation on Work while historical sessions reopen with input enabled",
    );
    assert!(
        js.contains("createNode(\"button\", \"wizard-button\", \"Launch Agent\")")
            && !js.contains("createNode(\"button\", \"wizard-button primary\", \"Launch Agent\")"),
        "Continue work must remain the sole producing primary action",
    );
    assert!(
        css.contains(".workspace-detail-work-action-rail")
            && css.contains("@container (max-width: 760px)")
            && css.contains("white-space: nowrap"),
        "embedded task-first action rail must retain its container-responsive layout contract",
    );
}

#[test]
fn embedded_web_work_detail_execution_diagnosis_uses_existing_surface_and_operator_tokens() {
    let js = workspace_kanban_surface_js();
    let css = styles_components_css();

    assert!(
        js.contains("section.dataset.section = \"execution-diagnosis\"")
            && js.contains("settlement_severity")
            && js.contains("available_recoveries"),
        "execution diagnosis must render from the backend contract in the existing Work detail",
    );
    assert!(
        css.contains(".workspace-execution-diagnosis")
            && css.contains("var(--color-state-blocked)")
            && css.contains("var(--color-state-needs-input)")
            && css.contains("var(--color-state-done)"),
        "execution diagnosis styling must use Operator state tokens",
    );
    let diagnosis_css = css
        .split_once(".workspace-execution-diagnosis")
        .map(|(_, suffix)| suffix)
        .expect("execution diagnosis CSS")
        .split("/*")
        .next()
        .unwrap_or_default();
    assert!(
        !diagnosis_css.contains('#')
            && !diagnosis_css.contains("rgb(")
            && !diagnosis_css.contains("rgba(")
            && !diagnosis_css.contains("position: fixed")
            && !diagnosis_css.contains("position: absolute"),
        "execution diagnosis must not introduce raw colors or a bespoke overlay",
    );
}

#[test]
fn embedded_web_board_entry_ids_are_diagnostics_only() {
    let js = workspace_kanban_surface_js();

    assert!(
        js.contains("details.dataset.section = \"board-diagnostics\"")
            && js.contains("appendBoardDiagnostics(body, boardDiagnosticRefs(workspace))"),
        "raw Board entry ids must be routed through the collapsed Diagnostics disclosure",
    );
    assert!(
        !js.contains("event?.kind || event?.board_entry_id")
            && !js.contains("appendMetaText(meta, event.board_entry_id)"),
        "raw Board entry ids must not leak into lifecycle titles or metadata",
    );
}

#[test]
fn embedded_web_board_threads_share_one_left_edge() {
    // board-window FR-038: a thread reads top to bottom, whoever wrote it.
    let html = frontend_bundle_source();

    assert!(
        html.contains(".board-replies {"),
        "expected replies to be indented under the post they answer",
    );
    assert!(
        !html.contains(".board-message.user {") && !html.contains(".board-message.agent {"),
        "Board posts must not move sideways by author",
    );
}

#[test]
fn embedded_web_board_message_body_renders_markdown_with_plaintext_fallback() {
    // SPEC-2963: the body is authored in Markdown and rendered from the
    // host's typed Markdown tree (SPEC #5016 AC-019); only the plaintext fallback keeps
    // pre-wrap to preserve author-provided newlines.
    let html = frontend_bundle_source();
    let plaintext_block = {
        let start = html
            .find(".board-message-body.is-plaintext {")
            .expect("expected Board plaintext-fallback CSS block");
        let rest = &html[start..];
        let end = rest.find('}').expect("expected CSS block end");
        &rest[..=end]
    };

    assert!(
        plaintext_block.contains("white-space: pre-wrap"),
        "Board plaintext fallback must preserve newlines, got: {plaintext_block}",
    );
    let timeline = include_str!("../web-react/src/surfaces/BoardTimeline.jsx");
    assert!(
        timeline.contains(r#"<MarkdownTree className="board-message-body" nodes={content.nodes}"#),
        "Board body must render via the shared Markdown renderer",
    );
    assert!(
        timeline.contains(r#"className="board-message-title">{entry.title}"#),
        "Board card must render the optional post title",
    );
    assert!(
        html.contains(".board-message-title {"),
        "Board title styling must exist",
    );
}

#[test]
fn embedded_web_board_composer_is_body_first_and_resets_after_post() {
    let html = frontend_bundle_source();
    let composer_snippet = include_str!("../web-react/src/surfaces/BoardComposer.jsx");

    assert!(
        composer_snippet.contains("Share with agents and the Project Manager."),
        "expected Board composer to expose body-first posting copy",
    );
    assert!(
        html.contains("pendingSubmit: null")
            && html.contains("existingEntryIds: new Set")
            && html.contains("const pendingSubmit = state.pendingSubmit;")
            && html.contains("const completedSubmit = Boolean(postedEntry)")
            && html.contains("!pendingSubmit.existingEntryIds.has(entry.id)")
            && html.contains("state.composerBody = \"\";")
            && html.contains("state.pendingSubmit = null;")
            && html.contains("state.pendingSelfPostScroll = true;"),
        "expected Board post success to clear drafts only after matching submitted entry appears",
    );
    assert!(
        !composer_snippet.contains("Post update")
            && !composer_snippet.contains("Topics</span>")
            && !composer_snippet.contains("Owners</span>"),
        "expected Board composer to keep kind/topics/owners out of the primary posting path",
    );
}

#[test]
fn embedded_web_board_composer_shift_enter_submits_without_ime_conflict() {
    let composer = include_str!("../web-react/src/surfaces/BoardComposer.jsx");
    assert!(
        composer.contains("event.key === \"Enter\"")
            && composer.contains("event.shiftKey")
            && composer.contains("event.nativeEvent.isComposing")
            && composer.contains("event.preventDefault()")
            && composer.contains("onKeyDown={submitOnShiftEnter(onSubmit)}"),
        "expected Shift+Enter to submit while guarding IME composition",
    );
}

#[test]
fn embedded_web_does_not_expose_removed_memo_surface() {
    let html = frontend_bundle_source();

    assert!(
        !html.contains("data-preset=\"memo\""),
        "Memo must not be offered from Add window",
    );
    assert!(
        !html.contains("memo-root"),
        "Memo root scaffold should be removed from embedded html",
    );
    assert!(
        !html.contains("load_memo")
            && !html.contains("create_memo_note")
            && !html.contains("update_memo_note")
            && !html.contains("delete_memo_note"),
        "Memo protocol events should be removed from the frontend bundle",
    );
    assert!(
        !html.contains("memoSurface,"),
        "frontend unit registry should not expose a removed Memo surface",
    );
}

#[test]
fn embedded_web_profile_surface_uses_config_backed_contract() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("profile-root"),
        "expected Profile root scaffold in embedded html",
    );
    assert!(
        html.contains("load_profile"),
        "expected Profile load event in embedded html",
    );
    assert!(
        html.contains("select_profile")
            && html.contains("create_profile")
            && html.contains("set_active_profile")
            && html.contains("save_profile")
            && html.contains("delete_profile"),
        "expected Profile surface to expose selection, CRUD, active-switch, and save events",
    );
    assert!(
        html.contains("aria-level=\"3\">Environment variables")
            && html.contains("Variables in ")
            && html.contains("Not passed")
            && html.contains("From this computer")
            && html.contains("+ Add variable"),
        "expected Profile surface to group variables by what the set does with them",
    );
    assert!(
        !html.contains("Save now")
            && !html.contains("Profile variables")
            && !html.contains("Disabled OS variables")
            && !html.contains("Merged preview"),
        "expected the retired Profile sections to stay gone",
    );
    assert!(
        html.contains("const hasNewerDraft =")
            && html.contains("state.draft && profileDraftIsDirty(state)")
            && html.contains("profileDraftIsDirty(state)")
            && html.contains("(hasNewerDraft || profileEditingIsCurrent(windowId, state))",),
        "expected delayed Profile save snapshots to preserve newer draft edits before re-rendering",
    );
    assert!(
        html.contains("node.dataset.envKey = row.key")
            && html.contains("node.dataset.envKind = row.kind")
            && html.contains("node.dataset.envKey = currentName();"),
        "expected Profile env rows to expose stable row identity for browser automation",
    );
}

#[test]
fn embedded_web_logs_surface_uses_cache_backed_contract() {
    let html = frontend_bundle_source();

    assert!(
        root_js_module_source("/react/islands.js").contains("logs-root"),
        "expected Logs root scaffold in embedded html",
    );
    assert!(
        html.contains("load_logs"),
        "expected Logs load event in embedded html",
    );
    assert!(
        html.contains("log_entries") && html.contains("log_entry_appended"),
        "expected Logs surface to accept both snapshot and live append events",
    );
    assert!(
        root_js_module_source("/react/islands.js").contains("logs-unread-button"),
        "expected Logs surface to expose an unread warning/error badge control",
    );
}

#[test]
fn embedded_web_sidebar_replaces_retired_window_navigation() {
    let html = index_html();
    for id in [
        "preset-modal",
        "add-button",
        "window-list-button",
        "window-list-panel",
        "op-rail-window-count",
    ] {
        assert!(
            !html.contains(&format!("id=\"{id}\"")),
            "retired navigation {id} must be absent"
        );
    }
    for command in ["open-logs", "open-index", "open-profile"] {
        assert!(
            html.contains(&format!("data-cmd=\"{command}\"")),
            "sidebar must expose {command}"
        );
    }
}

#[test]
fn embedded_web_launch_wizard_actions_flow_through_named_transport() {
    let html = frontend_bundle_source();
    let submit_action = regex::Regex::new(
            r#"function sendWizardAction\(action,\s*\{\s*queueIfDisconnected\s*=\s*true\s*\}\s*=\s*\{\}\)\s*\{\s*const message\s*=\s*\{\s*kind:\s*"launch_wizard_action",\s*action,\s*\};"#,
        )
        .expect("valid regex");
    let footer_close_control = regex::Regex::new(
        r#"wizardCancelButton\.addEventListener\("click",\s*closeLaunchWizardFromChrome\);"#,
    )
    .expect("valid regex");
    let submit_button = regex::Regex::new(
            r#"function\s+handleLaunchWizardSubmitFromChrome\(\)\s*\{[\s\S]*?releaseWizardInteractionGuardForChromeAction\(\)[\s\S]*?launchWizardOpenError[\s\S]*?(?:flushWizardBranchDraft|frontendUnits\.launchWizardSurface\.flushBranchDraft)\(\);[\s\S]*?(?:sendWizardAction|frontendUnits\.launchWizardSurface\.sendAction)\(\{\s*kind:\s*"submit"\s*\}\);\s*\}"#,
        )
        .expect("valid regex");
    let chrome_guard_release = regex::Regex::new(
            r#"function\s+releaseWizardInteractionGuardForChromeAction\(\)\s*\{[\s\S]*?wizardInteractionGuard\.isActive\(\)[\s\S]*?wizardInteractionGuard\.release\(\)[\s\S]*?return\s+Boolean\(launchWizard\s*\|\|\s*launchWizardOpenError\);"#,
        )
        .expect("valid regex");
    let guarded_submit_button = regex::Regex::new(
            r#"function\s+handleLaunchWizardSubmitFromChrome\(\)[\s\S]*?releaseWizardInteractionGuardForChromeAction\(\)[\s\S]*?(?:flushWizardBranchDraft|frontendUnits\.launchWizardSurface\.flushBranchDraft)\(\);[\s\S]*?(?:sendWizardAction|frontendUnits\.launchWizardSurface\.sendAction)\(\{\s*kind:\s*"submit"\s*\}\);"#,
        )
        .expect("valid regex");
    let guarded_start_method_button = regex::Regex::new(
            r#"const\s+handleStartMethodLaunchAction\s*=\s*\(\)\s*=>\s*\{[\s\S]*?releaseWizardInteractionGuardForChromeAction\(\)[\s\S]*?setLaunchWizardPendingAction\(\{[\s\S]*?kind:\s*"use_start_method"[\s\S]*?(?:sendWizardAction|frontendUnits\.launchWizardSurface\.sendAction)\(\{[\s\S]*?kind:\s*"use_start_method""#,
        )
        .expect("valid regex");
    let submit_pointer_fallback = regex::Regex::new(
            r#"wizardSubmitButton\.addEventListener\("pointerup"[\s\S]*?handleLaunchWizardSubmitFromChrome\(\)"#,
        )
        .expect("valid regex");
    let start_method_pointer_fallback = regex::Regex::new(
        r#"button\.addEventListener\("pointerup"[\s\S]*?handleStartMethodLaunchAction\(\)"#,
    )
    .expect("valid regex");

    assert!(
        html.contains("function openIssueLaunchWizard(windowId, issueNumber)"),
        "expected issue-launch entrypoint helper in embedded html",
    );
    assert!(
        html.contains("kind: \"open_issue_launch_wizard\"")
            && html.contains("issue_number: issueNumber"),
        "expected issue launch wizard entrypoint to send the canonical frontend event payload",
    );
    assert!(
            submit_action.is_match(html),
            "expected wizard actions to be normalized through launch_wizard_action without layout coordinates",
        );
    assert!(
        !html.contains(r#"id="wizard-close-button""#) && !html.contains("wizardCloseButton"),
        "expected Launch Wizard to avoid a duplicate header Close control",
    );
    assert!(
        footer_close_control.is_match(html),
        "expected footer dismiss control to own the wizard close helper",
    );
    assert!(
        html.contains(r#"id="wizard-back-button""#)
            && html.contains("show_back_button")
            && html.contains("wizardBackButton.addEventListener(\"click\"")
            && html.contains("kind: \"back\""),
        "expected footer Back control to be backend-gated and dispatch the canonical back action",
    );
    assert!(
            // SPEC-3064 Phase 3 (E5): the close helper lives in the launch
            // wizard surface module and calls the injected transport
            // directly instead of going through the frontendUnits registry.
            html.contains("function closeLaunchWizardFromChrome()")
                && html.contains("closeLaunchWizardLocal();")
                && html.contains("sendWizardAction({ kind: \"cancel\" });"),
            "expected close helper to local-close error-only state and send cancel for normal wizard state",
        );
    assert!(
            submit_button.is_match(html),
            "expected submit control to ignore error-only state and flush branch draft before dispatching submit",
        );
    assert!(
            chrome_guard_release.is_match(html)
                && html.contains("if (!releaseWizardInteractionGuardForChromeAction())")
                && guarded_submit_button.is_match(html),
            "expected Launch Wizard chrome actions to release pending interaction guard state before dispatch",
        );
    assert!(
            html.contains("launchWizardPendingAction")
                && html.contains("launch_materialization_pending")
                && html.contains("is-launch-pending")
                && html.contains("Preparing worktree...")
                && guarded_start_method_button.is_match(html)
                && submit_pointer_fallback.is_match(html)
                && start_method_pointer_fallback.is_match(html),
            "expected Launch Wizard launch actions to expose local pending feedback and pointer-safe Start method dispatch",
        );
    assert!(
        !html.contains("event.target === wizardModal")
            || !html.contains("closeLaunchWizardFromChrome();"),
        "expected wizard backdrop clicks to stop dismissing the wizard",
    );
    // Issue #2698 PR 1 (B7) — the launch_wizard_state flow defers via
    // `wizardInteractionGuard.defer(...)` before mutating launchWizard.
    // SPEC-3064 Phase 3 (E5): the guarded mutation lives in the launch
    // wizard surface applier; app.js keeps the case arm as a thin
    // delegate. A null tombstone must not clear an open-error modal
    // during reconnect.
    let wizard_state = regex::Regex::new(
        r#"function applyLaunchWizardStateEvent\(event\)\s*\{[\s\S]*?wizardInteractionGuard\.defer\([\s\S]*?if\s*\(shouldClearLaunchWizardPendingAction\(event\.wizard\)\)\s*\{\s*clearLaunchWizardPendingAction\(\);\s*\}\s*clearLaunchWizardOpening\(\);\s*if\s*\(event\.wizard\)\s*\{[\s\S]*?launchWizardOpenError\s*=\s*null;[\s\S]*?\}\s*launchWizard\s*=\s*event\.wizard;\s*publishLaunchWizardVisibility\(\);\s*renderLaunchWizard\(\);"#,
    )
    .expect("valid regex");
    let wizard_state_delegate = regex::Regex::new(
            r#"case\s*"launch_wizard_state":[\s\S]{0,300}?launchWizardStateModel\.update\([\s\S]{0,120}?\);\s*break;"#,
        )
        .expect("valid regex");
    assert!(
        wizard_state.is_match(html)
            && wizard_state_delegate.is_match(html)
            && html.contains("const launchWizardStateModel = createUiStateStore(null);")
            && js_braced_block_after(
                html,
                "launchWizardStateModel.subscribe(state => state, state => "
            )
            .expect("shared launch wizard state subscription")
            .contains("if (state) applyLaunchWizardStateEvent(state);"),
        "expected launch wizard state updates to hydrate the shared wizard renderer",
    );
}

// SPEC-3245 Stage E: the Intake-only command route is retired while the shared
// Launch Wizard renderer and its generic controls remain available.
#[test]
fn embedded_web_has_no_legacy_intake_route_and_keeps_shared_wizard_renderer() {
    let html = frontend_bundle_source();

    assert!(
        !html.contains(r#"case "intake-session":"#)
            && !html.contains(r#"kind: "open_intake_session""#),
        "legacy Intake-only command and event routes must be absent from the embedded bundle",
    );
    assert!(
        !html.contains(r#"case "start-work":"#) && !html.contains(r#"kind: "open_start_work""#),
        "Start Work command wiring must be removed",
    );
    assert!(
        html.contains("launchWizard.show_branch_controls !== false")
            && html.contains("Plan Agent launch"),
        "expected the wizard renderer to suppress branch controls and use Plan Agent meta copy",
    );
    assert!(
        !html.contains("isStartWorkMode")
            && !html.contains(r#"wizardModal.classList.toggle("is-drawer""#),
        "expected the wizard mode to share the centered Launch Wizard modal",
    );
    assert!(
        html.contains("launchWizard.show_agent_settings") && html.contains("\"Agent\""),
        "expected the existing Agent settings renderer to stay available",
    );
}

#[test]
fn embedded_web_launch_wizard_start_methods_contract() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("wizard-progress-rail")
            && html.contains("wizard-main")
            && html.contains("wizard-content-pane"),
        "expected Launch Wizard to render a split progress/content layout",
    );
    assert!(
            html.contains("progress_steps")
                && html.contains("start_methods")
                && html.contains("show_start_methods")
                && html.contains("primary_action_label"),
            "expected Launch Wizard renderer to follow backend progress, start methods, and footer label",
        );
    assert!(
            html.contains("\"Start methods\"")
                && html.contains("start_methods")
                && html.contains(r#"kind: "use_start_method""#)
                && !html.contains("\"Quick start\"")
                && !html.contains(r#"kind: "select_quick_start""#)
                && !html.contains("quick-start-actions"),
            "expected Start methods to render direct actions instead of the old Quick Start selection model",
        );
}

#[test]
fn embedded_web_launch_wizard_runtime_confirmation_summary_contract() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("const isRuntimeConfirmation = Boolean(")
            && html.contains("launchWizard.runtime_context_resolved")
            && html.contains("launchWizard.show_runtime_confirmation"),
        "expected Launch Wizard to derive a dedicated Runtime confirmation state",
    );
    assert!(
        html.contains(
            "const showSetupForms = showManualSetup && !isRuntimeConfirmation && !planStage;"
        ),
        "expected setup form rendering to be disabled during Runtime confirmation and the stages of an Issue launch (Issue #7771)",
    );
    assert!(
            html.contains("renderWizardSummary();")
                && html.contains("const showStartMethods = Boolean(")
                && html.contains("if (showStartMethods)"),
            "expected Runtime confirmation to keep the read-only summary while hiding selection/setup rows",
        );
    assert!(
        html.contains("(showSetupForms || planStage === \"plan\")")
            && html.contains("&& launchWizard.show_branch_controls !== false")
            && html.contains("showSetupForms && launchWizard.show_linked_issue"),
        "expected branch and linked issue controls to be gated to setup forms \
             (linked issue uses dedicated show_linked_issue flag per SPEC-2014 FR-057)",
    );
}

// SPEC-2014 Amendment 2026-05-20 (US-25 / FR-057-059 / SC-032)
// The Launch Wizard "Linked issue" section must render through the
// `show_linked_issue` gate and must not contain an editable input that
// dispatches `set_linked_issue` / `clear_linked_issue` from the UI. The
// value is rendered as static read-only text.
#[test]
fn embedded_web_launch_wizard_linked_issue_is_readonly_for_issue_bridge() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("showSetupForms && launchWizard.show_linked_issue"),
        "expected Linked issue section to be gated by show_linked_issue (FR-057)",
    );
    assert!(
        !html.contains(r#"kind: "set_linked_issue""#),
        "expected the frontend to stop dispatching set_linked_issue from the wizard UI (FR-058)",
    );
    assert!(
        !html.contains(r#"kind: "clear_linked_issue""#),
        "expected the frontend to stop dispatching clear_linked_issue from the wizard UI (FR-058)",
    );
    assert!(
        html.contains("launchWizard.linked_issue_number") && html.contains("Issue number"),
        "expected the Linked issue section to render the issue number as static read-only text",
    );
}

#[test]
fn embedded_web_shared_bundle_keeps_user_facing_copy_english_only() {
    let html = frontend_bundle_source();
    let japanese_scripts = regex::Regex::new(r"[ぁ-んァ-ン一-龯]").expect("valid regex");

    assert!(
            html.contains("Open a project")
                && html.contains("Restore previous work or choose a new folder.")
                && html.contains("Launch Agent")
                && html.contains("Connected")
                && html.contains("Reconnecting"),
            "expected shared frontend bundle to keep the browser and native user-facing copy on the English contract",
        );
    // SPEC-1933 NFR-005 exception: the System Settings > Language select
    // option label "日本語" is the only approved Japanese string in the
    // embedded bundle. Strip the option text before scanning so the
    // English-only contract still catches every other unintended copy.
    let stripped = html.replace(r#"text: "日本語""#, r#"text: ""#);
    assert!(
        !japanese_scripts.is_match(&stripped),
        "expected embedded bundle copy to stay English-only for both browser and native modes \
             (SPEC-1933 NFR-005 only allows the Language select '日本語' option label)",
    );
    assert!(
        !html.contains("PoC"),
        "expected user-facing frontend copy to stop referring to the retired PoC surface",
    );
}

#[test]
fn embedded_web_frontend_units_group_stateful_surfaces() {
    let html = frontend_bundle_source();

    assert!(
        html.contains("const frontendUnits = Object.freeze({"),
        "expected embedded html to group frontend responsibilities behind a unit registry",
    );
    assert!(
            html.contains("socketTransport,")
                && html.contains("projectWorkspaceShell,")
                && html.contains("workspaceWindowManager,")
                && html.contains("terminalHost,")
                && html.contains("launchWizardSurface,")
                && html.contains("branchesFileTreeSurface,")
                && html.contains("profileSurface,")
                && html.contains("boardSurface,")
                && html.contains("logsSurface,")
                && html.contains("knowledgeSettingsSurface,"),
            "expected frontend unit registry to expose the extracted transport, workspace, terminal, wizard, branches, Profile, Board, Logs, and knowledge/settings surfaces",
        );
    assert!(
        !html.contains("window.__POC__"),
        "expected embedded runtime to stop exporting the retired PoC inspection global",
    );
}

#[test]
fn embedded_web_frontend_units_receive_and_bootstrap_through_named_surfaces() {
    let html = frontend_bundle_source();
    // SPEC #5016: workspace hydration now reaches the shell through a
    // shared model subscription rather than direct receiver rendering.
    let workspace_event = regex::Regex::new(
            r#"case\s*"workspace_state":\s*\{\s*workspaceStateModel\.update\(\(\) => \(\{ workspace: event\.workspace \}\)\);\s*break;"#,
        )
        .expect("valid regex");
    let terminal_event = regex::Regex::new(
            r#"case\s*"terminal_output":\s*applyPmWindowReceiveEvent\(event\);\s*break;\s*case\s*"terminal_snapshot":\s*applyPmWindowReceiveEvent\(event\);\s*break;"#,
        )
        .expect("valid regex");
    // Keep the embedded model/subscription wiring smoke here; the frontend
    // pull-render contract enforces the semantic receiver DOM boundary.
    let profile_model =
        regex::Regex::new(r#"const profileModel\s*=\s*createUiStateStore\("#).expect("valid regex");
    let profile_event_delegate = regex::Regex::new(
        r#"case\s*"profile_snapshot":[\s\S]{0,300}?applyProfileReceiveEvent\(event\);\s*break;"#,
    )
    .expect("valid regex");
    // Issue #2698 PR 1 (B7) — wizard_state / wizard_open_error
    // defer through `wizardInteractionGuard.defer(...)` before
    // mutating module state. SPEC-3064 Phase 3 (E5): the guarded
    // mutation lives in the launch wizard surface appliers; the
    // receive() updates the state/error models, whose subscribers delegate to
    // the same guarded surface applier. A null
    // tombstone must not clear an open-error modal during reconnect.
    let wizard_event = regex::Regex::new(
        r#"function applyLaunchWizardStateEvent\(event\)[\s\S]*?if\s*\(shouldClearLaunchWizardPendingAction\(event\.wizard\)\)\s*\{\s*clearLaunchWizardPendingAction\(\);\s*\}\s*clearLaunchWizardOpening\(\);\s*if\s*\(event\.wizard\)\s*\{[\s\S]*?launchWizardOpenError\s*=\s*null;[\s\S]*?\}\s*launchWizard\s*=\s*event\.wizard;\s*publishLaunchWizardVisibility\(\);\s*renderLaunchWizard\(\);"#,
    )
    .expect("valid regex");
    let wizard_event_delegate = regex::Regex::new(
            r#"case\s*"launch_wizard_state":[\s\S]{0,300}?launchWizardStateModel\.update\([\s\S]{0,120}?\);\s*break;"#,
        )
        .expect("valid regex");
    let wizard_open_error_event = regex::Regex::new(
            r#"function applyLaunchWizardOpenErrorEvent\(event\)[\s\S]*?launchWizard\s*=\s*null;[\s\S]*?launchWizardOpenError\s*=\s*\{[\s\S]*?renderLaunchWizard\(\);"#,
        )
        .expect("valid regex");
    let wizard_open_error_delegate = regex::Regex::new(
            r#"case\s*"launch_wizard_open_error":[\s\S]{0,300}?launchWizardOpenErrorModel\.update\([\s\S]{0,120}?\);\s*break;"#,
        )
        .expect("valid regex");
    let wizard_open_error_subscription = js_braced_block_after(
        html,
        "launchWizardOpenErrorModel.subscribe(error => error, error => ",
    )
    .expect("shared launch wizard error subscription");

    assert!(
        html.contains("frontendUnits.socketTransport.connect();"),
        "expected frontend bootstrap to connect through the socket transport unit",
    );
    assert!(
        workspace_event.is_match(html)
            && html.contains("const workspaceStateModel = createUiStateStore(null);")
            && html.contains(
                "frontendUnits.projectWorkspaceShell.renderAppState(snapshot.workspace, true);"
            ),
        "expected workspace_state events to flow through the project workspace shell unit",
    );
    assert!(
        terminal_event.is_match(html),
        "expected terminal output and snapshot events to update the shared window model",
    );
    let terminal_subscription = js_braced_block_after(
        html,
        "subscribePmWindowState(state => state.windows[state.changedWindowId], state => ",
    )
    .expect("shared window terminal subscription");
    assert!(
        terminal_subscription.contains(
            "frontendUnits.terminalHost.replaceTerminalSnapshot(state.windowId, packet.dataBase64)"
        ) && terminal_subscription
            .contains("frontendUnits.terminalHost.writeOutput(state.windowId, packet.dataBase64)"),
        "expected shared window subscriptions to retain the named terminal host delivery contract",
    );
    assert!(
        profile_model.is_match(html)
            && html.contains("profileModel.update(")
            && html.contains("profileModel.subscribe(")
            && profile_event_delegate.is_match(html),
        "expected profile snapshot events to flow through shared model subscriptions in the dedicated surface",
    );
    assert!(
        wizard_event.is_match(html)
            && wizard_event_delegate.is_match(html)
            && html.contains("const launchWizardStateModel = createUiStateStore(null);")
            && js_braced_block_after(
                html,
                "launchWizardStateModel.subscribe(state => state, state => "
            )
            .expect("shared launch wizard state subscription")
            .contains("if (state) applyLaunchWizardStateEvent(state);"),
        "expected launch wizard state events to render through the wizard surface unit",
    );
    assert!(
        wizard_open_error_event.is_match(html)
            && wizard_open_error_delegate.is_match(html)
            && html.contains("const launchWizardOpenErrorModel = createUiStateStore(null);")
            && wizard_open_error_subscription
                .contains("if (error) applyLaunchWizardOpenErrorEvent(error);"),
        "expected launch wizard open errors to render through shared state and the wizard surface unit",
    );
}

#[test]
fn embedded_web_inline_module_script_stays_under_phase_1b_budget() {
    let html = index_html();
    let lines: Vec<_> = html.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.contains("<script type=\"module\""))
        .expect("module script tag");
    let end = lines
        .iter()
        .enumerate()
        .skip(start)
        .find_map(|(index, line)| line.contains("</script>").then_some(index))
        .expect("module script end tag");
    let inline_script_lines = end.saturating_sub(start + 1);

    assert!(
        inline_script_lines < 2_000,
        "expected Phase 1B inline module script budget under 2000 lines, got {inline_script_lines}",
    );
}

/// SPEC-2008 FR-033: every panel surface must share the same window
/// background, titlebar background, and body background. Three CSS rules
/// participate in this unification:
///
/// - `.workspace-window.surface-*` — the whole-window background (visible
///   when minimized or behind the body)
/// - `.surface-* .titlebar` — the chrome at the top of the window
/// - `.surface-* .window-body` — the panel content surface
///
/// `.surface-profile`, and `.surface-knowledge` had been
/// missing from one or more of these rules, which left those panels
/// partially transparent and visually distinct from the rest.
#[test]
fn embedded_web_panel_surfaces_share_opaque_window_chrome_and_body() {
    let html = frontend_styles_bundle();

    let panel_surfaces = [
        ".surface-branches",
        ".surface-board",
        ".surface-logs",
        ".surface-knowledge",
        ".surface-mock",
        ".surface-profile",
    ];

    for (anchor, role) in [
        (
            ".workspace-window.surface-branches,",
            "workspace-window background",
        ),
        (".surface-branches .titlebar,", "titlebar background"),
        (".surface-branches .window-body,", "window-body background"),
    ] {
        let rule_start = html
            .find(anchor)
            .unwrap_or_else(|| panic!("expected unified {role} rule to anchor on `{anchor}`"));
        let rule_block = &html[rule_start..];
        let rule_end = rule_block
            .find('}')
            .unwrap_or_else(|| panic!("expected unified {role} rule to close with `}}`"));
        let rule = &rule_block[..rule_end];

        for surface in panel_surfaces {
            let needle = match role {
                "workspace-window background" => format!(".workspace-window{surface}"),
                _ => surface.to_string(),
            };
            assert!(
                rule.contains(&needle),
                "expected `{needle}` to participate in the unified {role} rule",
            );
        }
    }
}

/// SPEC-2008 FR-034: shared layout primitives must exist in CSS so panel
/// surfaces stop reinventing their own toolbar/scroll/split/empty-state
/// blocks. The four primitives below carry only the shared properties;
/// surface-specific deltas (grid template columns, padding) layer on top
/// through the surface's own class.
#[test]
fn embedded_web_workspace_layout_primitives_define_shared_contracts() {
    let html = frontend_styles_bundle();

    let primitives: [(&str, &[&str]); 4] = [
        (
            ".workspace-toolbar {",
            &[
                "display: flex",
                "align-items: center",
                "justify-content: space-between",
                "gap: 12px",
                "padding: 10px 12px",
                "border-bottom: 1px solid",
            ],
        ),
        (
            ".workspace-scroll {",
            &["flex: 1", "min-height: 0", "overflow: auto"],
        ),
        (
            ".workspace-split {",
            &["flex: 1", "min-height: 0", "display: grid"],
        ),
        (
            ".workspace-empty-state {",
            // SPEC-2356 — empty state typography flows through tokens so
            // the surface respects dual-theme text colour and the body
            // font scale. The numeric pixel value moved into `--type-sm`.
            &[
                "padding: 16px 12px",
                "font-size: var(--type-sm)",
                "color: var(--color-text-muted)",
            ],
        ),
    ];

    for (selector, expected_props) in primitives {
        let start = html
            .find(selector)
            .unwrap_or_else(|| panic!("expected layout primitive `{selector}` to be defined"));
        let block = &html[start..];
        let end = block
            .find('}')
            .unwrap_or_else(|| panic!("expected layout primitive `{selector}` to close with `}}`"));
        let body = &block[..end];
        for prop in expected_props {
            assert!(
                body.contains(prop),
                "expected layout primitive `{selector}` to declare `{prop}`, got: {body}",
            );
        }
    }
}

#[test]
fn embedded_web_profile_root_is_constrained_to_window_body() {
    let html = frontend_styles_bundle();

    let start = html
        .find(".profile-root")
        .expect("expected Profile root CSS to be defined");
    let block = &html[start..];
    let end = block
        .find('}')
        .expect("expected Profile root CSS rule to close");
    let body = &block[..end];

    for prop in [
        "position: absolute",
        "inset: 0",
        "display: flex",
        "flex-direction: column",
    ] {
        assert!(
                body.contains(prop),
                "expected `.profile-root` to declare `{prop}` so Profile panes can own vertical scroll, got: {body}",
            );
    }
}

/// SPEC-2008 FR-034: every panel surface must adopt the shared layout
/// primitives in its rendered HTML so paddings, scrollbars, and splits
/// stay in lockstep. The toolbar misnomer `.knowledge-toolbar` (which was
/// reused by Profile/Logs/Board as the generic toolbar block) is
/// retired in favour of `.workspace-toolbar`. Stacked toolbars (multi-row
/// content with search and filter chips) opt into the
/// `.workspace-toolbar.is-stacked` modifier rather than carrying a
/// surface-specific override.
#[test]
fn embedded_web_panel_surfaces_compose_with_layout_primitives() {
    let html = frontend_styles_bundle();
    // SPEC-3064 Phase 3 (E6): window mounts moved into per-window surface
    // modules, so the layout-primitive adoption contract checks the full
    // shipped JS bundle instead of app.js alone.
    let js = frontend_bundle_source();

    assert!(
            !js.contains("knowledge-toolbar"),
            "expected `.knowledge-toolbar` misnomer to be replaced by `.workspace-toolbar` everywhere it was used as a generic toolbar",
        );
    assert!(
        !html.contains(".knowledge-toolbar"),
        "expected `.knowledge-toolbar` CSS rules to be migrated to `.workspace-toolbar`",
    );

    // Each panel surface must reference the `.workspace-toolbar` primitive
    // through its window-mount output. Surface-specific deltas may be
    // layered alongside (e.g. `.branch-toolbar`).
    let toolbar_count = js.matches("class=\"workspace-toolbar").count();
    assert!(
            toolbar_count >= 6,
            "expected at least 6 panel surfaces to mount with the `.workspace-toolbar` primitive, found {toolbar_count}",
        );

    // Stacked modifier replaces the old `.knowledge-toolbar` override.
    assert!(
            html.contains(".workspace-toolbar.is-stacked"),
            "expected the stacked toolbar modifier `.workspace-toolbar.is-stacked` to be defined for multi-row toolbars",
        );

    let split_adopters = ["knowledge-split workspace-split"];
    for needle in split_adopters {
        assert!(
                js.contains(needle),
                "expected window-mount output to compose `{needle}` so split layouts share the primitive",
            );
    }

    let scroll_adopters = [
        "knowledge-detail-scroll workspace-scroll",
        "board-timeline-scroll board-scroll-surface workspace-scroll",
        "branch-scroll workspace-scroll",
    ];
    for needle in scroll_adopters {
        assert!(
                js.contains(needle),
                "expected window-mount output to compose `{needle}` so scroll regions share the primitive",
            );
    }
}

/// SPEC-2008 FR-035: shared modal frame primitives must exist so Launch
/// Wizard, Branch Cleanup, Preset modal, and any future overlay UI render
/// through a single chrome contract. The primitives are:
///
/// - `.modal-backdrop` — full-window dim layer (single rule, no
///   `.wizard-backdrop` parallel implementation)
/// - `.modal-shell` — the centered modal card surface
/// - `.modal-header` — title + actions row at the top of the shell
/// - `.modal-body` — main scrollable content region
/// - `.modal-footer` — bottom action bar
#[test]
fn embedded_web_modal_frame_primitives_define_shared_contracts() {
    let html = frontend_styles_bundle();

    // SPEC-2356 FR-001: modal frame primitives must reference design
    // tokens from `tokens.css` instead of raw colour literals so the
    // Operator dark/light dual flagship can theme them via CSS variables.
    let primitives: [(&str, &[&str]); 5] = [
        (
            ".modal-backdrop {",
            &[
                "position: absolute",
                "inset: 0",
                "align-items: center",
                "justify-content: center",
                "background: var(--color-overlay)",
            ],
        ),
        (
            ".modal-shell {",
            &[
                "max-height: calc(100vh - 48px)",
                "overflow: auto",
                "border-radius: var(--radius-lg)",
                "background: var(--color-surface-elevated)",
                "border: 1px solid",
            ],
        ),
        (
            ".modal-header {",
            &["display: flex", "align-items: flex-start"],
        ),
        (".modal-body {", &["flex: 1", "min-height: 0"]),
        (
            ".modal-footer {",
            &["display: flex", "justify-content: flex-end"],
        ),
    ];

    for (selector, expected_props) in primitives {
        let start = html
            .find(selector)
            .unwrap_or_else(|| panic!("expected modal frame primitive `{selector}` to be defined"));
        let block = &html[start..];
        let end = block.find('}').unwrap_or_else(|| {
            panic!("expected modal frame primitive `{selector}` to close with `}}`")
        });
        let body = &block[..end];
        for prop in expected_props {
            assert!(
                body.contains(prop),
                "expected modal frame primitive `{selector}` to declare `{prop}`, got: {body}",
            );
        }
    }

    assert!(
        !html.contains(".wizard-backdrop"),
        "expected `.wizard-backdrop` to be unified with `.modal-backdrop`",
    );
}

/// SPEC-2008 FR-036: Rust `WindowSurface` enum and JS `presetSurface()`
/// must agree on the panel/terminal taxonomy. The Rust side exposes
/// `WindowSurface::as_str()` returning the JS-compatible kebab-case
/// string, and the JS side returns the same set of strings. Whenever a
/// new panel surface is added, this test forces the backend and frontend
/// to be updated together.
#[test]
fn embedded_web_window_surface_enum_aligns_with_js_preset_surface() {
    use gwt::WindowSurface;

    let js = app_js();

    let pairs: &[(WindowSurface, &str)] = &[
        (WindowSurface::Terminal, "terminal"),
        // Branches and Work redirect to Knowledge in JS. Their enum variants
        // remain for persisted backend compatibility without a separate UI.
        (WindowSurface::Profile, "profile"),
        (WindowSurface::Board, "board"),
        (WindowSurface::Logs, "logs"),
        (WindowSurface::Knowledge, "knowledge"),
        (WindowSurface::Index, "index"),
        (WindowSurface::AgentKanban, "agent-kanban"),
        (WindowSurface::Mock, "mock"),
    ];

    for (variant, expected) in pairs {
        assert_eq!(
                variant.as_str(),
                *expected,
                "expected `{variant:?}.as_str()` to return `{expected}` so the JS contract stays aligned",
            );
        let return_pattern = format!("return \"{expected}\";");
        assert!(
                js.contains(&return_pattern),
                "expected JS `presetSurface()` to return `\"{expected}\"` for the corresponding preset cluster",
            );
    }

    assert!(
        WindowSurface::Work.as_str() == "work"
            && js.contains("if (preset === \"work\" || preset === \"workspace\") {\n          return \"knowledge\";")
            && js.contains("if (preset === \"branches\") {\n          return \"knowledge\";"),
        "expected legacy Work and Branches presets to route to Knowledge while preserving the backend wire value",
    );
    assert!(
        js.contains("preset === \"issue_monitor\"") && js.contains("return \"knowledge\";"),
        "expected legacy issue_monitor preset to redirect to the Knowledge Issue surface",
    );
}

/// SPEC-2008 FR-035: every existing modal must mount through the shared
/// `.modal-shell` primitive (with optional size modifier such as
/// `.modal-shell.is-wizard`). The `.modal` and `.wizard-modal` legacy
/// classes are retired.
#[test]
fn embedded_web_existing_modals_compose_with_modal_shell_primitive() {
    let html = index_html();

    assert!(
        !html.contains("class=\"wizard-modal\"") && !html.contains("class=\"wizard-backdrop\""),
        "expected Launch Wizard markup to migrate to `.modal-shell` / `.modal-backdrop`",
    );
    assert!(
        !html.contains("<div class=\"modal\">"),
        "expected legacy `.modal` class to be retired in favor of `.modal-shell`",
    );

    // Each modal entrypoint must declare `.modal-shell` on its card root.
    let shell_count = html.matches("class=\"modal-shell").count();
    assert!(
            shell_count >= 3,
            "expected at least 3 modals (preset / branch-cleanup / launch-wizard) to mount through `.modal-shell`, found {shell_count}",
        );
}

#[test]
fn embedded_web_project_picker_exposes_github_clone_action_and_modal() {
    let html = index_html();

    assert!(
        html.contains("id=\"picker-open-project\"") && html.contains("Open Folder…"),
        "Project Picker must expose the Open Folder action"
    );
    assert!(
        html.contains("id=\"picker-clone-project\"") && html.contains("Clone from GitHub…"),
        "Project Picker must expose the GitHub clone action next to Open Folder"
    );
    assert!(
        html.contains("id=\"clone-project-modal\"")
            && html.contains("aria-labelledby=\"clone-project-modal-title\"")
            && html.contains("id=\"clone-project-modal-title\""),
        "Clone Project modal must be present in embedded HTML with dialog labels"
    );
    assert!(
        html.contains("data-clone-mode=\"url\"") && html.contains("data-clone-mode=\"search\""),
        "Clone Project modal must expose URL and Search modes"
    );
}

// SPEC-2013 Phase 8 — the Open Project split-button (Issue #2684) was retired.
// The consolidated `Projects ▾` switcher owns switching plus the Open Folder /
// Clone from GitHub intake actions, so the top toolbar carries a single
// project control and no split-button group remains.
#[test]
fn embedded_web_top_toolbar_exposes_close_project() {
    let html = index_html();
    assert!(html.contains("id=\"close-project-button\""));
    assert!(!html.contains("id=\"project-switcher-button\""));
    assert!(!html.contains("id=\"project-tabs\""));
}

/// Launch Wizard hydration can add QuickStart, Docker, and Advanced form
/// content after the initial loading state. The footer must stay outside
/// that scrollable form body so the Launch button never overlaps hydrated
/// content.
#[test]
fn embedded_web_launch_wizard_scrolls_body_without_footer_overlap() {
    let html = frontend_styles_bundle();

    let css_body = |selector: &str| {
        let start = html
            .find(selector)
            .unwrap_or_else(|| panic!("expected `{selector}` CSS rule to exist"));
        let block = &html[start..];
        let end = block
            .find('}')
            .unwrap_or_else(|| panic!("expected `{selector}` CSS rule to close"));
        &block[..end]
    };

    let wizard_shell = css_body(".modal-shell.is-wizard {");
    assert!(
            wizard_shell.contains("overflow: hidden"),
            "expected Launch Wizard shell to hide shell-level overflow so only the form body scrolls, got: {wizard_shell}",
        );

    let wizard_body = css_body("#wizard-body {");
    for prop in ["overflow: auto", "min-height: 0"] {
        assert!(
            wizard_body.contains(prop),
            "expected #wizard-body to declare `{prop}` as the scroll container, got: {wizard_body}",
        );
    }

    let wizard_footer = css_body(".wizard-footer {");
    assert!(
        wizard_footer.contains("flex: 0 0 auto"),
        "expected wizard footer to keep a stable non-overlapping height, got: {wizard_footer}",
    );
}

/// SPEC-2008 FR-035 (JS-side guard): the legacy `.modal` shell class is
/// retired in HTML, so any `querySelector(".modal")` left in `app.js`
/// resolves to `null` and silently breaks the modal it backs (this
/// regressed the Branch Cleanup body in v9.11.0). Lock the JS side to the
/// `.modal-shell` primitive.
#[test]
fn embedded_web_app_js_uses_modal_shell_selector() {
    let js = app_js();
    assert!(
            !js.contains("querySelector(\".modal\")"),
            "expected app.js to query `.modal-shell` instead of the retired `.modal` class (SPEC-2008 FR-035)",
        );
    assert!(
        js.contains("querySelector(\".modal-shell\")"),
        "expected app.js to resolve at least one modal dialog through the `.modal-shell` primitive",
    );
}

/// SPEC-2008 FR-050 Phase 24: an OS host window (WebView) `resize` event
/// must fan out per-terminal `fitTerminal()` so xterm.js cols/rows stay
/// aligned with the new viewport, and `UpdateTerminalGrid` must be sent
/// for each visible terminal so the backend PTY cols/rows match. Without
/// this fan-out the wrap stays stuck until the user resizes a single
/// terminal manually.
#[test]
fn embedded_web_host_window_resize_fans_out_terminal_fit() {
    let js = app_js();
    // After SPEC-2008 Phase 24 follow-up (PR #2590), the host resize
    // fan-out is dispatched through `attachHostResizeReflow` from
    // `terminal-viewport-reflow.js`. The behaviour assertion lives in
    // `__tests__/terminal-viewport-reflow.test.mjs`; this Rust contract
    // only confirms the wiring stays in the bundle.
    let attach_call = regex::Regex::new(r#"(?s)attachHostResizeReflow\(\{(?P<body>.*?)\}\);"#)
        .expect("valid regex");
    let captures = attach_call
        .captures(js)
        .expect("expected attachHostResizeReflow wiring for host window.resize");
    let body = captures.name("body").map(|m| m.as_str()).unwrap_or("");
    assert!(
        body.contains("terminalIds: () => terminalMap.keys()")
            || body.contains("terminalMap.keys()"),
        "expected attachHostResizeReflow to iterate terminalMap so per-terminal fit \
             can fan out to every visible terminal window (SPEC-2008 FR-050), body: {body}",
    );
    assert!(
        js.contains("createTerminalFitScheduler({ fitTerminal })")
            && body.contains("fitTerminal: scheduleTerminalFit"),
        "expected attachHostResizeReflow to route fit requests through the shared \
             terminal fit scheduler while preserving fitTerminal semantics; body: {body}",
    );
}

/// SPEC-2008 FR-051 Phase 24: `canRefreshTerminalViewport` must reject
/// hidden terminal hosts so a fit during the hidden phase cannot
/// pollute xterm.js with cols/rows = 0. Surface ownership and actual DOM
/// layout determine visibility independently of retired saved placement.
#[test]
fn embedded_web_can_refresh_terminal_viewport_skips_hidden_tabs() {
    let js = app_js();
    let signature = "function canRefreshTerminalViewport(windowId) {";
    let start = js
        .find(signature)
        .expect("expected canRefreshTerminalViewport predicate definition");
    let after = &js[start..];
    let end_offset = after[signature.len()..]
        .find("\n      function ")
        .map(|i| signature.len() + i)
        .unwrap_or(after.len());
    let body = &after[..end_offset];
    // After SPEC-2008 Phase 24 follow-up, the predicate delegates to
    // `viewportEligibleForRefresh` in `terminal-viewport-reflow.js`.
    // DOM visibility behaviour is pinned by
    // `__tests__/terminal-viewport-reflow.test.mjs`; this
    // Rust contract only confirms the wiring stays in the bundle.
    assert!(
        body.contains("viewportEligibleForRefresh({"),
        "expected canRefreshTerminalViewport to delegate to viewportEligibleForRefresh \
             (SPEC-2008 FR-051 + Phase 24 follow-up); body: {body}",
    );
    assert!(
        body.contains("windowMap.get(windowId)") && !body.contains("workspaceWindowById"),
        "expected predicate to forward the DOM element without saved placement state; body: {body}",
    );
}

/// SPEC-2008 FR-051 Phase 24: when a window tab transitions from
/// `.hidden = true` to `.hidden = false` (tab switch / focus cycle /
/// window list / Command Palette), the terminal must run fit + viewport
/// refresh + focus on the next animation frame so scrollback wheel input
/// works without a user-driven resize.
#[test]
fn embedded_web_tab_visibility_transition_triggers_terminal_focus_activation() {
    let js = app_js();
    // Surface hosts own which windows are presented. The catalog loop
    // recomputes operator telemetry after mounting each live window and
    // clearing stale child visibility. Issue #3365: the
    // loop is a per-window `isolate` callback inside workspaceRenderSync so
    // one poisoned window cannot block the others, and the telemetry
    // recompute is the guard's `recompute` hook (guaranteed even on a failed
    // sync).
    let visibility_block = regex::Regex::new(
            r#"(?s)isolate\("ensure_window", workspace\.windows, \(windowData\) => \{(?P<body>.*?)\}\);"#,
        )
        .expect("valid regex");
    let captures = visibility_block.captures(js).expect(
        "expected the workspace.windows visibility loop that applies the visibility transition",
    );
    assert!(
        js.contains("recompute: recomputeOperatorTelemetry"),
        "expected the render guard to keep operator telemetry recompute wired after the visibility loop",
    );
    let body = captures.name("body").map(|m| m.as_str()).unwrap_or("");
    // After SPEC-2008 Phase 24 follow-up, the loop delegates to
    // `applyVisibilityTransition` from `terminal-viewport-reflow.js`.
    // Hidden->visible behaviour is pinned by the linkedom behaviour
    // test; here we only assert the wiring is intact.
    assert!(
        body.contains("applyVisibilityTransition({"),
        "expected the visibility loop to delegate to applyVisibilityTransition \
             so element.hidden mutation + reveal hook share one helper; body: {body}",
    );
    assert!(
        body.contains("shouldHide: false") && !body.contains("visibleWindowData"),
        "expected catalog mounts to leave visibility to the surface host; body: {body}",
    );
    assert!(
        body.contains("onReveal: () => activateTerminalOnReveal(windowData.id)"),
        "expected hidden->visible transition to delegate to the single reveal activation router; body: {body}",
    );
    assert!(
        js.contains("function activateTerminalOnReveal(windowId)")
            && js.contains("runTerminalRevealActivation({")
            && js.contains("scheduleTerminalFocusActivation(windowId, {")
            && js.contains("reason: \"visibility_reveal\""),
        "expected the reveal router to consume pending state and schedule one persisted terminal activation",
    );
    // SPEC-2008 camera-focus: the coalesced maximized-viewport sync scheduler
    // was removed entirely; no rAF fan-out for maximized windows remains.
    let shell_js = project_shell_surface_js();
    assert!(
        !js.contains("requestAnimationFrame(syncMaximizedWindowsToViewport)")
            && !shell_js.contains("requestAnimationFrame(syncMaximizedWindowsToViewport)")
            && !js.contains("scheduleMaximizedWindowsToViewportSync()"),
        "expected maximized viewport sync machinery to be removed under camera-focus",
    );
}

#[test]
fn embedded_web_first_party_assets_carry_no_inspection_concept() {
    // Issue #3410 (AC-2): the observation-only Inspection launch mode is
    // removed as a mechanism. No shipped first-party asset may carry the
    // concept — neither the blocking copy nor the execution-intent value.
    let sources: [(&str, &str); 3] = [
        ("frontend bundle", frontend_bundle_source()),
        (
            "workspace-resume-picker-modal.js",
            workspace_resume_picker_js(),
        ),
        (
            "styles/components.css",
            include_str!("../web/styles/components.css"),
        ),
    ];
    let banned = [
        "inspection",
        "inspect session",
        "inspect conversation",
        "inspect this conversation",
        "session to inspect",
        "history only",
    ];
    for (name, source) in sources {
        let lowered = source.to_ascii_lowercase();
        for phrase in banned {
            assert!(
                !lowered.contains(phrase),
                "expected {name} to carry no inspection-mode concept ({phrase:?}) after #3410 removed observation-only launches"
            );
        }
    }
}

#[test]
fn embedded_web_completed_work_resume_surfaces_open_input_capable_sessions() {
    let picker = workspace_resume_picker_js();
    let wizard = launch_wizard_surface_js();

    assert!(
        picker.contains("agent.resume_kind !== \"metadata_only\"")
            && root_js_module_source("/react/islands.js").contains("\"data-execution-intent\":\"resume\""),
        "expected the Work Resume picker to exclude fresh-start metadata and open sessions as plain input-capable resumes",
    );
    assert!(
        wizard.contains("function launchWizardStartMethodIntent")
            && wizard.contains("button.dataset.executionIntent = startMethodIntent")
            && !wizard.contains("History only"),
        "expected legacy conversation methods in the Launch Wizard to reopen conversations without an observation-only notice",
    );
    assert!(
        !picker.contains("kind: \"continue_work\"") && !wizard.contains("kind: \"continue_work\""),
        "Resume surfaces must never synthesize the producing Continue work request",
    );
}

#[test]
fn embedded_web_issue_related_work_resume_is_correlated_and_recoverable() {
    let knowledge = root_js_module_source("/knowledge-kanban-surface.js");
    let resume = knowledge
        .split("function resumeKnowledgeRelatedSession")
        .nth(1)
        .and_then(|tail| {
            tail.split("function renderKnowledgeRelatedSessionAction")
                .next()
        })
        .expect("bounded Issue Related Work Resume producer");
    assert!(
        resume.contains("const operationId = createLaunchOperationId(\"resume\");"),
        "the shipped Related Work producer must create one canonical Resume operation identity",
    );
    let pending_identity = regex::Regex::new(
        r#"(?s)launchPending\.begin\(\s*knowledgeRelatedWorkPendingKey\(sessionId\),\s*"Resume",\s*operationId,?\s*\)"#,
    )
    .expect("pending identity regex");
    assert!(
        pending_identity.is_match(resume),
        "the shipped pending entry must retain the producer operation identity",
    );
    let payload_identity = regex::Regex::new(
        r#"(?s)send\(\{.*?kind:\s*"resume_workspace_agent",.*?operation_id:\s*operationId,.*?session_id:\s*sessionId,"#,
    )
    .expect("payload identity regex");
    assert!(
        payload_identity.is_match(resume),
        "the shipped Resume payload must carry the same operation identity",
    );

    let app = app_js();
    let pending_controller = app
        .split("const launchPending = createLaunchPendingController({")
        .nth(1)
        .and_then(|tail| {
            tail.split("const continueWorkDispatcher = createContinueWorkDispatcher({")
                .next()
        })
        .expect("bounded launchPending onChange wiring");
    let pending_on_change = js_braced_block_after(pending_controller, "onChange: () =>")
        .expect("launchPending onChange block");
    assert!(
        pending_on_change.contains("renderKnowledgeBridge(")
            || pending_on_change.contains("renderAllKnowledge"),
        "the shipped pending listener must redraw Knowledge immediately after begin, settle, or timeout",
    );

    let error_case = app
        .split("case \"workspace_resume_agent_error\":")
        .nth(1)
        .and_then(|tail| {
            tail.split("case \"workspace_resume_agent_started\":")
                .next()
        })
        .expect("bounded workspace Resume error case");
    let picker = error_case
        .find("workspaceResumePicker.handleError(event)")
        .expect("picker error handler");
    let exact_settle = regex::Regex::new(
        r"const\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*launchPending\.settleAck\(event\)",
    )
    .expect("exact settle regex")
    .captures(error_case)
    .expect("retained exact-settle result");
    let settle = exact_settle
        .get(0)
        .expect("exact settle expression")
        .start();
    assert!(
        picker < settle,
        "the shipped picker handler must consume the local error before settlement rerenders it",
    );
    let settled_name = exact_settle.get(1).expect("exact settle binding").as_str();
    let settled_guard = format!("if ({settled_name})");
    let settled_feedback =
        js_braced_block_after(error_case, &settled_guard).expect("exact-settle feedback block");
    assert!(
        settled_feedback.contains("alertsToasts.push({")
            && settled_feedback.contains("level: \"error\"")
            && (settled_feedback.contains("event?.message")
                || settled_feedback.contains("event.message"))
            && settled_feedback.contains("dismissible: true")
            && settled_feedback.contains("timeoutMs: 0")
            && settled_feedback.contains("scheduleKnowledgeRelatedWorkRefresh(true)"),
        "only an exactly-settled shipped Resume error may show sticky feedback and schedule a cache-first Related Work refresh",
    );
    assert_eq!(
        error_case.matches("launchPending.settleAck(event)").count(),
        1,
        "the shipped shared pending entry must settle exactly once",
    );
    assert_eq!(
        error_case.matches("alertsToasts.push({").count(),
        1,
        "the shipped Resume error case must not show feedback outside the exact-settle guard",
    );
    assert_eq!(
        error_case
            .matches("scheduleKnowledgeRelatedWorkRefresh(true)")
            .count(),
        1,
        "the shipped Resume error case must not refresh outside the exact-settle guard",
    );
    let related_refresh = knowledge
        .split("function scheduleKnowledgeRelatedWorkRefresh")
        .nth(1)
        .and_then(|tail| tail.split("function applyLocalKnowledgeFilter").next())
        .expect("bounded Related Work refresh scheduler");
    assert!(
        regex::Regex::new(r"requestKnowledgeBridge\(windowId,\s*state\.kind,\s*false\)",)
            .expect("cache-first refresh regex")
            .is_match(related_refresh),
        "the shipped Related Work refresh scheduler must stay cache-first",
    );
}

#[test]
fn embedded_web_retires_the_autonomous_notifications_log_region() {
    // SPEC #3206 v2 FR-012 (Sc 6): the top-right floating "autonomous
    // notifications" log region is replaced by the notification center (bell +
    // unread badge + history drawer). Nothing of the retired surface may ship:
    // no module registration, no import / mount / fan-out in app.js, no CSS.
    // Precedent: SPEC-1939 Phase 13 (project-bar Index badge withdrawal).
    let html = frontend_styles_bundle();
    let js = app_js();
    let module_graph: String = root_js_module_assets()
        .iter()
        .map(|asset| asset.source)
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        !root_js_module_assets()
            .iter()
            .any(|asset| asset.path == "/autonomous-notifications.js"),
        "SPEC #3206 FR-012: autonomous-notifications.js must not be registered",
    );
    assert!(
        !js.contains("autonomous-notifications")
            && !js.contains("createAutonomousNotifications")
            && !js.contains("autonomousNotifications"),
        "SPEC #3206 FR-012: app.js must not import, mount or fan out to the retired log region",
    );
    assert!(
        !module_graph.contains("createAutonomousNotifications"),
        "SPEC #3206 FR-012: no embedded module may still define the retired region",
    );
    assert!(
        !html.contains(".autonomous-notifications"),
        "SPEC #3206 FR-012: retired region CSS must not ship",
    );

    // The replacement is wired: registered + imported, bell in the header, and
    // the autonomous fan-out records into the notification center history.
    assert!(
        root_js_module_assets()
            .iter()
            .any(|asset| asset.path == "/notification-center.js"),
        "SPEC #3206 v2: notification-center.js must be registered",
    );
    assert!(
        js.contains("from \"/notification-center.js\"")
            && js.contains("onNotificationsHost: host => notificationCenter.setHost(host)"),
        "SPEC #3206: app.js must import the notification center and host its screen",
    );
    assert!(
        module_graph.contains("view.elementId = \"op-notifications-button\"")
            && js.contains("notifications: () => notificationCenter.toggle()"),
        "SPEC #3206 FR-009 / Issue #7740: the shared header must carry the notification bell",
    );
    assert!(
        js.contains("case \"issue_monitor_toast\"") && js.contains("kind: \"issue-monitor\""),
        "SPEC #3206 FR-011: issue_monitor_toast must record into the notification center",
    );
}

#[test]
fn embedded_web_issues_settings_offer_no_launch_candidates() {
    // Issue #4777 AC-CAND1: the Agents list decides who starts first.
    let surface = settings_surface_js();
    for removed in [
        "issue_monitor_profiles",
        "Add candidate",
        "prefer_for",
        "data-settings-candidates",
        "Usage threshold (%)",
    ] {
        assert!(!surface.contains(removed), "removed setting: {removed}");
    }
    let css = static_asset_text("/styles/components.css");
    let control_styles = js_braced_block_after(css, ":root[data-theme] .settings-input")
        .expect("Settings input styles");
    assert!(control_styles.contains("var(--color-border)"));
    assert!(control_styles.contains("var(--type-"));
    assert!(!control_styles.contains("rgba("));
    assert!(!control_styles.contains("rgb("));
}

#[test]
fn embedded_web_pm_chat_is_bound_to_registered_pm_session() {
    let js = app_js();
    let pm_chat = root_js_module_source("/pm-chat.js");
    assert!(js.contains("import { createPmWindowModel } from \"/pm-chat.js\""));
    assert!(pm_chat.contains("export function createPmWindowModel"));
    assert!(js.contains("windowData.is_pm && surface === \"terminal\""));
    assert!(pm_chat.contains("event.session_id !== previous.sessionId"));
    let render_key = js_braced_block_after(js, "function workspaceWindowsRenderKey(").unwrap();
    assert!(render_key.contains("windowData?.session_id"));
    assert!(render_key.contains("windowData?.is_pm"));
    assert!(js.contains("bindPmWindowState(windowData.id, windowData.session_id)"));
    assert!(js.contains("requestPmReports(windowData.id, resync)"));
    assert!(js.contains("window.setInterval(requestVisiblePmReports, 5000)"));
    assert!(js.contains("case \"pm_reports\""));
    assert!(
        js.contains("frontendUnits.terminalHost.writeOutput(state.windowId, packet.dataBase64)")
    );
}

#[test]
fn embedded_web_pm_windows_mount_only_the_terminal() {
    let js = app_js();
    assert!(!js.contains("createPmChat"));
    assert!(js.contains("function openHomeDecisions("));
    assert!(js.contains("HUB_DECISIONS_URL_PATH"));
}

#[test]
fn embedded_web_pm_tasks_uses_the_shared_model_and_operator_tokens() {
    let pm_chat = root_js_module_source("/pm-chat.js");
    assert!(pm_chat.contains("requestTasks"));
    assert!(pm_chat.contains("mountIsland('pm-chat'"));
    assert!(root_js_module_source("/react/islands.js").contains("pm-chat__tasks"));
    assert!(pm_chat.contains("showTasks"));
    let styles = styles_components_css();
    let tasks = styles.split(".pm-chat__tasks").nth(1).expect("Task styles");
    let block = tasks.split('}').next().unwrap();
    assert!(block.contains("var(--"));
    assert!(!block.contains('#'));
    assert!(!block.contains("rgb("));
    assert!(!block.contains("rgba("));
    assert!(!block.contains("position: fixed"));
}

/// SPEC #6943 AC-3: the React bundle is self-contained. It must not import
/// modules or fetch code from anywhere, so the GUI renders offline.
#[test]
fn embedded_web_react_bundle_is_self_contained() {
    let bundle = root_js_module_source("/react/islands.js");
    assert!(
        bundle.contains("mountIsland"),
        "bundle must export mountIsland"
    );
    for primitive in [
        "import(",
        "from\"",
        "from '",
        "fetch(",
        "XMLHttpRequest",
        "importScripts",
        "WebSocket",
        "EventSource",
        "sendBeacon",
    ] {
        assert!(
            !bundle.contains(primitive),
            "React bundle must not load code or data over the network: found {primitive:?}"
        );
    }
    assert!(
        root_js_module_source("/workspace-state-notice.js").contains("from \"./react/islands.js\""),
        "the notice surface must mount through the embedded same-origin bundle"
    );
}

/// The page draws a terminal and the server keeps a copy of it for snapshots.
/// Both have to give every character the same number of columns.
#[test]
fn embedded_web_terminal_widths_match_the_server_terminal() {
    let source = root_js_module_source("/terminal-widths.js");
    let listed = |name: &str| -> Vec<String> {
        let table = source
            .split_once(&format!("const {name} = `"))
            .and_then(|(_, rest)| rest.split_once('`'))
            .unwrap_or_else(|| panic!("terminal-widths.js must hold {name}"))
            .0;
        table.split_whitespace().map(str::to_string).collect()
    };

    let mut parser = vt100::Parser::new(1, 8, 0);
    let mut counted: std::collections::BTreeMap<u16, Vec<(u32, u32)>> = Default::default();
    for character in ('\0'..=char::MAX).filter(|character| !character.is_control()) {
        parser.process(b"\r");
        parser.process(character.encode_utf8(&mut [0; 4]).as_bytes());
        let ranges = counted
            .entry(parser.screen().cursor_position().1)
            .or_default();
        let codepoint = u32::from(character);
        match ranges.last_mut() {
            Some((_, end)) if *end + 1 == codepoint => *end = codepoint,
            _ => ranges.push((codepoint, codepoint)),
        }
    }
    counted.remove(&1);
    assert_eq!(
        counted.keys().copied().collect::<Vec<_>>(),
        [0, 2],
        "terminal-widths.js lists characters of these widths"
    );
    for (width, name) in [(0, "NO_COLUMN"), (2, "TWO_COLUMNS")] {
        let expected: Vec<String> = counted[&width]
            .iter()
            .map(|(start, end)| {
                if start == end {
                    format!("{start:x}")
                } else {
                    format!("{start:x}-{end:x}")
                }
            })
            .collect();
        assert!(
            listed(name) == expected,
            "put these into {name} in terminal-widths.js: {}",
            expected.join(" ")
        );
    }
}
