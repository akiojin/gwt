---
id: gwtd-envelope-structured-response
title: "gwtd envelope 応答に構造化 data と error_code 体系を導入する"
area: core
version: 4
revision: 1
status: current
depends_on: []
issues:
  - 7521
  - 9886
supersedes_issues:
  - 7521
---

## 目的と対象範囲

### 背景

gwtd 徹底監査（§4・§11 H-7/M-2）で、envelope 応答の機械可読性不足が確認された。

- 構造化 data を返すのは pr.checks と verify 系のみで、大半の operation は人間向けテキスト output のみ。pm.operation.execute では三重の JSON パースが必要になる。
- error_code は ISSUE_CACHE_CONFLICT の1種類のみで、それ以外の失敗は自由文字列のみ。構造化 refusal はガバナンス拒否の場合だけ。

## 対象外

対象外として明記された事項はない。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

（元の Issue 本文にシナリオ・振る舞いにあたる記述はない）

## 機能要件

- **FR-001**: 主要な読み取り operation（status/list/view 系）は構造化 `data` を返し、`output` は人間向け要約として併記する（交付形で実測された対象：`execution.status`／`pr.list`／`board.show`／`issue.view`／`pr.view`／`pr.current`）
- **FR-002**: 失敗応答に error_code の体系（カテゴリ＋詳細コード）を定義し、少なくとも主要な失敗（未発見／競合／権限／入力不正／内部状態）で付与する（交付形で実測・固定された例：未発見はカテゴリ `not_found`／詳細 `NOT_FOUND_ISSUE`、入力不正はカテゴリ `input`／詳細 `INPUT_INVALID_ENVELOPE`（exit 2。`operation` は FR-007）、stale queue はカテゴリ `conflict`／詳細 `CONFLICT_LOCAL_STATE`、GitHub 通信はカテゴリ `external`／詳細 `EXTERNAL_NETWORK`。体系は README.md／README.ja.md に記載する）
- **FR-003**: 入れ子応答（pm.operation.execute）の二重エンコードを解消するか、仕様として明記する（交付形：`data` に監査結果、`data.after` に内側 envelope、`data.after.data` に内側レポートを JSON object として返し、README.md／README.ja.md に仕様として明記する）
- **FR-004**: 既存の `output`／exit_code／固有 error_code／refusal 形式と PR view 診断は保持する（実装検証コメント 2026-11-17 の確定事項）
- **FR-005**: この端末の中だけの失敗（ファイル、設定、入力の読み取りなど）は、ネットワークや GitHub の失敗として返さない。文面にも `network error` と書かない
- **FR-006**: 答えを読むのがプロジェクトの常駐の PM のときは、`output` が `data` と同じ中身の JSON なら、`output` には「`data` を読む」とだけ書く。1 つの長い会話で読み続ける PM に、同じ中身を 2 回渡さないためとする。`data` は変えない。ほかの呼び手と、別の操作の中で動く操作には、今までどおり両方を返す（FR-004）
- **FR-007**: 操作の名前が一覧にある時は、解析に失敗した返事の `operation` と `error` にその名前を入れる。名前を読めない時と、一覧に無い名前の時だけ `operation` を `null` にする
- **FR-008**: 引数の形が違う時は、詳細コードを `INPUT_INVALID_PARAMS` とし、違っているキーの名前（入れ子の中なら場所も）と違い方を返す。知らないキーには受け付けるキーの一覧を、足りないキーには必須のキーか受け付けるキーの一覧を、型の違いには期待する型を付ける。決まった値から選ぶキーには、その値の一覧を付ける
- **FR-009**: 引数の形の誤りの返事には、呼び手が書いた値を入れない。呼び手が書いた知らないキーの名前は、引数名の形（小文字で始まる 40 字以内で、小文字と数字と `_` だけ、または英字だけ）で、秘密の形に当たらない時だけ入れる。当たる時は名前を伏せたと伝え、受け付けるキーの一覧は返す

（注記：FR-001〜FR-004 は転記時に受け入れ基準・配信検証結果・実装検証コメントの規範的内容から付番したもので、内容は変更していない。対応表は specs/MIGRATION.md を参照。）

## 受け入れ基準

- **AC-001**: 主要な読み取り operation（status/list/view 系）で構造化 data が返り、output は人間向け要約として併記される（検証方法：main 上の配布版 gwtd での実測。[main-verification]）
- **AC-002**: 失敗応答に error_code の体系（カテゴリ＋詳細）が定義され、少なくとも主要な失敗（未発見／競合／権限／入力不正／内部状態）で付与される（検証方法：main 上の実測とテストによる固定。[main-verification]）
- **AC-003**: pm.operation.execute のような入れ子応答の二重エンコードが解消されるか、仕様として明記される（検証方法：main 上のテストによる固定と README への明記。[main-verification]）
- **AC-004**: 手元のファイルが読めない失敗は、`external` 以外のカテゴリーで返り、文面に `network error` が無い（検証方法：自動テスト。FR-005）
- **AC-005**: 同じ読み取りの操作を、常駐の PM とほかの会話から送ると、`data` は同じで、PM への `output` だけが短い案内になる（検証方法：自動テスト。FR-006）
- **AC-006**: 自動で進める設定のプロジェクトでも、知らないキー、足りないキー、型の違いのそれぞれで、返事に操作の名前とキーの名前が入る（検証方法：自動テスト。FR-007・FR-008）
- **AC-007**: `workspace.update`、`pm.request_tasks.read`、`pm.request_tasks.apply`、`execution.status`、`scheduler.review_merged_evidence` の誤った形を、返事に書かれた事だけで正しい形に直せる（検証方法：自動テスト。FR-008）
- **AC-008**: 値と、秘密の形のキーの名前は、どの返事にも出ない（検証方法：自動テスト。FR-009）

## 非機能要件

なし

## 依存仕様

なし。GUI の状態変更と envelope operation の対応付けは gui-gwtd-operation-parity が関連として持つ。

## 変更履歴

- v1 r1（2026-12-04）：Issue #7521 から移行（初版）。転記時に受け入れ基準へ AC-001〜AC-003、機能要件へ FR-001〜FR-004 を付番（元は ID なし。元の受け入れ条件の [main-verification] 標記は検証方法の注記として保持）。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-25）：意味変更。手元だけの失敗をネットワークの失敗として返さないこと（FR-005・AC-004）を足した。
- v3 r1（2026-12-29）：意味変更。常駐の PM への答えに、同じ中身を 2 回入れないこと（FR-006・AC-005）を足した。課題の状態を読む答えは約 2 万 4 千字で、半分以上が同じ中身の繰り返しだった。
- v4 r1（2026-12-31）：意味変更。引数の形が違う時に、操作とキーの名前と違い方を返すこと（FR-007〜FR-009・AC-006〜AC-008）を足した。値を伏せるための固定文が、安全な説明まで消していた（Issue #9886）。
