# specs/ — 仕様の正本

このディレクトリが gwt の仕様の正本である。Issue は議論・変更要求・バグ・タスクの場であり、仕様そのものはここに置く。

運用の詳細は `core/spec-management.md`（仕様管理の仕様）が正であり、この README は案内にすぎない。

## 置き方

- 1仕様1ファイル：`specs/<領域>/<仕様ID>.json`（FR-055）。ファイル名は仕様 ID そのもの。今は Markdown（`.md`）で、この後の PR でまとめて移す。それまでは Markdown のまま直す。
- JSON は手で書かず、gwtd の `spec.read`、`spec.find`、`spec.edit`、`spec.new` で読み書きし、取り込みのぶつかりは `spec.merge` で合わせる（FR-061〜FR-063）。
- JSON の形は `spec.schema.json` のとおり。手で崩れた時は `node scripts/format-specs.mjs` で整える（FR-056）。
- 版が上がってもファイルは同じ。版はファイル内の版番号と git 履歴で管理する。
- 仕様 ID は全リポで一意で、版をまたいで不変。一度使った ID は再利用しない。
- 各ファイルは YAML フロントマター（id／title／area／version／revision／status／depends_on／issues）を持ち、本文は固定見出し（目的と対象範囲／対象外／用語／振る舞い／機能要件／受け入れ基準／非機能要件／依存仕様／変更履歴）で書く。
- `registry.yaml` はフロントマターから生成する派生物で、手で編集しない。PR にも含めない。
- 基準とコードの紐づけは、仕様の隣の `<仕様ID>.bind.yaml` に置く（FR-021〜FR-031）。紐づけだけの変更では版も改訂番号も上げない。検査は `node scripts/spec-bindings.mjs check`、ファイルからの逆引きは `node scripts/spec-bindings.mjs lookup <パス>`、registry の生成は `node scripts/spec-bindings.mjs registry --out specs/registry.yaml`。変更が触れる仕様・基準の警告（必須化しない）は `node scripts/spec-bindings.mjs impact --base <rev>`（FR-032〜FR-035）。
- 担当の仕様の決め方（`spec.decide`）と、決める前に知らせるか止めるかは、`rules.json` で選ぶ（FR-048〜FR-051）。
- コードの注釈に `<仕様ID> <基準ID>` と書くと、それも紐づけになる（FR-043）。仕様からコードと試験、ファイルから仕様を引くのは `cargo run -p gwt-spec-links -- of <仕様ID またはパス>`、近い仕様を探すのは `cargo run -p gwt-spec-links -- similar <ファイル>`。

## 変更の流れ

- 仕様の変更はすべて PR 経由。main への直接 push は禁止。
- 版（version）は意味のある変更で +1。誤字・表現のみの修正では版を上げず、改訂番号（revision）を +1 する。
- 番号の付いた行は消さない。廃止は「廃止済み」と書いて残し、番号を捨てる時も `- **FR-012**: 欠番（理由）` を残す（FR-054）。push の前に `node scripts/validate-specs.mjs --base origin/develop` で、番号の消失・重なり・置き場所と、版の上げ忘れを確かめる（FR-053）。先に取り込み先を取り込んでおく。取り込みを戻す PR も同じ検査を受ける（FR-054）。
- 確定は PR のマージ。着地の条件などの開発運用のルールは、義務を [AGENTS.md](../AGENTS.md)、仕組みと解説を [docs/agent-operations.md](../docs/agent-operations.md) に置く。ここには書かない。
- 仕様 PR がマージされたら、変わった基準 ID（FR／AC／NF）を PM が実装 Issue へ分解する（各基準 ID はちょうど1つの実装 Issue に属する）。作業単位は Issue のままで、SPEC は作業単位にしない。
- 製品のコードを変える PR は、仕様も変えるか、本文に `Spec: specs/<領域>/<仕様ID>.md <基準ID>`（今の仕様に合わせる変更）か `Spec unchanged: <理由>`（動きが変わらない変更）を1行書く（FR-044）。

## 実装時の読み方（ピン留め）

- 実装タスクは対象仕様を「仕様 ID と版＋specs/ のコミット SHA」でピン留めし、ピンの SHA 時点のファイルを読む（worktree 内の specs/ はブランチ時点の内容であり、現在の仕様とは限らない）。

## 移行

- Issue 方式からの移行状況は `MIGRATION.md` で管理する（移行完了時に削除する一時ファイル）。
