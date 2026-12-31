---
id: tray-only-browser-front-door
title: Tray-only Browser Front Door — WebView 廃止・タスクトレイ常駐・autostart
area: core
version: 13
revision: 2
status: current
depends_on:
  - gwt-cli
  - runtime-daemon
  - server-url-surface
issues:
  - 2920
supersedes_issues:
  - 2920
---

# Tray-only Browser Front Door — WebView 廃止・タスクトレイ常駐・autostart

> 転記注記：出典は Issue #2920 のコメントに格納された SPEC 本体（`artifact:spec`、コメント格納型、コメント ID 4561691795、本文は索引のみ）。本文＋後続 Amendment（2026-09-14 Issue #4306、2026-09-28 Issue #4730、2026-10-09 Issue #5219）を現行形として転記した。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 11 件（原典の番号は 6 が 2 件ある重複を含む。文書順に一意化した）を AC-001〜AC-011 へ、成功基準の 13 項目を AC-012〜AC-024 へ、Issue #5219 の AC-5219-1〜AC-5219-4 を AC-025〜AC-028 へ対応づけた。FR-001〜FR-016 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の plan／tasks 節は転記対象外。本仕様は SPEC-1942 US-14 を supersede する（#1942 の転記ファイルにも状態注記がある）。 追記（v1 r3）: 原典の spec コメント（4561691795、2026-12-06 更新）の「Issue #8132 — macOS メニューバーアイコン」節にある FR-8132-1・AC-8132-1・AC-8132-2 を、原典の ID と文面のまま、機能要件・受け入れ基準の各節の末尾に収録した（原典で AC-8132-1・AC-8132-2 は未チェック）。同節のユーザーストーリー（ID なし）は収録していない。

## 目的と対象範囲

gwt は v9.x まで `wry::WebView` + `tao::EventLoop` をユーザー向け GUI の主入口とし、Finder / Dock / Start Menu から起動すると native window が立ち上がる設計だった。一方で SPEC-1942 US-14 (v9.38.0) で `gwt serve` / `gwt --headless` ルートが導入され、wry/tao を初期化せず embedded server だけを起動 + 既定ブラウザ自動 open するヘッドレス経路が追加された。結果として、WebView と browser の二重 UI 入口が並走し、Windows での WebView 起動不具合 (#2775 / #1764 / #1720)、macOS の HWND lifetime regression (SPEC-1942 Bug A)、`webview_surface` の lifetime バグなどが繰り返し発生している。

WebView 内で動いている UI 実体は xterm.js + HTML/CSS/JS であり、browser でそのまま再現できる。したがって WebView 層は実質的に「OS native ウィンドウのガワ」だけを担当しており、機能損失なしに削除可能である。さらに wry / tao / muda を削除すると約 6000 行のコードと OS 別の WebView 安定性問題を一括で解消できる。

ユーザーは「アプリ版を廃止してブラウザでの起動のみにしたい。アプリ起動したらタスクトレイに常駐して Open でブラウザが開くようにしたい。アプリアイコンをクリックするとタスクトレイに常駐、設定で OS 起動と同時に常駐も選べる。」という UX を要求した。これに対し `gwt-discussion` Phase 5 (Proposal A [chosen]) で以下を確定した: WebView 完全削除、1 ユーザー 1 tray、`gwt serve` 完全削除、tray menu はミニマル、autostart は user-level opt-in、Linux SNI 非対応 DE では best effort + `gwt open` CLI fallback、手動起動で browser auto-open はしない。

本仕様は SPEC-1942 US-14 を supersede し、SPEC-2077 (Runtime Daemon) の `gwt = user-facing front door` 責務範囲を tray launcher + embedded server まで含めた状態で再定義する。semver は major bump (v10.0.0) とし、`gwt serve` 既定 auto-open など破壊的変更を含む。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- SPEC-2077 の主 scope (runtime-state / coordination-event / forward bridge を gwtd 側へ移行する作業)。本仕様は gwt が embedded server を持ち続けることを前提とする。
- TLS / IdP / token / cookie / rate limit / brute-force protection。SPEC-1942 US-14 と同じく LAN 信頼境界を維持する。
- 既存の `gwt serve` 経路を deprecation warning 付きで残す互換モード。今回は完全削除で v10.0.0 major bump を取る。
- WebView を opt-in flag (`--legacy-gui` など) で残す経路。完全削除と決定済 (Q1 chosen)。
- macOS Cmd-Q を tray menu の Quit にバインドする native menu (LSUIElement=true 環境では macOS が独自にハンドリングする領域)。必要に応じ follow-up SPEC で扱う。
- `gwt` バイナリを system-level daemon (root LaunchDaemon / Windows Service / systemd system unit) として配布するモード。本仕様は per-user user-level autostart のみを扱う。
- Linux で AppIndicator extension の自動 install (GNOME ユーザーへの onboarding 案内のみ README に記載する想定)。

## 用語

- **Tray-resident process**: OS のタスクトレイ / メニューバー / notification area に常駐するユーザー入口プロセス。本仕様では `gwt` バイナリそのもの。
- **Embedded server**: gwt が tokio + axum で起動する HTTP / WebSocket サーバー。browser から `http://127.0.0.1:<port>/` でアクセスする UI 配信元。
- **Tray menu**: tray icon の右クリック / 左クリックで表示されるネイティブメニュー。本仕様では `Open in browser` / `About GWT` / `Quit` のみ。`About GWT` は OS native About ダイアログではなく、browser UI の About / Version surface を開く cross-platform action とする。
- **Settings page**: browser UI 内に新設する設定画面。autostart toggle / Show Logs などの UI を集約する。URL copy は tray menu `Copy URL` が正本。
- **Autostart**: OS ログイン時に自動的に `gwt` バイナリを起動する OS 機構。macOS Login Items (SMAppService または LaunchAgent plist) / Windows `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` / Linux XDG autostart (`~/.config/autostart/*.desktop`) を指す。
- **SNI host**: Linux の StatusNotifierItem 規格の host 実装。KDE Plasma / waybar / xfce4-statusnotifier-plugin など。これが無い DE (GNOME 標準など) では tray icon が表示されない。
- **`gwt open` CLI**: 起動中の tray-resident process が公開する URL を取得して既定ブラウザで開くサブコマンド。Linux SNI 非対応 DE の fallback と、terminal からの quick open を兼ねる。
- **`FrontDoorRoute`**: gwt のエントリー分岐 enum (`crates/gwt/src/runtime_support.rs:493`)。本仕様では `Gui` と `Headless` を削除し、新規 `Tray` バリアントに統合する。
- **Project Tabs**: browser UI 内で複数の Project (Git repo root) を切り替える既存 UI 機構。tray は workspace 単位の概念を持たず、Project 切替は Project Tabs に委譲する。

## 振る舞い

### シナリオ 1: macOS Finder 起動

`/Applications/GWT.app` をユーザーが Finder からダブルクリックして `gwt` プロセスが起動すると、menubar に tray icon が出現し、Dock にアイコンは出ず、Cmd-Tab にも GWT は登場しない (`LSUIElement=true`)。Tray menu には `Open in browser` / `About GWT` / `Quit` のみが並び、browser は自動では開かない。

### シナリオ 2: terminal `gwt`

terminal で `gwt` (引数なし) を実行したとき、既に同一ユーザーで tray-resident process が動いている場合は、新規プロセスは tray を二重に作らず単純に exit し、stderr に既存 server の URL を出力する。動いていない場合は tray を起動して foreground に張り付き、Ctrl-C / SIGTERM で graceful shutdown する。いずれの経路でも browser は自動では開かない。

### シナリオ 3: Open click

tray icon の `Open` メニュー項目をクリックしてハンドラが走ると、既定ブラウザ (macOS: `open` / Windows: `cmd /C start "" <url>` / Linux: `xdg-open`) が起動し `http://127.0.0.1:<port>/` を開く。同じ URL を 2 回以上開いた場合でも tray-resident process は影響を受けず動作継続する。

### シナリオ 4: About click

tray icon の `About GWT` メニュー項目をクリックしてハンドラが走ると、既定ブラウザで `http://127.0.0.1:<port>/#about` を開き、browser UI は既存 Version / Release Notes surface を About context として表示する。macOS / Windows / Linux の全 OS で同じ WebSocket / browser surface を使い、OS native About ダイアログには依存しない。

### シナリオ 5: autostart opt-in

browser UI の Settings > System で `Launch gwt at login` を ON にして設定が保存されると、macOS 13+ は SMAppService.mainApp で login item を register (System Settings「ログイン項目と機能拡張」>「ログイン時に開く」にアプリ名「GWT」が表示される)、macOS 12 以下は `~/Library/LaunchAgents/GWT.plist`、Windows は `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\GWT`、Linux は `~/.config/autostart/GWT.desktop` を install する。次回 OS ログイン時に `gwt` が自動起動し、tray icon のみ出現、browser は自動では開かない。

### シナリオ 6: autostart opt-out

Settings > System で `Launch gwt at login` を OFF にして設定が保存されると、macOS 13+ は SMAppService.mainApp を unregister、macOS 12 以下および Windows / Linux は上記 install されたファイル / レジストリ値を uninstall し、次回ログイン時に gwt は起動しない。

### シナリオ 7: Linux SNI 非対応 DE fallback

GNOME 標準 (AppIndicator extension 未導入) で `gwt` を起動し SNI host が検知できない場合、tray icon は表示されないが embedded server は起動し続け、stderr に `gwt browser URL: http://127.0.0.1:<port>/` を出力する。`gwt open` を別 terminal で実行すると同 URL を `xdg-open` で開ける。`~/.local/share/applications/gwt.desktop` shortcut から application menu 経由でも `gwt` を起動できる。（原典では本シナリオにも番号 6 が重複して付されていた）

### シナリオ 8: CI / Playwright 用途

CI runner で `gwt --no-tray --no-open` を実行すると、tray icon 生成を試みず embedded server だけを serve し、`gwt browser URL: ...` を stderr に出力、`--bind` / `--port` フラグで bind 先を制御できる。`GWT_BROWSER_URL_FILE` 環境変数の handoff 契約は維持される。

### シナリオ 9: single-instance

同一ユーザーで `gwt` が複数同時に起動された場合、後続プロセスは `(gwt_home, 'tray', user_id)` 単位の lock を取得失敗し、stderr に既存 server の URL を出して exit 0 する。Project の startup_dir はロックキーから外れ、ユーザー単位で唯一の tray を保証する。

### シナリオ 10: クロスプラットフォーム migration

v9.x ユーザーが v10.0.0 にアップグレードして初回起動すると、tray icon が即時表示され、native window が出ないことを stderr / log に明示記録する。`gwt serve` を呼ぶ既存スクリプトは exit code 2 + usage hint (`gwt --no-tray --no-open を使ってください`) を出力する。

### シナリオ 11: macOS 表示名 (Login Items / Background)

macOS 13+ で autostart を ON にした状態で System Settings >「ログイン項目と機能拡張」を開いて一覧を確認すると、アイコン付きで **アプリ名「GWT」** が表示され、開発者署名チーム名 (例: 個人 Developer ID の「Akio Jinsenji」) では表示されない。旧バージョンが残した legacy LaunchAgent (`~/Library/LaunchAgents/GWT.plist`) は SMAppService 経路有効時に install / status で検出・除去され、「バックグラウンドでのアクティビティ」側に署名チーム名の重複 entry が残らない。

## 機能要件

- **FR-001**: `crates/gwt/src/runtime_support.rs` の `FrontDoorRoute` enum から `Gui` と `Headless` を削除し、新規 `Tray` バリアントに統合しなければならない。引数なしの `gwt` / `serve` / `--headless` のいずれの argv も互換期間中は `Tray` に解決し、`gwt serve` / `gwt --headless` は exit code 2 + usage hint を出力して終了しなければならない。
- **FR-002**: `Cargo.toml` から `wry` / `tao` / `muda` 依存を削除しなければならない。`crates/gwt/src/main.rs` の WebView bootstrap (`webview_surface`、`event_loop.run`、`WebViewBuilder` 周辺)、`crates/gwt/src/native_app.rs` の wry/tao 連携、`crates/gwt/src/cli/serve.rs` 全体、`crates/gwt/tests/serve_mode_test.rs` を削除しなければならない。
- **FR-003**: `Cargo.toml` に `tray-icon` crate と `auto-launch` crate を追加しなければならない。tray-icon は macOS NSStatusItem / Windows NotifyIcon / Linux StatusNotifierItem を統一 API で扱える Tauri team 製 crate を使う。auto-launch は macOS LaunchAgent (もしくは macOS 13+ SMAppService) / Windows `HKCU\...\Run` / Linux XDG autostart の 3 ターゲットを cross-platform に扱える crate を使う。
- **FR-004**: `crates/gwt/src/cli/tray/mod.rs` に tray-resident process 本体を実装し、tray-icon イベントループ + Open / About / Quit menu handler + embedded server bootstrap を統合しなければならない。Open handler は既存 `open_url_with_os_default` (`crates/gwt/src/app_runtime/mod.rs:2943`) を再利用しなければならない。About handler は OS native About ダイアログではなく `browser_url#about` を既定ブラウザで開かなければならない。（一部置き換え、2026-12-26 に明記：メニューに About を置かず、「Needs you」の件数を出す。並びの正本は specs/core/project-per-browser-tab.md の FR-027 と FR-017 とする。削除せず明記して残す）
- **FR-005**: `crates/gwt/src/cli/tray/autostart.rs` を新設し、autostart の install / uninstall / status 操作を cross-platform に提供しなければならない。install / uninstall は冪等で、既に install 済みでも no-op で成功し、副作用としてエラーログを出さない。macOS では OS バージョンを runtime 判定し、macOS 13+ は SMAppService (`SMAppService.mainApp` の register / unregister / status) を使って System Settings の Login Items 一覧にアプリ名「GWT」で表示させ、macOS 12 以下は従来の LaunchAgent plist (`~/Library/LaunchAgents/GWT.plist`) に fallback しなければならない。SMAppService 経路では、旧バージョンが残した legacy LaunchAgent plist を install / status 時に検出して除去し、Background Task Management 上に署名チーム名 (例: 個人 Developer ID の「Akio Jinsenji」) の重複 entry を残してはならない。Windows / Linux は `auto-launch` crate の既存経路を維持する。
- **FR-006**: `crates/gwt/src/cli/open.rs` を新設し、`gwt open` サブコマンドを実装しなければならない。既存 tray-resident process の lock file から URL を読み、既定ブラウザを起動する。tray が無い場合は stderr に `no running gwt instance found` を出力して exit code 1 で終了する。
- **FR-007**: `crates/gwt/web/` の Settings > System に `Launch gwt at login` toggle を追加しなければならない。toggle は autostart の install / uninstall を呼び、OS ログイン時は tray-resident process だけを起動して browser は自動では開かない。旧 browser status strip の Copy URL surface は retired のままとし、URL copy は FR-016 の tray menu `Copy URL` が正本になる。
- **FR-008**: macOS .app bundle (`.github/workflows/release.yml` の `build-dmg` job) の `Info.plist` に `<key>LSUIElement</key><true/>` を追加し、tray-only menubar app として動作させなければならない。Dock 表示 / Cmd-Tab 表示は無効化する。
- **FR-009**: Linux 配布物として `~/.local/share/applications/gwt.desktop` 互換の `.desktop` shortcut を `dist/` に同梱し、application menu からの起動と XDG autostart の両方で再利用可能にしなければならない。（2026-12-27 補足：Linux の配布の `tar.gz` に、`gwt`・`gwtd` と一緒に `gwt.desktop` と絵の `gwt.png` を入れる。置く場所と手順は README の Linux の節に書く。gwt が自分で置くことはしない）
- **FR-010**: Windows 配布物 (`wix/main.wxs`) は tray icon リソースを含み、autostart 用の `HKCU` レジストリ操作は `auto-launch` crate がランタイムで行う。MSI 自体は `HKLM` を触らず、user-scope のみで完結しなければならない。
- **FR-011**: single-instance lock のキーを `(gwt_home, lock_kind='tray', user_id)` に変更しなければならない。`startup_dir` をキーから外し、ユーザー単位で唯一の tray-resident process を保証する。既存 `gui_single_instance::LockKind` の `Gui` / `Headless` は削除し、`Tray` のみを残す。
- **FR-012**: 手動起動 (Finder / Dock / Start Menu / terminal) でも、autostart 経由でも browser auto-open はしてはならない。Browser は tray menu Open のクリックまたは `gwt open` CLI 経由でのみ起動する。
- **FR-013**: `gwt --no-tray --no-open` の組み合わせを受け付け、tray-icon 生成を試みず embedded server だけを起動する CI モードを提供しなければならない。`--bind <ip>` / `--port <n>` フラグは既存 `gwt serve` と同じ動作を維持し、`GWT_BROWSER_URL_FILE` 環境変数による URL handoff 契約も維持する。
- **FR-014**: Linux で SNI host を検知できない場合、tray icon 生成失敗を fatal にせず embedded server を継続起動しなければならない。stderr / log に `tray: SNI host not detected, falling back to headless mode` を 1 行だけ出し、`gwt open` で browser を開ける状態を維持する。
- **FR-015**: SPEC-1942 US-14 / FR-093〜FR-101 を本 SPEC で supersede し、SPEC-1942 issue に Amendment ノートを追加しなければならない。SPEC-2077 には `gwt` 責務範囲拡張の cross-reference、SPEC-2785 には status strip URL UI retirement と tray menu URL copy の Amendment を追加する。
- **FR-016**: tray menu に `Copy URL` を追加し、選択時に起動中 embedded server の root browser URL (`browser_url`) を OS clipboard へコピーしなければならない。menu order は `Open in browser` / `Copy URL` / `About GWT` / `Quit` とする。コピー成功時は追加 UI を表示せず、失敗時は `gwt_tray` target の warning log のみを残し tray-resident process を継続しなければならない。コピー対象は `#about` などの fragment を含まない root URL とし、`gwt open` / stderr / `GWT_BROWSER_URL_FILE` の既存 URL 契約は変更しない。（一部置き換え、2026-12-26 に明記：メニューに About を置かず、「Needs you」の件数を出す。並びの正本は specs/core/project-per-browser-tab.md の FR-027 と FR-017 とする。削除せず明記して残す）

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

- **FR-017**: gwt のシステムトレイ（常駐アイコン）に、判断待ち（Decide）の件数を表示しなければならない（#7007 項目94）
  - 件数は、開いているすべてのプロジェクトと、入にしている全体の PM の判断キューの合計に、端末で返事を待つ担当と、取り込まれた後に本人だけが確かめるタスクの数（specs/pm/decision-queue.md の FR-019）を足した数とする。ページを1つも開いていなくても数える。
  - macOS はアイコンの右に数字を並べる。Windows と Linux はアイコンの右上に数字の印を重ねる（10件からは `9+`）。右下のエラーの印とは重ねない。0件の時は何も足さない。
  - 読めないキューがある時は、数えられた分に `+` を付ける。
  - トレイのメニューの `Open in browser` の次に `Needs you` を置き、件数をかっこで添える。押すと、すべてのプロジェクトの答え待ちの画面を開く。アイコンの説明文にも件数を出す。
  - キューは、中身か報告の記録が変わった時だけ読む。答えた時はすぐ、ほかのプロセスが足した時は15秒ごとの確認で反映する。
- **FR-018**: single-instance lock の持ち主は、guard ファイルのロックを持つプロセスで決める。通常の guard ファイルは終了時も消さない（消すと、入れ替わりで先にロックを取った次の gwt の guard を消すことがある）。プロセスごとの guard（`GWT_FORCE_NEW_INSTANCE`）だけは終了時に消す。動いているかを確かめるだけの一瞬のロックを、起動中の別の gwt と見なさない。
- **FR-019（ログアウトの合図でも正常に終わる）**: macOS と Linux では、gwt は SIGHUP（ログアウト、起動した terminal を閉じたとき）でも、SIGINT・SIGTERM と同じ手順で正常に終わる。どの合図で終わったかをログに残す。`nohup` のように SIGHUP を無視する設定で起動されたときは、その設定を変えない。
- **FR-020（終わりかけの gwt の後に開く）**: Quit を選んだ gwt は、終わる途中であることを、同じ場所を使う次の gwt に分かるように残す。その間に開いた gwt は、すでに動いている gwt に譲って終わらず、前の gwt が終わるのを待ってから自分が動く。待つのは10秒までで、それでも終わらない時は、これまで通り「すでに動いている」として扱う。終わる途中でない gwt が動いている時は、待たない。更新で入れ替わる時の動きは変えない。新しい gwt が起きた後の動きは、macOS、Windows、Linux で同じ。macOS でアイコンから開く時に、終わりかけの gwt を前に出すだけで新しい gwt を起こさないかどうかは macOS が決め、gwt は変えられない。後片付けが済んだ後、裏で動いている仕事のうち、人が頼んだ事を書いている途中かもしれない物（GitHub へのタスクの追加など）は、終わるのを4秒まで待つ。読むだけの物と、作り直せる控えを作る物は、0.5秒までしか待たない。どちらか決めていない物は、待つ側とする。待っても終わらない物があれば、それがどれかを記録に残す。残すと決めた記録の書き込みは、その記録の持ち主が待つ。
- **FR-021**: トレイのメニューの各プロジェクトの行の `RUN` と `ERROR` の数と、アイコンのエラーの印は、左の案内と同じタスクの数え方から出す（specs/core/project-per-browser-tab.md の FR-051、FR-052）。止めたタスクと、3 日より前の失敗は数えない。自動で始めるプロジェクトの列が今も持つ失敗は、いつの物でも数える（同 FR-051）。プロジェクトの PM がエラーで止まっている時は、エラーに 1 つ足す。

### Issue #8132 — macOS メニューバーアイコン

- **FR-8132-1**: gwt の macOS ステータス項目はロゴの透過マスクを AppKit のテンプレート画像として表示する。通常・エラー・復帰でテンプレート指定を維持し、エラーは形でも識別できるようにする。
- **FR-8132-2**: macOS ステータス項目の画像は、メニューバー専用に描いた 18pt の画像とする。アプリアイコンと同じ枝、節の丸、短い線（installer-and-update FR-124）だけを、枠を付けずに横 14pt に収め、左右に 2pt の余白を取る。エラーの時は、右下に「!」を抜いた丸を重ねる。丸は前と同じく枝の端より外に置き、右の余白へ 1.5pt まで出てよい。アプリアイコンを切り抜いて引き伸ばした画像は使わない。

## 受け入れ基準

- **AC-001**: **macOS Finder 起動**: Given `/Applications/GWT.app` をユーザーが Finder からダブルクリック、When `gwt` プロセスが起動、Then menubar に tray icon が出現し、Dock にアイコンは出ず、Cmd-Tab にも GWT は登場しない (`LSUIElement=true`)。Tray menu には `Open in browser` / `About GWT` / `Quit` のみが並び、browser は自動では開かない（原典 Acceptance Scenarios 1）。（一部置き換え、2026-12-26 に明記：メニューに About を置かず、「Needs you」の件数を出す。並びの正本は specs/core/project-per-browser-tab.md の FR-027 と FR-017 とする。削除せず明記して残す）
- **AC-002**: **terminal `gwt`**: Given terminal で `gwt` (引数なし) を実行、When 既に同一ユーザーで tray-resident process が動いている、Then 新規プロセスは tray を二重に作らず単純に exit し、stderr に既存 server の URL を出力する。動いていない場合は tray を起動して foreground に張り付き、Ctrl-C / SIGTERM で graceful shutdown する。いずれの経路でも browser は自動では開かない（原典 Acceptance Scenarios 2）。
- **AC-003**: **Open click**: Given tray icon の `Open` メニュー項目をクリック、When ハンドラが走る、Then 既定ブラウザ (macOS: `open` / Windows: `cmd /C start "" <url>` / Linux: `xdg-open`) が起動し `http://127.0.0.1:<port>/` を開く。同じ URL を 2 回以上開いた場合でも tray-resident process は影響を受けず動作継続する（原典 Acceptance Scenarios 3）。（2026-12-26 追記：「前に見ていた画面」を選んである時は、ホームの代わりに settings-and-profiles FR-043 の URL を開く。）
- **AC-004**: **About click**: Given tray icon の `About GWT` メニュー項目をクリック、When ハンドラが走る、Then 既定ブラウザで `http://127.0.0.1:<port>/#about` を開き、browser UI は既存 Version / Release Notes surface を About context として表示する。macOS / Windows / Linux の全 OS で同じ WebSocket / browser surface を使い、OS native About ダイアログには依存しない（原典 Acceptance Scenarios 4）。（一部置き換え、2026-12-26 に明記：メニューに About を置かず、「Needs you」の件数を出す。並びの正本は specs/core/project-per-browser-tab.md の FR-027 と FR-017 とする。削除せず明記して残す）
- **AC-005**: **autostart opt-in**: Given browser UI の Settings > System で `Launch gwt at login` を ON にする、When 設定が保存される、Then macOS 13+ は SMAppService.mainApp で login item を register (System Settings「ログイン項目と機能拡張」>「ログイン時に開く」にアプリ名「GWT」が表示される)、macOS 12 以下は `~/Library/LaunchAgents/GWT.plist`、Windows は `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\GWT`、Linux は `~/.config/autostart/GWT.desktop` を install する。次回 OS ログイン時に `gwt` が自動起動し、tray icon のみ出現、browser は自動では開かない（原典 Acceptance Scenarios 5）。
- **AC-006**: **autostart opt-out**: Given Settings > System で `Launch gwt at login` を OFF にする、When 設定が保存される、Then macOS 13+ は SMAppService.mainApp を unregister、macOS 12 以下および Windows / Linux は上記 install されたファイル / レジストリ値を uninstall し、次回ログイン時に gwt は起動しない（原典 Acceptance Scenarios 6。原典で番号 6 が 2 件あるうちの 1 件目）。
- **AC-007**: **Linux SNI 非対応 DE fallback**: Given GNOME 標準 (AppIndicator extension 未導入) で `gwt` を起動、When SNI host が検知できない、Then tray icon は表示されないが embedded server は起動し続け、stderr に `gwt browser URL: http://127.0.0.1:<port>/` を出力する。`gwt open` を別 terminal で実行すると同 URL を `xdg-open` で開ける。`~/.local/share/applications/gwt.desktop` shortcut から application menu 経由でも `gwt` を起動できる（原典 Acceptance Scenarios 6。原典で番号 6 が 2 件あるうちの 2 件目）。
- **AC-008**: **CI / Playwright 用途**: Given CI runner で `gwt --no-tray --no-open` を実行、When プロセスが起動、Then tray icon 生成を試みず embedded server だけを serve し、`gwt browser URL: ...` を stderr に出力、`--bind` / `--port` フラグで bind 先を制御できる。`GWT_BROWSER_URL_FILE` 環境変数の handoff 契約は維持される（原典 Acceptance Scenarios 7）。
- **AC-009**: **single-instance**: Given 同一ユーザーで `gwt` が複数同時に起動された場合、When 後続プロセスが起動、Then `(gwt_home, 'tray', user_id)` 単位の lock を取得失敗し、stderr に既存 server の URL を出して exit 0 する。Project の startup_dir はロックキーから外れ、ユーザー単位で唯一の tray を保証する（原典 Acceptance Scenarios 8）。
- **AC-010**: **クロスプラットフォーム migration**: Given v9.x ユーザーが v10.0.0 にアップグレード、When 初回起動、Then tray icon が即時表示され、native window が出ないことを stderr / log に明示記録する。`gwt serve` を呼ぶ既存スクリプトは exit code 2 + usage hint (`gwt --no-tray --no-open を使ってください`) を出力する（原典 Acceptance Scenarios 9）。
- **AC-011**: **macOS 表示名 (Login Items / Background)**: Given macOS 13+ で autostart を ON にした状態で System Settings >「ログイン項目と機能拡張」を開く、When 一覧を確認、Then アイコン付きで **アプリ名「GWT」** が表示され、開発者署名チーム名 (例: 個人 Developer ID の「Akio Jinsenji」) では表示されない。旧バージョンが残した legacy LaunchAgent (`~/Library/LaunchAgents/GWT.plist`) は SMAppService 経路有効時に install / status で検出・除去され、「バックグラウンドでのアクティビティ」側に署名チーム名の重複 entry が残らない（原典 Acceptance Scenarios 10）。
- **AC-012**: `cargo build -p gwt --bin gwt --bin gwtd` が成功し、`Cargo.lock` から `wry` / `tao` / `muda` が消えている (`grep -E '^name = "(wry|tao|muda)"' Cargo.lock` が空)（原典 成功基準）。（一部置き換え、2026-12-27 に明記：`tao` と `muda` が消えている部分は廃止。トレイのアイコンとメニューを動かすために使う。画面の部品の `wry` が無いことと、ビルドが通ることは有効。specs/core/project-per-browser-tab.md FR-026・NF-003）
- **AC-013**: `cargo test -p gwt -p gwt-core --all-features` が GREEN。tray-icon menu handler / autostart wrapper / `gwt open` CLI / single-instance tray lock / `gwt --no-tray --no-open` の自動テストを含む（原典 成功基準）。
- **AC-014**: `cargo clippy --all-targets --all-features -- -D warnings` が GREEN（原典 成功基準）。
- **AC-015**: `cargo fmt --check` が GREEN（原典 成功基準）。（廃止、2026-12-27 に明記：Rust の整形は検査しない。specs/ci/pr-ci-throughput.md FR-027）
- **AC-016**: macOS: `target/release/gwt` を Finder から起動して menubar に tray icon が表示され、Dock にアイコンが出ない (`ps aux | grep gwt` で `gwt` プロセス確認 + `osascript -e 'tell application "System Events" to get name of every menu bar item of menu bar 1 of process "GWT"'` で tray 確認)（原典 成功基準）。
- **AC-017**: macOS 13+: Settings > System で `Launch gwt at login` を ON にすると SMAppService.mainApp が register され、System Settings >「ログイン項目と機能拡張」>「ログイン時に開く」にアプリ名「GWT」(開発者名ではない) が表示され、再ログインで `gwt` が自動起動する。OFF で unregister される。旧 legacy `~/Library/LaunchAgents/GWT.plist` が存在した場合は migration で除去される。macOS 12 以下: 従来どおり `~/Library/LaunchAgents/GWT.plist` の install / uninstall で動作する（原典 成功基準）。
- **AC-018**: Windows: MSI install 後に Start Menu から `gwt` を起動し、notification area に tray icon が現れる。Settings > System の `Launch gwt at login` toggle で `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\GWT` に値が install / uninstall される (`reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v GWT` で確認)（原典 成功基準）。
- **AC-019**: Linux KDE Plasma: `gwt` を起動して system tray にアイコンが現れる。`gwt open` で browser が起動する。Settings > System の `Launch gwt at login` toggle で `~/.config/autostart/GWT.desktop` が install / uninstall される（原典 成功基準）。
- **AC-020**: Linux GNOME (AppIndicator extension 未導入): `gwt` を起動して tray は出ないが embedded server は起動、stderr に `gwt browser URL: http://127.0.0.1:<port>/` が出力される。`gwt open` で同 URL が `xdg-open` 経由で開く（原典 成功基準）。
- **AC-021**: Tray menu: `Copy URL` を選ぶと clipboard に `gwt browser URL: ...` と同じ root URL がコピーされ、続けて貼り付けた文字列が完全一致する。clipboard helper が利用できない環境では warning log が残り、tray process は継続する（原典 成功基準）。
- **AC-022**: `gwt serve` / `gwt --headless` を実行すると exit code 2 と stderr に usage hint (`gwt serve has been removed in v10. Use 'gwt --no-tray --no-open' instead.`) が表示される（原典 成功基準）。
- **AC-023**: `.github/workflows/release.yml` の `build-dmg` job が `LSUIElement=true` を `Info.plist` に書き込む。`scripts/test_release_assets.cjs` を拡張して `<key>LSUIElement</key>\s*\n\s*<true/>` を grep で検証する（原典 成功基準）。
- **AC-024**: SPEC-1942 / SPEC-2077 / SPEC-2785 のそれぞれに本 SPEC への cross-reference Amendment が `gwtd issue spec <n> --section spec --append` 経由で追記され、`gwtd issue spec <n>` で読み戻して確認できる（原典 成功基準）。
- **AC-025**: no-tray の tray 登録省略、親死亡（ppid=1 含む）と最後の browser session 終了による停止を回帰テストで証明する（原典 AC-5219-1、Issue #5219）。
- **AC-026**: no-open、通常 tray/autostart、URL handoff と stable port の既存契約が通る（原典 AC-5219-2、Issue #5219）。
- **AC-027**: exact-relaunch / gwt-core test_support / integration harness の所有 PID が cleanup 後に残らず、browser-check の trap が成功・失敗時に機能する（原典 AC-5219-3、Issue #5219）。
- **AC-028**: checkout + fresh HOME による headed Chromium dark/light、console/page error ゼロ、所有 PID 消滅を確認する。User Verification Result は unattended 起動では n/a (autonomous)（原典 AC-5219-4、Issue #5219）。

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

- **AC-029**: システムトレイの常駐アイコンに判断待ち（Decide）の件数が表示され、判断待ちの増減に追随して件数が変わる。（検証方法：表示確認。件数の合計と印の描き方は自動テスト）（#7007 項目94）

### Issue #8132 — macOS メニューバーアイコン

- **AC-8132-1**: macOS で通常とエラーの画像を単色で区別でき、明暗は AppKit が決める。エラー解消時は通常アイコンに戻る。
- **AC-8132-2**: Dock/Finder のアプリアイコンと他 OS のトレイ表示に対する変更がない。
- **AC-8132-3**: macOS の通常とエラーの画像が 18pt で描かれ、左右に 2pt の余白があり（エラーの丸だけは右の余白へ 1.5pt まで出る）、隣の標準的なアイコン（時計など）と釣り合う大きさに見える。

### Issue #4306 — Windows dependency compatibility（2026-09-14）

- **AC-030**: Acceptance for this maintenance slice is tracked by Issue #4306 AC-1 through AC-4: both Windows binaries build with 0.100, the error API and Clippy pass, existing autostart tests pass without adding behavior tests, and the separate dependency PRs #4301/#4304 are redundant or green after landing（原典 2026-09-14 Windows dependency compatibility 節の Acceptance、Issue #4306。元は ID なし、転記時に付番）。
- **AC-031**: 終わる gwt が後片付けをしている間に次の gwt が guard のロックを取っても、guard ファイルは残り、動いているかの確認は「動いている」と答える（FR-018）。
- **AC-032**: SIGHUP・SIGTERM・SIGINT のそれぞれで、Quit と同じ終了の手順が始まり、合図の名前がログに残る。（検証方法：自動テスト。FR-019）
- **AC-033**: Quit の途中でもう一度 gwt を開くと、前の gwt が終わった後に、新しい gwt が動いている。前の gwt が終わらない時は、決めた時間で待つのをやめる。読むだけの裏の仕事が動いていても、後片付けが済めば、見張りの5秒を待たずに終わる。Quit の直前に人が頼んだ事は、4秒以内に書き終わるなら失われない。（検証方法：自動テスト、本物のプログラムでの確認。FR-020）
- **AC-034**: 担当が失敗すると、そのプロジェクトの行の `ERROR` が 1 になり、アイコンにエラーの印が付く。3 日たつと、ほかに失敗が無ければ、数は 0 に戻り、印も消える。（検証方法：Rust の単体テスト）（FR-021）

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- gwt CLI（`gwt-cli`、#1942）：US-14（`gwt serve` / `gwt --headless`）の owner。本仕様が US-14 / FR-093〜FR-101 を supersede する。
- ランタイムデーモン（`runtime-daemon`、#2077）：`gwt` = user-facing front door / gwtd = runtime owner の境界の owner。本仕様は `gwt` の責務範囲を tray launcher + embedded server まで含めて再定義する。
- Server URL Surface（`server-url-surface`、#2785）：server URL の open/copy/handoff surface の owner。本仕様で status strip の Copy URL を retire し、tray menu `Copy URL`（FR-016）へ移行した。

## 設計

原典の Amendment の記録（要件本文は機能要件に統合済み）：

### 2026-09-14 Windows dependency compatibility（Issue #4306）

Windows users can continue building and using the existing current-user autostart integration after upgrading windows-registry and windows-result to 0.100. FR-005 compatibility clarification: update both direct dependencies together so registry errors and AutostartError use the same windows-result Error type. Use the supported HRESULT conversion API. Preserve HKCU scope, quoted executable paths, StartupApproved interpretation, and missing-entry idempotency; no new UI or autostart behavior is introduced. Acceptance for this maintenance slice is tracked by Issue #4306 AC-1 through AC-4.

### 2026-09-28 起動順序の改訂（Issue #4730）

PM 裁定に従い、重い project/session bootstrap の完了を tray 生成・native event loop 開始の前提にしない。起動中は Starting を表示し、Open を即時に受け付け、完了後に保留した要求を処理する。Quit は bootstrap 完了を同期 wait しない。single-instance / stable port / restore authority の契約は維持する。詳細 AC は #4730、経路インベントリは #3820、予算は #3700 に置く。

The native tray callback must not perform OS process creation synchronously: even a launcher whose child is detached can block in CreateProcess (observed Open MenuEvent 773ms, watchdog at 108ms, WM_NULL timeout506ms). Dispatch Open/About/Project browser launch through the existing blocking worker pool, keep errors logged, and restore the Open label through a completion event. Open acknowledges acceptance with Starting text before scheduling; queued startup Open uses the same path after bootstrap. The browser launcher CLI behavior and URL construction remain unchanged.

### 2026-10-09 一時起動の寿命と後始末（Issue #5219）

FR-013 補足: `--no-tray` は tray icon の生成を試みない一時インスタンスとする。起動時に記録した親プロセスが終了・消失・別 PID identity となった場合、または一度接続した最後の browser session が切断され再接続猶予を過ぎた場合、既存の graceful shutdown と bounded backstop で自身を終了する。起動時から orphan（Unix ppid=1）である場合も終了する。Agent pane socket は browser session と数えない。再読み込みや短い再接続では終了させない。ブラウザ未接続のサーバーは親プロセスの寿命に従う。FR-012 の起動時 no-auto-open、通常の tray/autostart、single-instance / stable port / URL handoff は維持する。テスト・検証ハーネスは `--no-tray --no-open` を使い、起動直後から所有 PID を保持して trap / finally / Drop で成功・失敗・readiness 失敗時の終了を保証し、PID 消滅を確認する。受け入れ基準は AC-025〜AC-028（原典 AC-5219-1〜AC-5219-4）。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2920 から転記。受け入れシナリオ（原典の番号重複 6 を文書順に一意化）・成功基準・Issue #5219 の受け入れ基準へ AC 番号を付番した。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B17 として、項目94 を統合し、FR-017・AC-029 を追記した。対応表は specs/MIGRATION.md を参照。
- v1 r3（2026-12-08、#8149）：原典（Issue #2920 の spec コメント 4561691795）の現行版に ID つきの定義行があり本ファイルに無かった 3 件（FR-8132-1・AC-8132-1・AC-8132-2、「Issue #8132 — macOS メニューバーアイコン」節）を、原典の ID と文面のまま追加した。既存の行は変更なし。
- v2 r1（2026-12-08、#8149）：原典（Issue #2920 の spec コメント 4561691795、2026-12-06 更新）と箇条単位で照合した。差し替え 13 件（AC-001〜AC-011：シナリオ番号と題名だけの要約を、原典の受け入れシナリオの全文（Given / When / Then）へ。AC-016・AC-018：成功基準の末尾にある確認コマンドの括弧書きが落ちていた）、原典にあって本ファイルに無かった受け入れ基準の追加 1 件（AC-030：2026-09-14 Windows dependency compatibility 節の Acceptance の全文。設計節では「AC-1 through AC-4」までで切れていた）。ほかの行は変更なし。
- v3 r1（2026-12-25、#8153）：入れ替わりの時の guard ファイルの扱い（FR-018・AC-031）を定めた。
- v4 r1（2026-12-25）：意味変更。ログアウトの合図でも正常に終わり、終わった理由をログに残すこと（FR-019・AC-032）を定めた。
- v5 r1（2026-12-25、#8132）：意味変更。macOS のメニューバーの画像を、枠を細い線で残した 18pt の専用画像に定めた（FR-8132-2・AC-8132-3）。
- v5 r2（2026-12-26）：AC-003 に、「前に見ていた画面」を選んである時は settings-and-profiles FR-043 の URL を開くことを足した。
- v6 r1（2026-12-26、#7007）：意味変更。答え待ちの件数の数え方、アイコンとメニューでの出し方、読み直す時を FR-017 に定めた。
- v7 r1（2026-12-26、#8149）：意味変更。メニューの About の廃止と、並びの正本を明記した。文面は変えていない。
- v8 r1（2026-12-27、#7007、できた画面の通し歩き）：意味変更。自動で起動する設定の名前を「Launch gwt at login」にした（製品の名前の書き方をそろえた）。
- v9 r1（2026-12-27、#7007）：意味変更。メニューバーの件数に、端末で返事を待つ担当を入れた（FR-017）。
- v9 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 2 件に、置き換えの印を付けた（AC-012、AC-015）。元の文面は変えていない。
- v9 r3（2026-12-27、#2920）：意味を変えない補足。FR-009 の `gwt.desktop` が、リポジトリの `dist/` にあるだけで配布物に入っていなかったので、配布の `tar.gz` に入れることを明記した。
- v10 r1（2026-12-27、#7007、使う人の目での2回目の通し歩き）：意味変更。メニューバーの件数に、取り込まれた後に本人だけが確かめるタスクを入れ、画面の件数と同じにした（FR-017）。
- v11 r1（2026-12-28、Windows の実機で見つけた事）：意味変更。Quit の途中で開いた gwt が、終わりかけの gwt に譲って消えず、待ってから動くようにした（FR-020・AC-033）。どちらの gwt も残らなかった。終わる時に、裏の仕事を限りなく待たないようにもした。人が頼んだ事を書く仕事だけは待つ。
- v12 r1（2026-12-30）：意味変更。アプリのアイコンが変わるのに合わせ、メニューバーの画像を、枠の無い枝と短い線にした（FR-8132-2・AC-8132-3）。Windows と Linux の常駐の画像は、小さい大きさ用の絵から作る。
- v13 r1（2026-12-31、オーナーの指摘）：意味変更。トレイの数とエラーの印を、左の案内と同じタスクの数え方にした（FR-021、AC-034）。それまでは担当の窓を数えていたので、何週間も前の失敗でもエラーの印が付いたままだった。
- v13 r2（2026-12-31）：意味変更なし。列が今も持つ失敗は数えることを、FR-021 にも書いた。
