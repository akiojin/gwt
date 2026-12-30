---
id: error-report-dialog-foreground
title: エラーリポートウィンドウを一番手前に表示する
area: gui
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 1256
supersedes_issues:
  - 1256
---

# エラーリポートウィンドウを一番手前に表示する

> 転記注記: 出典は Issue #1256（bug ラベル付きの不具合報告で、本文に Spec 節（User Scenario／Acceptance Criteria／Functional Requirements／Success Criteria）を持つ本文格納型）。原典の FR-001・FR-002 は ID を保持し、原典の Acceptance Criteria 3 件を AC-001〜AC-003 へ、Success Criteria のうち重複しない回帰条件を AC-004 へ対応づけた（原典のチェック欄は持ち越さない）。状態注記: Issue は完了クローズ（2026-03-03）。PR #1290（z-index レイヤリングによるモーダルスタック修正）に加えて OS レベルのフォーカス修正が PR #1422 で実装されたことがコメント（ID 7tyxxC）に記録されている。旧 specs/ に同番号のディレクトリ（SPEC-1256）が存在したが、欠番として扱うのは旧 specs/ 側のみで、転記対象は本 Issue 側とする（D の読み替え、2026-12-04 設計者合意）。
>
> 差異注記: 原典の実装面は Tauri＋Svelte 時代の `App.svelte` の `showReportDialog()` であり、現行の GUI アーキテクチャ（wry + tao + WebView）とは異なる。振る舞いの契約（レポートダイアログ表示時にアプリケーションウィンドウを OS 上で最前面にする）は原文どおり転記し、実装面の対応は現行コード側の照合（段0）で確認する。

## 目的と対象範囲

エラーリポートダイアログが表示されても、アプリケーションウィンドウが他のウィンドウの後ろに隠れていることがあり、ユーザーがダイアログに気づけない。本仕様は、エラーリポートダイアログを表示する際にアプリケーションウィンドウを OS 上で最前面に持ってくることを定める。

## 対象外

- ダイアログ自体の表示内容・モーダルオーバーレイの挙動の変更（既存の z-index: 3000 のモーダル表示は維持する）
- エラーリポートの起票経路そのもの（本仕様は表示時のフォーカスのみを扱う）

## 用語

- **エラーリポートダイアログ**: エラートーストの「Report」ボタン、またはメニュー「Report Issue」から表示される、問題報告のためのダイアログ（原典では `showReportDialog()` が表示を担う）
- **最前面化**: OS レベルでアプリケーションウィンドウへフォーカスを移し、他のアプリケーションのウィンドウより前に表示すること

## 振る舞い

1. ユーザーが gwt アプリを使用中にエラーが発生する。
2. エラートーストの「Report」ボタンを押す、またはメニューから「Report Issue」を選択する。
3. アプリケーションウィンドウが OS 上で最前面に表示され、エラーリポートダイアログが即座に見える。

## 機能要件

- **FR-001**: `showReportDialog()` が呼ばれた時、`getCurrentWindow().setFocus()` でウィンドウを最前面に移動する（原典 FR-001）。（廃止済み、2026-12-25 に明記：gwt は OS の窓を持たず、画面をブラウザーに出す（specs/core/tray-only-browser-front-door.md）。最前面に出す Tauri の窓が無い。削除せず明記して残す）
- **FR-002**: Tauri ランタイム外（テスト環境等）では `setFocus()` 失敗を無視する（既存パターン踏襲: App.svelte:1334。原典 FR-002）。（廃止済み、2026-12-25 に明記：gwt は OS の窓を持たず、画面をブラウザーに出す（specs/core/tray-only-browser-front-door.md）。最前面に出す Tauri の窓が無い。削除せず明記して残す）

## 受け入れ基準

- **AC-001**: `showReportDialog()` 呼び出し時に、Tauri ウィンドウが OS 上で最前面にフォーカスされる（検証方法：原典の受け入れ条件。原典 AC 1 件目）（廃止済み、2026-12-25 に明記：gwt は OS の窓を持たず、画面をブラウザーに出す（specs/core/tray-only-browser-front-door.md）。最前面に出す Tauri の窓が無い。削除せず明記して残す）
- **AC-002**: Windows / macOS / Linux いずれでも動作する（Tauri `setFocus()` API は全プラットフォーム対応。検証方法：原典の受け入れ条件。原典 AC 2 件目）（廃止済み、2026-12-25 に明記：gwt は OS の窓を持たず、画面をブラウザーに出す（specs/core/tray-only-browser-front-door.md）。最前面に出す Tauri の窓が無い。削除せず明記して残す）
- **AC-003**: 既存のダイアログ表示動作（モーダルオーバーレイ、z-index: 3000）に影響しない（検証方法：原典の受け入れ条件。原典 AC 3 件目）
- **AC-004**: 既存テストが全て通り、lint / 型チェックにエラーがない（検証方法：原典の成功基準 SC-002・SC-003 相当。原典 SC-001 は AC-001 と同内容のため統合した）

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

なし。

## 設計

- 原典 Plan: `gwt-gui/src/App.svelte` の `showReportDialog()` に `getCurrentWindow().setFocus()` を追加し、Tauri ランタイム外での失敗は try-catch で無視する（既存パターン踏襲）。
- 実装経緯: PR #1290（モーダルスタックの z-index レイヤリング修正）でダイアログ内部の重なりを直し、PR #1422 で OS レベルのウィンドウフォーカスを追加した（Issue コメント ID 7tyxxC）。

## 変更履歴

- v1 r1（2026-12-04）: 初版。Issue #1256 から転記。原典 FR-001・FR-002 を保持し、Acceptance Criteria を AC-001〜AC-003、Success Criteria の回帰条件を AC-004 へ対応づけた（#8148 第15弾、B 区分の開始）。
- v2 r1（2026-12-25、#1256）：意味変更。前提だった Tauri の窓が無くなったことを、FR-001・FR-002・AC-001・AC-002 に明記した。元の文面は変えていない。
