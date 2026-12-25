---
id: terminal-input-freeze-fix
title: 数分の利用後にターミナルの文字入力・貼り付けが停止する不具合の修復
area: terminal
version: 3
revision: 1
status: current
depends_on: []
issues:
  - 6806
supersedes_issues:
  - 6806
---

# 数分の利用後にターミナルの文字入力・貼り付けが停止する不具合の修復

> 転記注記: 原典は Issue #6806 のコメント格納型 SPEC（spec=コメント ID 6709611649）。原典の FR-001〜FR-004 と AC-1〜AC-4 をそのまま対応づけた（原典のチェック欄は持ち越さない。原典では全件チェック済み）。状態注記: Issue は完了クローズ（PR #6850 で修復を配送し、post-merge review gap の後続修復を PR #6873 で配送）。既存の入力機能を回復する IMPLEMENTATION-GAP であり、新しい入力方式の追加ではない。

## 目的と対象範囲

ユーザーは 2026-11-06 に、起動を続けるとターミナルへ文字入力できなくなると報告し、「下手すると数分、貼り付けも止まる」と補足した。長時間だけの条件とは決めつけず、発生までの正確な時間、全 pane か一部か、接続状態との関係は未計測として実装者が再現を絞る。本仕様は、入力停止の最初の破綻点を特定し、接続中の書込み可能 pane で直接入力・IME 確定・paste が継続できることを定める。スクロール不具合 #6730 の未配信変更は履歴 snapshot/sequence が中心で onData／入力 ready gate／PTY 入力の修復証拠はないため、入力不能を #6730 で修復済みとはしない。

## 対象外

新規入力プロトコル、入力の永続化／自動再送、権限・owner fence の緩和、テスト assert／AC／検証 gate の弱化、Monitor／リリース機構の変更、#6730 の全 AC の肩代わり。原因不明を理由に全層を書き換えない。

## 用語

- **入力経路**: xterm onData、frontend ready／接続判定、WebSocket 送信、所有者／incarnation 照合、PTY への受理
- **入力停止**: 接続中の書込み可能 pane で直接入力と paste のどちらも PTY へ届かなくなる状態。表示／echo 停止との違いを計測する
- **正常対照**: 同じ build の短時間利用と別 pane。未計測の対照は未計測と記録する

## 振る舞い

通常のターミナル作業を数分以上継続し、出力が増えた後も文字入力・日本語 IME 確定・貼り付けを続けられる。

1. 接続中の書込み可能 pane で症状を再現した状態で ASCII 直接入力／IME 確定／paste を行うと、各入力が重複せず PTY で受理され応答を確認できる。
2. pane の表示・接続状態を必要な最小手順で切り替えた後に入力すると、stale な ready／handler／socket 状態に永久に取り残されない。
3. 接続が切れた状態で入力すると、#4941 の明示的な未送信・破棄契約を維持し、再接続時に自動再送しない。

後続修復（post-merge review gap、2026-11-08）: 新しい owner observation の後に古い最終 desktop ACK が到着しても、retained observation から busy hint を再評価し、eligible な held wake を処理する。owner／connection／close で in-flight／queued pane sends を各一回、物理配送不明と未送信を区別して結果通知し、遅延 ACK は結果を重複しない。

## 機能要件

- **FR-001**: 最短数分という報告を含む再現条件と入力停止の最初の破綻点を、正常対照と比較して特定する。ユーザーの長時間という初報だけから soak 限定にしない。
- **FR-002**: 再現した経路を最小変更で修復し、接続中の書込み可能 pane で直接入力・IME 確定・paste を継続して PTY へ各一回届ける。
- **FR-003**: #4941 の切断中入力の破棄／非自動再送、readonly preview、stale owner/incarnation 拒否を維持する。入力内容／実コマンド／秘密値を診断ログへ記録しない。
- **FR-004**: #6730 の履歴／スクロール検証と入力検証を区別し、共通原因が実証された場合だけ実装を共有する。既存の入力／IME／WebSocket／スクロール回帰検証を維持する。
- **FR-005**: 端末が自分で送る知らせ（ボタンを押さないマウスの通過、フォーカスの変化、問い合わせへの答え）は、エージェントへ届けるが、人の入力とは数えない。PM からの指示、担当の切り替え、上限後の再開を、この知らせで取り消さない。クリック、ホイール、貼り付けは、人の入力とする。
- **FR-006**: 終わったエージェントの画面では、エージェントが頼んでいたマウス、フォーカス、貼り付けの区切りの知らせを切る。残った知らせが来ても、入力の失敗として出さない。

## 受け入れ基準

- **AC-001**: 最短数分の報告を起点とする入力停止を再現または決定的な回帰検証で特定し、修復前 RED／修復後 GREEN と、同じ pane への ASCII 直接入力・日本語 IME 確定・paste が各一回 PTY で受理され応答した証拠を保存する（検証方法：実 PTY continuity の headed 検証。原典の実測は dark／light 各約 181 秒の観測で control 6 行・stream 12 行を各一回受理）。
- **AC-002**: 原因に関係する tab／resize／reconnect の最小遷移で入力が復帰・継続し、切断中入力の明示破棄／非自動再送、readonly preview、stale owner/incarnation 拒否の既存契約を保つ（検証方法：headed 検証の resize／reconnect assert と既存契約の回帰）。
- **AC-003**: 同じ修復 HEAD で既存入力／IME／WebSocket／スクロールの関連回帰検証と実機 headed 確認を通し、実測した継続時間／OS／正常対照、dark／light および console／page errors の結果と未計測範囲を明記する（検証方法：canonical verify.run と実 Chromium headed dark 12／light 12。未計測範囲として元 session の正確な trigger、provider TUI、他 OS、実測時間を超える継続、物理 OS IME／clipboard が原典に明記されている）。
- **AC-004**: 本 owner の spec／plan／tasks に再現・修復・検証結果を整合させ、入力修復・#6730 のスクロール修復・実行中 build への配信をそれぞれ区別して記録する（検証方法：spec／plan／tasks の readback と PR ハンドオフの記録）。
- **AC-005**: 修復前に破綻点を示す再現または決定的な回帰検証を残し、同じ条件・修復HEADで直接入力/IME/pasteの受理と応答がGREENになる。実際の観測時間、OS、pane、接続状態、buildを記録し、未計測の長時間・OS条件を合格扱いしない。実機headedで修復条件を確認し、dark/lightの画面・console/page errorsを確認する（検証方法：原典の成功基準。元は ID なし、転記時に付番）。
- **AC-006**: 入力の途中の窓の上をマウスが通っても、書きかけの文は残り、人が入力した印は進まない。クリックでは進む。（検証方法：自動テスト。FR-005）
- **AC-007**: 終わったエージェントの窓の上をマウスが通っても、誤りの表示が出ない。文字を打つと、届かないことが分かる。（検証方法：自動テスト。FR-006）

## 非機能要件

なし。

## 依存仕様

なし（reference-only: CLOSED の SPEC-1919（既存ターミナル契約）、SPEC-2008（runtime）、Issue #6730（スクロール）、Issue #4941（切断中入力の非自動再送）、Issue #1323（旧 macOS ready/focus 競合）、Issue #1604（矢印入力）。同一原因が確定していないため bundle／blocker は付けない）。

## 設計

- 主な観測候補: `crates/gwt/src/web/app.js` の onData／disableStdin／socket 送信、`web/terminal-viewport-reflow.js` の ready、`app_runtime/pty_io.rs` の terminal_input_events／owner 照合。
- 後続修復の採用案: 保護 hint の強制 false や stale ACK への追従は権限事実を壊すため採らず、retained 最新 observation と lane 状態から hint を再計算する。SendInput は in-flight reply target のみ保持し共通 discard／close 経路で通知する。

## 変更履歴

- v1 r1（2026-12-04）: 初版。Issue #6806（コメント格納型 SPEC）から転記。原典 FR-001〜FR-004 と AC-1〜AC-4 をそのまま対応づけた。
- v2 r1（2026-12-08、#8149）：原典（Issue #6806 のコメント 6709611649）と箇条単位で照合し、仕様に無かった成功基準 1 件を AC-005 として原文で足した。差し替え 0 件。
- v3 r1（2026-12-25）：意味変更。端末が自分で送る知らせを人の入力と数えない決まり（FR-005、AC-006）と、終わったエージェントの画面の扱い（FR-006、AC-007）を足した。
