---
id: server-url-surface
title: Server URL Surface — GUI ステータスバー表示・ブラウザ起動・コピー・headless 出力契約
area: gui
version: 4
revision: 2
status: current
depends_on:
  - operator-design-system
  - notification-error-bus
  - installer-and-update
  - tray-only-browser-front-door
issues:
  - 2785
supersedes_issues:
  - 2785
---

# Server URL Surface — GUI ステータスバー表示・ブラウザ起動・コピー・headless 出力契約

> 転記注記：出典は Issue #2785 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed、2026-05-28／06-01／06-09／06-20 の各 Amendment を含む）。原典の文字 ID は次へ対応づけた：FR-A〜FR-G→FR-001〜FR-007、NFR-1〜NFR-3→NF-001〜NF-003、US-1 のシナリオ 1〜5→AC-001〜AC-005、US-2 のシナリオ 1〜3→AC-006〜AC-008、SC-1〜SC-5→AC-009〜AC-013。Amendment が導入した新規要件のうち tray menu の Copy URL（2026-06-09）とそのラベルへの URL 併記（2026-06-20）には FR-008・FR-009 を付番した。原典の tasks 節とコメント側の plan は転記対象外。
>
> 差異注記（現行状態）：原典の基底形が定義した status strip の URL セル（FR-001〜FR-005・FR-007 の置き場所）は、後続 Amendment で段階的に置き換えられた。2026-05-28 Amendment で機能は SPEC-2920 により browser UI の Settings page へ移植される方針となり、2026-06-01 Amendment で下部 `op-status-strip` から URL セル・Copy URL ボタンを削除し、左端の接続表示を `LIVE` から `ONLINE`／`OFFLINE` へ改名した。2026-06-09／06-20 Amendment で URL コピー導線は native tray menu の `Copy URL`（ラベルに root URL を併記）へ移った。現行の URL 導線は tray の `Open in browser`／`Copy URL`、`gwt open`、headless の stderr `gwt browser URL: ...` と `GWT_BROWSER_URL_FILE` であり、headless 出力契約（FR-006）は全 Amendment を通じて維持されている。本ファイルは基底形を原文どおり転記し、現行状態はこの注記と各 Amendment の記録で示す。

## 目的と対象範囲

GUI モード (WebView シェル) で gwt が起動するローカル axum サーバーの URL がアプリ内に一切表示されない。`http://127.0.0.1:<ephemeral>/` がどこにも見えないため、ユーザーは外部ブラウザ・Playwright 接続・URL を chat に貼り付け等の場面で stderr ログを掘り出す必要がある。本仕様は GUI ステータスバー (`op-status-strip`) に server URL を表示し、click で OS デフォルトブラウザを起動、隣接コピーアイコンで clipboard コピーを提供する。headless モード (`gwt serve` / GUI 共通) の既存出力契約 (stderr `gwt browser URL: ...` + `GWT_BROWSER_URL_FILE` 環境変数) は変更せず、SPEC レベルで明文化し regression test を追加する。

## 対象外

原典に独立した Out of Scope の節はない。基底形の範囲は status strip への URL セル追加と headless 出力契約の明文化に限られ、後続 Amendment による面の移行（Settings page／tray menu）は SPEC-2920 の管轄である。

## 用語

- **server URL（bound URL）**: gwt が起動するローカル axum サーバーの URL（`http://127.0.0.1:<port>/`）。backend の origin 検証の比較元。
- **op-status-strip**: GUI 下部のステータスバー。Operator Design System（SPEC-2356）が design owner。
- **headless 出力契約**: stderr の `gwt browser URL: ...` 行と `GWT_BROWSER_URL_FILE` 環境変数による URL ハンドオフの契約（FR-006）。

## 振る舞い

### US-1: GUI ステータスバーで URL を即座に確認し外部ブラウザで開く

1. GUI シェル起動済みのとき、ユーザーが URL セルを click すると、OS デフォルトブラウザで `http://127.0.0.1:<port>/` が開く。
2. GUI シェル起動済みのとき、ユーザーがコピーアイコンを click すると、clipboard に完全 URL が書き込まれ短時間 `Copied` インジケーターが表示される。
3. URL セルに hover すると tooltip で `Open in browser` を示し、コピーアイコンには `Copy URL` を示す。
4. backend が WebSocket で `open_server_url` イベントを受信し含まれる URL が server bound URL と一致しない場合、backend は open を実行せず trace ログのみ残す (オープンリダイレクト対策)。
5. クリップボード API 権限拒否の場合、エラーが既存 notification surface (SPEC-1924) に表示され clipboard は変更されない。

### US-2: Headless 出力契約の SPEC 保証

1. `gwt serve` で起動したとき、stderr を観測すると `gwt browser URL: http://127.0.0.1:<port>/` 行が出力される。
2. `gwt serve` で起動したとき、stderr を観測すると `gwt serve: press Ctrl-C to stop` 行も出力される。
3. `GWT_BROWSER_URL_FILE=<path>` 環境変数指定で起動すると、指定ファイルに URL が書き込まれる。

### エッジケース（原典）

- 完全 URL は `text-overflow: ellipsis` + tooltip で width 圧迫を緩和する。
- WebSocket 切断中も `window.location.origin` は変わらないため URL 表示は継続する。サーバー側プロセス停止時の click はブラウザ側でエラー表示となるが、許容する。
- WebView 内 `window.open(url, "_blank")` は wry の new-window policy で挙動が不定なので使用しない。必ず backend 経由で OS default browser を起動する。
- Origin が一致しない `open_server_url` リクエストは backend で拒否し no-op + trace log のみとする。
- `GWT_BROWSER_URL_FILE` が指定するパスが書き込み不能な場合、起動自体は継続し既存の handoff 失敗ログのみ残る。

## 機能要件

- **FR-001**: `crates/gwt/web/index.html` の `op-status-strip` に `LIVE` セルの右隣で新セル `op-status-strip__cell--server-url` を追加する。セルは label `URL` と完全 URL value、隣に copy アイコンボタン (U+29C9 など) を持つ。（原典 FR-A。置き場所は後続 Amendment で移行済み — 転記注記の差異注記を参照）
- **FR-002**: 表示する URL は frontend が `window.location.origin + "/"` から取得する (既存 `websocketUrl()` と同じ前提)。Rust 側からの追加 push は不要。（原典 FR-B）
- **FR-003**: URL value セル click で WebSocket inbound event `open_server_url` を backend へ送信する。backend は新関数 `open_url_with_os_default(&url)` で OS デフォルトブラウザを起動する。（原典 FR-C）
- **FR-004**: コピーアイコン click は `navigator.clipboard.writeText(url)` を呼び、成功時は短時間 `Copied` インジケーターを表示する。失敗時はエラー通知。（原典 FR-D）
- **FR-005**: `open_url_with_os_default(&url)` は受け取った URL が server's bound URL (または同 origin の `/`) と完全一致する場合のみ実行する。validation 失敗時は no-op で trace ログのみ残す。（原典 FR-E）
- **FR-006**: headless 出力契約を SPEC レベルで明文化する:（原典 FR-F）
  - stderr に `gwt browser URL: <url>` を必ず出力する (GUI / serve mode 共通)。
  - `gwt serve` mode は加えて `gwt serve: press Ctrl-C to stop` を stderr に出力する。
  - `GWT_BROWSER_URL_FILE` 環境変数が non-empty の場合、指定ファイルに URL を書き込む (既存 `write_browser_url_handoff_file` 経路)。
- **FR-007**: URL セルおよびコピーアイコンは `aria-label`、`role="button"`、`tabindex="0"`、Enter/Space キーボード操作対応 (既存 `app-version` パターンと整合)。（原典 FR-G）
- **FR-008**: tray menu に `Copy URL` を置き、`Open in browser` と同じ root browser URL (`browser_url`) を OS clipboard に書き込む。成功時は追加 UI を出さず、失敗時は tray process を止めず `gwt_tray` warning log のみを残す。（2026-06-09 Amendment で付番）
- **FR-009**: The tray menu `Copy URL` item must display the same root browser URL that it copies to the OS clipboard. The menu label is `Copy URL (<browser_url>)`, for example `Copy URL (http://127.0.0.1:54321/)`, so the active port is visible before the user clicks. This amendment does not change the clipboard payload, the `Copy URL` menu id, menu ordering, `Open in browser`, `gwt open`, stderr `gwt browser URL: ...`, or `GWT_BROWSER_URL_FILE`. The root `browser_url` remains the existing runtime source of truth.（2026-06-20 Amendment で付番）
- **FR-010**: 下部 `op-status-strip` から `URL` セル、完全 URL value、Copy URL ボタンを削除する。（2026-06-01 Amendment。元は ID なし、転記時に付番）（置き換え、2026-12-25 に明記：下の帯に、サーバーの URL とコピーのボタンを置く。下の帯はモック v4 の「稼働指標の帯」とする、というオーナー確認（2026-12-13、裁定39）による。後継は FR-015。削除せず明記して残す）
- **FR-011**: frontend は下部 strip から `open_server_url` を送信しない。（2026-06-01 Amendment。元は ID なし、転記時に付番）（2026-12-25 補足：有効。下の帯の URL は表示とコピーだけで、押しても開かない。FR-015）
- **FR-012**: backend の既存 `open_server_url` 受信・検証経路は互換 cleanup まで残してよいが、新しい下部 UI からは到達不能にする。（2026-06-01 Amendment。元は ID なし、転記時に付番）（2026-12-25 補足：有効。下の帯の URL は表示とコピーだけで、押しても開かない。FR-015）
- **FR-013**: 左端の `LIVE` 表示は WebSocket bridge の接続状態を示していたため、意味が伝わるよう接続中 `ONLINE`、切断中 `OFFLINE` に改名する。（2026-06-01 Amendment。元は ID なし、転記時に付番）
- **FR-014**: 旧 `op-status-strip` の URL cell / Copy URL button は retired のままとし、browser UI 下部には復活させない。（2026-06-09 Amendment。元は ID なし、転記時に付番）（置き換え、2026-12-25 に明記：下の帯に、サーバーの URL とコピーのボタンを置く。下の帯はモック v4 の「稼働指標の帯」とする、というオーナー確認（2026-12-13、裁定39）による。後継は FR-015。削除せず明記して残す）
- **FR-015**: 全ページ共通の下の帯の左に、サーバーの URL をそのまま出し、その横にコピーのボタンを置く。コピーしたことを短く知らせる。URL を押して開く操作は置かない。コピーできない時は、その横で、選んで写せることを伝える。幅 860px 以下では、モック v4 と同じく出さない（その画面の広さでは、ブラウザーが同じ URL を出している）。（オーナー確認 2026-12-13、裁定39。形はモック v4 の下の帯）

## 受け入れ基準

- **AC-001**: Given GUI シェル起動済み、When ユーザーが URL セルを click、Then OS デフォルトブラウザで `http://127.0.0.1:<port>/` が開く（原典 US-1 シナリオ 1）。（廃止、2026-12-27 に明記：下の帯の URL は表示とコピーだけで、押しても開かない。FR-011・FR-015）
- **AC-002**: Given GUI シェル起動済み、When ユーザーがコピーアイコンを click、Then clipboard に完全 URL が書き込まれ短時間 `Copied` インジケーターが表示される（原典 US-1 シナリオ 2）。
- **AC-003**: Given URL セルに hover、Then tooltip で `Open in browser` を示し、コピーアイコンには `Copy URL` を示す（原典 US-1 シナリオ 3）。（一部置き換え、2026-12-27 に明記：下の帯の URL は押して開くものではないので、`Open in browser` の説明は出さない。コピーのボタンの説明は今も有効。FR-015）
- **AC-004**: Given backend が WebSocket で `open_server_url` イベントを受信し含まれる URL が server bound URL と一致しない、Then backend は open を実行せず trace ログのみ残す (オープンリダイレクト対策)（原典 US-1 シナリオ 4）。
- **AC-005**: Given クリップボード API 権限拒否、Then エラーが既存 notification surface (SPEC-1924) に表示され clipboard は変更されない（原典 US-1 シナリオ 5）。
- **AC-006**: Given `gwt serve` で起動、When stderr を観測、Then `gwt browser URL: http://127.0.0.1:<port>/` 行が出力される（原典 US-2 シナリオ 1）。
- **AC-007**: Given `gwt serve` で起動、When stderr を観測、Then `gwt serve: press Ctrl-C to stop` 行も出力される（原典 US-2 シナリオ 2）。（廃止、2026-12-27 に明記：`gwt serve` は無くし、実行すると代わりの使い方を示して終わる。specs/core/tray-only-browser-front-door.md FR-001・AC-022）
- **AC-008**: Given `GWT_BROWSER_URL_FILE=<path>` 環境変数指定で起動、Then 指定ファイルに URL が書き込まれる（原典 US-2 シナリオ 3）。
- **AC-009**: 起動後 1 秒以内に URL セルが完全 URL を表示する（原典 SC-1）。
- **AC-010**: URL セル click から OS ブラウザ起動まで 1 秒以内（原典 SC-2）。（廃止、2026-12-27 に明記：下の帯の URL は表示とコピーだけで、押しても開かない。FR-011・FR-015）
- **AC-011**: コピーアイコン click から clipboard 書き込みまで 1 秒以内（原典 SC-3）。
- **AC-012**: 任意 URL (origin 不一致) を `open_server_url` で送っても backend が open を拒否する unit test が通る（原典 SC-4）。
- **AC-013**: stderr と `GWT_BROWSER_URL_FILE` 出力契約が regression test で検証されている (`crates/gwt/tests/serve_mode_test.rs` の現行 assertion を強化)（原典 SC-5）。
- **AC-014**: 幅 860px を超えるどのページでも、下の帯にサーバーの URL が出る。コピーのボタンを押すと、クリップボードに同じ URL が入り、コピーしたことが出る（検証方法：画面の表示確認。FR-015）。

## 非機能要件

- **NF-001**: 起動完了から 1 秒以内に URL セルが完全 URL を表示する (xterm.js 初期化や WebSocket 接続を待たない)。（原典 NFR-1）
- **NF-002**: URL value cell の文字幅が status strip 全体の半分を超えないよう `max-width` と ellipsis を制御する。（原典 NFR-2）
- **NF-003**: WebSocket 接続切断 / 再接続中も URL セルの表示は継続する (`window.location.origin` が source-of-truth)。（原典 NFR-3）

## 依存仕様

- Operator Design System（`operator-design-system`、#2356）：`op-status-strip` の design owner。本仕様はその extension としてセル追加を行った。
- 通知・エラーバス（`notification-error-bus`、#1924）：clipboard / open エラーの notification surface 提供元。
- インストーラーとアップデート（`installer-and-update`、#2041）：FR-065 の external open pattern (`open_path_with_os_default`) が実装リファレンス。
- Tray-only Browser Front Door（`tray-only-browser-front-door`、#2920）：WebView 廃止と tray 常駐化の owner。URL 導線の現行の置き場所（Settings page／tray menu）は本仕様の Amendment 群を通じて #2920 側の面へ移行した。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2785 から転記。文字 ID（FR-A〜FR-G／NFR／SC）を連番へ対応づけ、Amendment の新規要件 2 件へ FR-008・FR-009 を付番した。status strip の URL セルが Amendment 群で廃止・移行された現行状態を差異注記に記録した。
- v2 r1（2026-12-08、#8149）：原典（Issue #2785 の本文）と箇条単位で照合した。受け入れシナリオの要約になっていた AC-001〜AC-008 を原典のシナリオ全文へ、末尾の 1 文が落ちた翻訳になっていた FR-009 を原典の英文へ差し替え、原典の 2026-06-01 Amendment の 4 項目と 2026-06-09 Amendment の retired 維持の定めを FR-010〜FR-014 として原文のまま追加した。差し替え 9 件、追加 5 件。
- v3 r1（2026-12-25、#8149）：意味変更。下の帯をモック v4 の形とする裁定39（2026-12-13）に合わせ、下の帯へ URL とコピーを戻した（FR-015・AC-014）。逆を定めていた FR-010・FR-014 に置き換えを明記した。
- v4 r1（2026-12-26、#7007）：意味変更。URL を出す画面の幅を決め、コピーできない時の知らせ方を足した（FR-015・AC-014）。
- v4 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 4 件に、廃止または一部置き換えの印を付けた（AC-001、AC-003、AC-007、AC-010）。元の文面は変えていない。
