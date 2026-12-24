---
id: settings-and-profiles
title: 設定とプロファイル — 一般設定・環境プロファイル・AI プロバイダ設定
area: core
version: 7
revision: 1
status: current
depends_on: []
issues:
  - 1933
supersedes_issues:
  - 1933
---

# 設定とプロファイル — 一般設定・環境プロファイル・AI プロバイダ設定

> 転記注記：出典は Issue #1933 の本文に格納された SPEC 本体（`artifact:spec`、gwt-spec id=CONFIG）。本仕様は #1925（SPEC-7）の CONFIG 部分を分割したものである（Voice 設定は別 VOICE SPEC へ）。原典の SC-001〜SC-005 は AC-001〜AC-005 へ、NFR-001〜NFR-006 は NF-001〜NF-006 へ対応づけた。FR-001〜FR-010 は原典の ID を保持した。原典の tasks 節は転記対象外とした（実装済みスコープと関連実装の一覧は原典 Issue に残る）。

## 目的と対象範囲

gwt は 6 つのカテゴリ（General、Worktree、Agent、CustomAgents、Environment、AISettings）からなる包括的な設定画面と、プロファイルベースの環境管理を備えている。本仕様は設定ドメインのうち、一般設定・環境プロファイル・AI プロバイダ設定の部分を定義するものである。config schema、validation、persistence、active profile semantics、effective environment resolution の owner は本仕様である。

移行注記（2026-04-15）：#2010 が production frontend における Settings／Profile window surface の owner になる。TUI の category navigation や画面構成は legacy surface detail であり、product frontend requirement ではない。

## 対象外

- Voice 設定（#1925 から分割された別 VOICE SPEC の範囲）。
- 2026-05-07 の System Settings フェーズでは、AI 生成テキスト（branch suggest／issue classify など）と UI 文言（NF-004）は対象外であり、対象は narrative 出力のみ。
- UI の表示言語の切り替え設定は置かない（#7007 項目206の表示言語の部分は、変換計画の別表 D2 として落とした。製品 UI の文言は英語のみとする 2026-12-04 のオーナー決定による。本仕様の Language select（FR-007〜FR-010）は narrative 出力の言語選択であり、UI の表示言語の切り替えではない）。

## 用語

- **effective environment**：現在の OS 環境変数を基底に、`disabled_env` を除外し、profile の `env_vars` を上書きして算出される、セッション起動時の実効環境。
- **narrative 出力**：Workspace summary／Board 投稿など、エージェントが書く要約・投稿テキスト（2026-05-07 フェーズの言語選択の対象）。

## 振る舞い

### US-1: 一般設定の構成（P0）— 実装済み

開発者として、gwt が自分の好みに従って動作するように、アプリケーションの一般設定を構成したい。

1. 設定画面を開いている状態で General カテゴリへ遷移すると、テーマ、デフォルトシェル、起動時挙動の設定可能な選択肢が表示される。
2. 一般設定の項目を変更した状態で保存して gwt を再起動すると、その設定はセッションをまたいで保持される。
3. 設定に無効な値を入力した状態で保存しようとすると、インラインで検証エラーが表示される。

### US-2: 環境プロファイルの管理（P0）— 実装済み

開発者として、プロジェクトごとに異なる環境変数のセットを切り替えられるように、環境プロファイルを管理したい。

1. Environment 設定を開いている状態で新しいプロファイルを作成すると、環境変数のキーと値のペアを定義できる。
2. 複数のプロファイルが存在する状態でいずれかのプロファイルを選択すると、関連付けられた環境変数が新しいエージェントセッションに適用される。
3. 既存のプロファイルを編集した状態で変更を保存すると、更新後の変数が以降のセッションで有効になる。
4. プロファイルを削除した状態で削除を確定すると、そのプロファイルとその変数が恒久的に削除される。
5. Profiles editor で選択中プロファイルの `env_vars` または `disabled_env` を追加・編集・削除すると、その変更は `config.toml` の正本へ即時永続化され、同じ画面の detail/editor と merged preview に即座に反映される。
6. 選択中プロファイルに対して effective environment preview を開いている状態で、OS 環境変数が存在し、profile に `disabled_env` と `env_vars` が設定されている場合、preview は `OS env - disabled_env + env_vars` の結果を read-only で表示する。
7. active な非 `default` profile を削除した状態で削除を確定すると、runtime と UI の active profile はその場で `default` に切り替わり、新しい shell／agent session も `default` を使用する。
8. custom profile が 1 件も存在しない状態、または設定ロード時に `default` profile が欠けている状態で Profiles editor を開くと、`default` profile が補完表示され、削除操作は拒否される。

### US-3: AI プロバイダ設定の構成（P0）— 実装済み

開発者として、gwt が自分の好みの AI サービスに接続するように、AI プロバイダ設定を構成したい。

1. AISettings カテゴリを開いている状態で API キーとモデルを設定すると、エージェントセッションが指定したプロバイダを使用する。
2. AI プロバイダを変更した状態で新しいエージェントセッションを開始すると、再起動なしで新しいプロバイダが使用される。
3. 無効な API キーが指定されている状態で接続テストを実行すると、認証失敗を示す明確なエラーメッセージが表示される。

### US-4: System Settings での narrative 出力言語の選択（P1、2026-05-07 追加）

operator として、Settings ウィンドウから narrative 出力（Workspace summary／Board 投稿）の言語を選択し、エージェントが私の希望言語で要約・投稿を書くようにしたい。背景：GUI Settings ウィンドウは当時 Custom Agents の一覧のみを表示しており、TUI 時代の 6 カテゴリは未移植だった。同時に `AISettings` は `language: Option<String>`（en/ja/auto）と `normalized_language()` を所持しているが、コードのどこからも参照されておらず dead field のまま放置されていた。本フェーズにより SPEC の状態は CLOSED → OPEN（phase: implementation）に再オープンされた。

1. GUI Settings ウィンドウを開いている状態で System タブに切替えると、Language select（Auto／English／日本語）が表示される。
2. Language を「日本語」に変更して保存した状態で新しいエージェントセッションを開始すると、SessionStart hook の Board Reminder injection の末尾に `Use language: ja for narrative outputs (Board posts and Workspace summaries; gwtd flags / examples stay English).` が含まれる。
3. Language が「Auto」かつ OS locale が `ja_JP` の状態で新しいエージェントセッションを開始すると、reminder の言語誘導は `ja` として解決される。
4. Language が「Auto」かつ OS locale が検出不能（`C`／`POSIX`／未設定）の状態で新しいエージェントセッションを開始すると、reminder の言語誘導は `en` にフォールバックされる。
5. Language を変更した状態で `~/.gwt/config.toml` を確認すると、`[ai]` セクションの `language` フィールドが `auto`／`en`／`ja` のいずれかに更新されている。
6. 既存ユーザーが本機能リリース前から `[ai].language = "en"` を持っている状態で gwt をアップデートすると、`language` フィールドは保持され、`auto` への自動移行は発生しない。

留意事項（原典）：本フェーズは GUI のタブ構造を初めて導入する。SPEC-2356（Operator Design System）の Settings ウィンドウ Project Bar／Drawer 設計と整合させる cross-reference を維持する。Board Reminder の言語誘導追加は SPEC-1974（Coordination ドメイン）の Board reminder スコープに踏み込むため、cross-reference コメントを #1974 に追加する。将来「ワークスペース個別 override」や「UI 文言全体の i18n」を検討する場合は、本フェーズの `AISettings::effective_language()` を拡張ポイントとして再利用する。2026-05-07 の follow-up として、Board reminder の full／short／stop／session headers を `ja`／`en` で切り替える対応（T-LANG-011〜015）が完了している。

### エッジケース（原典の記録）

- 環境プロファイル名に特殊文字が含まれる、または空である。
- config.toml が破損している、もしくは TOML 構文として無効である。
- `disabled_env` に同じキーが複数回追加される、あるいは存在しない OS 環境変数を指定する。
- `default` profile だけが存在する状態で delete が要求される。
- active profile 名が存在しない profile を指している、または profile 一覧が空でロードされる。

## 機能要件

- **FR-001**: テーマ、デフォルトシェル、起動時挙動の選択肢を持つ General 設定カテゴリ。
- **FR-002**: デフォルトの worktree ルートおよび命名規則を持つ Worktree 設定カテゴリ。
- **FR-003**: デフォルトエージェント種別、タイムアウト、リトライ設定を持つ Agent 設定カテゴリ。
- **FR-004**: ユーザー定義のエージェントコマンドテンプレートを持つ CustomAgents 設定カテゴリ。（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-005**: Environment 設定カテゴリは profile metadata（`name`、`description`）の CRUD に加えて、`env_vars` の key/value CRUD、`disabled_env` の CRUD、および selected profile の read-only merged preview を提供しなければならない。各操作は `config.toml` の正本へ immediate persist される。
- **FR-005a**: merged preview は現在の OS 環境変数を基底にし、`disabled_env` を除外し、`env_vars` を上書きして算出しなければならない。
- **FR-005b**: `default` profile は恒久 profile として常に存在しなければならない。設定ロード時に欠けている場合は補完され、rename／delete は拒否される。
- **FR-005c**: active な非 `default` profile を削除した場合、同一操作の中で active profile は `default` へ切り替わらなければならない。
- **FR-005d**: 新しい shell session と agent session は、解決済み active profile の `env_vars`／`disabled_env` を反映した effective environment で起動されなければならない。
- **FR-006**: プロバイダ、モデル、API キー、エンドポイントの設定を持つ AISettings カテゴリ。
- **FR-007**: System Settings カテゴリ（GUI 化）— GUI Settings ウィンドウに System タブを追加し、その内部に Language select（Auto／English／日本語）を提供する。Custom Agents タブと並列のタブ構造を持つ。（2026-05-07 追加）（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-008**: `AISettings` の `default_language()` を `Some("en")` から `Some("auto")` に変更する。（2026-05-07 追加）
- **FR-009**: `AISettings` に `effective_language(&self) -> &'static str` を追加し、`auto` を OS locale に応じて `"ja"` または `"en"` に解決する。検出失敗時は `"en"` にフォールバックする。`"ja"`／`"en"` の明示値はそのまま返す。未知文字列は `"en"` として扱う。（2026-05-07 追加）
- **FR-010**: Board Reminder hook (`crates/gwt/src/cli/hook/board_reminder/`) は `AISettings::effective_language()` を読み、reminder body の末尾に 1 行 `Use language: <ja|en> for narrative outputs (Board posts and Workspace summaries; gwtd flags / examples stay English).` を追加する。reminder のその他のテンプレート文言は英語のまま維持する。（2026-05-07 追加）

### #7007 設計項目からの統合（2026-12-05、バッチ B14）

\#7007 の設定まわりの項目（57・122・125・196・207）と、項目140の是正単位 (i)（設定画面の節の改名・構成の是正）を統合する。項目57は項目142・145・146で一部置き換えられた形で取り込む（主要な切替の顔ぶれは自律駆動側の確定に従う。補充の上限（Refill limit）は項目146で廃止され、同時実行数の上限の置き場は項目207が端末全体分を持つ）。項目196は、本仕様の FR-005（プロファイル編集の immediate persist）と profile-window の FR-012（Save Now を出さない）を、全設定画面への一般化として確定するもの。

- **FR-011**: Issue Monitor（自律駆動）の設定は、主要な切替だけをプロジェクト設定の「自律駆動」の節に置き、細かい調整値（試行上限、スタック判定の無進捗時間、ハートビート間隔、PR マージ監視の上限、Fix ループの上限、リトライのバックオフ、レビューのモデル、ポーリング間隔、クレームのハートビート間隔／TTL、起動を止める使用率の閾値など）はプロジェクト設定から入る「詳細設定」の画面に分けて、通常の設定画面には並べない。主要な切替の顔ぶれは自律駆動側の確定（項目142・145・146）に従い、状態の表示はプロジェクト一覧の開始・停止（自律駆動の状態）と一致させる（#7007 項目57。項目142・145・146で置き換えられた形）
- **FR-012**: 設定のトグル行は、ラベルだけでは効果が分からないものに、短い1行の説明（オンにすると何が起きるか）を常時出す。設定画面では「意味が読めること」を優先し、項目110の「補足はホバーへ寄せる」の例外とする。「静かな時間」はトグルだけにせず、時刻の範囲（開始〜終了）をその場で見せて変更できる形にする（#7007 項目122）
- **FR-013**: 設定のグループ分けは対象ごととし、各対象の設定は1か所に置く。アプリ設定の「あなたの PM」タブには PM の振る舞いの設定だけを置き、「アプリの更新 — gwt 本体」と「性能とシステム — この端末」は別のタブ「アプリと端末」に置く。アプリ設定に「プロジェクト」タブ（プロジェクトの一覧とページへのリンク集）は置かず、プロジェクトの設定はプロジェクトページ側に一本化する。「掲示板の共有 — この端末」は端末全体の設定として「アプリと端末」側に置く（#7007 項目125）
- **FR-014**: 設定の保存は全て自動保存に統一し、保存ボタン（とキャンセルボタン）は置かない。エージェント設定・実行環境の編集・起動候補・接続の設定など、設定を扱う画面は変更が即時に反映される形にする（#7007 項目196）
- **FR-015**: 同時実行数の上限は、プロジェクトごとの値に加えて端末全体の上限を持つ。プロジェクト別の上限は端末全体の上限の内訳として扱い、合計が端末全体の上限を超えて同時に動くことはない。起動を止める使用率の閾値も端末全体を正とする。端末全体の上限の置き場はアプリ設定の性能の節とする（#7007 項目207。項目146の補足。issue-monitor-autonomous-mode の端末全体の上限（FR-3620 系列）および項目146の統合分（同仕様 FR-091・FR-092）と相互参照）
- **FR-016**: 設定画面の節の名称と構成を是正する。「実行ポリシー」の節は「再起動後の継続」に改名する。アプリ設定の「端末の環境変数」行の説明文は「定義は環境変数の画面で」とする。プロジェクト設定の「アプリ設定で開く」導線の指定はアプリ設定（端末側）へ直す。プロジェクト設定に共通する節（再起動後の継続・掲示板の共有）は構成を揃える（#7007 項目140の是正単位 (i)）

### #7007 設計項目からの統合（2026-12-05、バッチ B29）

\#7007 の項目206（アプリ設定の項目群）を統合する。項目206が挙げる設定のうち、表示言語の切り替えは変換計画の別表 D2 として落とす（製品 UI の文言は英語のみとする 2026-12-04 のオーナー決定に基づく意味変更）。本仕様の既存の Language select（FR-007〜FR-010、US-4）は narrative 出力（Board 投稿・Workspace summary）の言語選択であり、UI の表示言語の切り替えとは別物で、D2 の対象ではない。「更新を夜間に寄せる」の時間帯の定義は、項目251(4) の申し送りを本バッチで取り込み FR-020 で固定する。

- **FR-017**: アプリ設定（端末側）に、ライト／ダークのテーマ切り替えを置く（#7007 項目206）
- **FR-018**: アプリ設定（端末側）に、OS の通知と音の設定を置く（#7007 項目206）
- **FR-019**: アプリ設定（端末側）に、不具合の報告（フィードバックの送信）の入口を置く（#7007 項目206）
- **FR-020**: アプリ設定（端末側）に、更新を夜間に寄せる設定を置く。「夜間」の時間帯は 23:00〜6:00 と定義する（#7007 項目206。時間帯の定義は項目251(4) の申し送りを消化）

### 全体のモックに合わせた設定画面（2026-12-25）

オーナーが 2026-12-25 に「この形で作る」とした全体のモックに、アプリ設定の画面を合わせる。FR-007（System タブに Language select を置く）と FR-013（「あなたの PM」「アプリと端末」の2つに分ける）のうち、置き場の部分をここで置き換える。各設定の意味、保存先、既定値は変えない。画面の文言は英語のみ（NF-004）。

- **FR-021**: 端末全体の設定は、上に横並びのタブで分ける。順番と名前は General／PM／Work／Environment variables／Board／Measurement／System とし、設定を開いた直後は General を出す。エージェントとツール（Supported Agents、Custom Agents、Agent Backends、Usage & Limits）とプロジェクトの設定（Issues execution settings、Hook Center）は、専用の画面ができるまで、見出しで分けた同じ並びから開けるままにする。前からあるリンクの行き先（節の名前）は、そのまま使える。
- **FR-022**: 設定は1項目を1行とし、左に名前と短い説明、右に操作を置く。同じ対象の行は1つの枠にまとめる。オン／オフはスイッチで出す。狭い幅では、説明と操作を縦に積み、横にはあふれさせない。押せない操作には、理由をその行に書く。
- **FR-023**: General には、配色（Auto／Light／Dark）、narrative 出力の言語（FR-007〜FR-010）、端末で使うシェル（FR-024）、設定の保存先（FR-025）、gwt の更新（自動で当てる切り替え、今すぐ確かめる操作、待っている理由、前回の結果と失敗の記録）、キーボードの操作の一覧、最初の設定の見直しを置く。配色はヘッダーの切り替えと同じ値を使い、どちらで変えても両方に出る。
- **FR-024**: 端末で使うシェルは、Automatic（ログインシェル。無ければ端末にあるもの）か、この端末に入っているシェルから選ぶ。保存先は `[terminal].shell`。値は gwt が示した候補の中だけを受け付け、それ以外は保存せずに理由を返す。次に開く端末から効き、動いている端末とエージェントの起動には影響しない。保存したシェルが後で無くなった時は、Automatic と同じ動きをし、見つからないことを画面に出す。
- **FR-025**: 設定の保存先は、読み取りだけで出す。ホームの部分は `~` に縮める。画面から移す操作は置かない。
- **FR-026**: System には、メニューバー（トレイ）でできることの説明、ログイン時の起動（登録の状態、失敗の理由、もう一度試す操作）、ログを開く操作を置く。答え待ちの件数をトレイのアイコンに重ねる表示は、まだ作っていないので、切り替えを出さない。スマホの接続は specs/gui/mobile-remote-access.md が持つ。
- **FR-027**: Measurement には、常時計測の切り替えと保持期間を置く（specs/core/always-on-performance-measurement.md FR-023）。計測を止めている間は、保持期間を変えられない理由を出す。1日のトークン予算は、数える仕組みがまだ無いので出さない。
- **FR-028**: Work には、同時に進める数の上限、エージェントのプロセスの分離と資源の上限、gwt が入れたフックの信頼、Monitor の出力の行数を置く。PM には、PM の実行環境とエージェントの名簿への入口を、Board には掲示板の置き場とサインインを置く。

## 受け入れ基準

- **AC-001**: 既存の 6 つの設定カテゴリが引き続き正しく機能する。（検証方法：動作確認。原典 SC-001）
- **AC-002**: Profiles editor 上で profile／env var／disabled env を編集すると `config.toml` に即時反映され、merged preview と新規 session 起動環境が一致する。（検証方法：動作確認。原典 SC-002）
- **AC-003**: System タブで Language を「日本語」に切替えた後、新規エージェントセッションを起動すると、Board Reminder の `additionalContext` に `Use language: ja` 行が含まれることを E2E で確認できる。（検証方法：E2E 確認。原典 SC-003）
- **AC-004**: `AISettings::effective_language()` の単体テストが、`auto` + `LANG=ja_JP.UTF-8` → `ja`、`auto` + `LANG=C` → `en`、明示 `ja` → `ja`、明示 `en` → `en`、未知値 → `en` の各ケースで GREEN になる。（検証方法：テスト実行。原典 SC-004）
- **AC-005**: 既存ユーザーの `~/.gwt/config.toml` で `[ai].language = "en"` が設定されている場合、本フェーズのアップデートで値は保持され、agent narrative 言語の振る舞いは変わらない（後方互換）。（検証方法：動作確認。原典 SC-005）

### #7007 設計項目からの統合（2026-12-05、バッチ B14）

- **AC-006**: プロジェクト設定に「自律駆動」の節があり主要な切替だけが並び、細かい調整値は「詳細設定」の画面に分かれていて、状態の表示がプロジェクト一覧の開始・停止と一致する。（検証方法：プロジェクト設定とプロジェクト一覧の表示確認）（#7007 項目57）
- **AC-007**: 設定のトグル行に意味の説明が常時表示され、「静かな時間」は時刻の範囲がその場で見えて変更できる。（検証方法：設定画面の表示確認）（#7007 項目122）
- **AC-008**: アプリ設定の「あなたの PM」タブには PM の振る舞いの設定だけがあり、「アプリの更新」「性能とシステム」「掲示板の共有」は「アプリと端末」タブにあり、アプリ設定に「プロジェクト」タブが無い。（検証方法：アプリ設定の表示確認）（#7007 項目125）
- **AC-009**: 設定を扱う画面に保存ボタンとキャンセルボタンが無く、変更がその場で自動保存され即時に反映される。（検証方法：設定画面の表示と変更の反映確認）（#7007 項目196）
- **AC-010**: アプリ設定の性能の節に端末全体の同時実行数の上限があり、プロジェクト別の上限がその内訳として扱われ、合計が端末全体の上限を超えて同時に動かない。（検証方法：アプリ設定とプロジェクト設定の表示確認）（#7007 項目207）
- **AC-011**: 設定画面の節が「再起動後の継続」の名称で揃い、アプリ設定の「端末の環境変数」行の説明文が「定義は環境変数の画面で」となり、プロジェクト設定の「アプリ設定で開く」導線がアプリ設定（端末側）を指す。（検証方法：設定画面の表示確認）（#7007 項目140の是正単位 (i)）

### #7007 設計項目からの統合（2026-12-05、バッチ B29）

- **AC-012**: アプリ設定（端末側）にテーマ（ライト／ダーク）の切り替え、OS の通知と音の設定、不具合の報告の入口、更新を夜間に寄せる設定があり、UI の表示言語の切り替え設定が無い。（検証方法：アプリ設定の表示確認）（#7007 項目206、別表 D2）
- **AC-013**: 「更新を夜間に寄せる」を有効にすると、更新が 23:00〜6:00 の時間帯に寄せられる。（検証方法：設定画面の表示確認と更新のスケジュール確認）（#7007 項目206・251(4)）

### 全体のモックに合わせた設定画面（2026-12-25）

- **AC-014**: 設定を開くと General が選ばれ、FR-021 の順でタブが並ぶ。前からある設定の項目が、どれかのタブに1か所だけある。（検証方法：frontend の契約テストとブラウザのテスト）
- **AC-015**: 幅 1440、1024、390、360 で、General／Environment variables／Measurement／System が横にあふれず、Light と Dark の両方で読める。（検証方法：各幅の画像）
- **AC-016**: シェルを選ぶと `[terminal].shell` に保存され、次に開く端末がそのシェルで始まる。候補に無い値は保存されない。無くなったシェルを保存していても端末が開く。（検証方法：Rust のテスト）
- **AC-017**: ヘッダーで配色を変えると設定の配色にも出て、逆も同じ。（検証方法：frontend のテスト）

## 非機能要件

- **NF-001**: 設定画面はカテゴリ切り替え時に 1 フレーム以内（16ms 未満）でレンダリングされる。（測定条件：描画時間計測。原典 NFR-001）
- **NF-002**: 設定ファイルの読み書き操作は 50ms 以内に完了する。（測定条件：処理時間計測。原典 NFR-002）
- **NF-003**: 設定変更は（技術的に可能な限り）アプリケーション再起動なしで反映される。（測定条件：動作確認。原典 NFR-003）
- **NF-004**: 設定 UI の文言はすべて英語のみとする。（測定条件：文言確認。原典 NFR-004）
- **NF-005**: 既存 NF-004（設定 UI の文言は英語のみ）は維持する。System タブの Language select において、選択肢ラベル「日本語」のみは唯一の例外として日本語表記を許容する（Auto／English も併記）。（測定条件：文言確認。原典 NFR-005）
- **NF-006**: `AISettings::effective_language()` は副作用を持たず、OS locale 検出は同一プロセス内で複数回呼ばれてもキャッシュ可能とする（任意）。（測定条件：実装確認。原典 NFR-006）

## 依存仕様

- 本仕様は #1925（未転記）の CONFIG 部分を分割したもの。Voice 設定は別の VOICE SPEC（未転記）。
- production frontend における Settings／Profile window surface は #2010（未転記）が owner。
- Board reminder の言語誘導は #1974（Coordination ドメイン、未転記）のスコープに cross-reference する。
- Settings ウィンドウのタブ構造は SPEC-2356（Operator Design System、未転記）の Project Bar／Drawer 設計と整合させる。

## 設計

設定ファイルは `~/.gwt/config.toml`。スキーマの要点（原典の実装詳細）：`[general]`（protected_branches、default_base_branch、worktree_root、debug、profiling）、`[agent]`（default_agent、auto_install_deps、`[agent.paths]`）、`[tools.customCodingAgents.<id>]`（id、displayName、agentType、command、defaultArgs、modeArgs、models）、`[profiles]`（active と `[[profiles.profiles]]` の name／description／disabled_env／env_vars）、`[ai]`（endpoint、api_key、model、language、summary_enabled）。

設定ファイルの優先順位：1. CLI フラグ（最優先）、2. 環境変数、3. `~/.gwt/config.toml`、4. 組み込みデフォルト（最低優先）。

## 変更履歴

- v7 r1（2026-12-25、#7007、全体のモックの反映）：設定画面のタブと行の形、General／System／Measurement の項目、端末のシェルの選択、保存先の表示を FR-021〜FR-028・AC-014〜AC-017 に加えた。v5 と v6 は、先に出ている別の PR（#9055、#9065）が使う。
- v4 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 2 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-004、FR-007。文面は変えていない。
- v3 r1（2026-12-08、#8149）：原典（Issue #1933 の本文）と箇条単位で照合し、識別子（hook の所在 `crates/gwt/src/cli/hook/board_reminder/`）が落ちていた FR-010 の文面を原典の全文へ差し替えた（1 件）。追加 0 件。
- v2 r1（2026-12-05）：意味変更（変換計画の別表 D2）を伴う統合。#7007 設計項目の変換バッチ B29 として、項目206（アプリ設定の項目群）を統合し FR-017〜FR-020・AC-012・AC-013 を追記した。表示言語の切り替え設定は、オーナー決定（2026-12-04、製品 UI の文言は英語のみ）に基づき落とし、設定項目として持たないことを対象外に明記した。あわせて項目251(4) の申し送り（「更新を夜間に寄せる」の時間帯定義 23:00〜6:00）を FR-020 として取り込み消化した。対応表は specs/MIGRATION.md を参照。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B14 として、項目57・122・125・196・207 と項目140の是正単位 (i) を統合し、FR-011〜FR-016・AC-006〜AC-011 を追記した。対応表は specs/MIGRATION.md を参照。
- v1 r1（2026-12-04）：Issue #1933 から転記。原典は本文格納型（`artifact:spec` in body）。2026-04-15 の Frontend Migration Note と 2026-05-07 の System Settings（Output Language）フェーズ（US-4、FR-007〜FR-010、NF-005・NF-006、AC-003〜AC-005）を含む。原典の tasks 節（実装済みスコープ、T-LANG-001〜015、関連実装）は転記対象外とし、原典 Issue に残した。番号の対応づけは転記注記と `specs/MIGRATION.md` の対応表に記録した。内容の変更はしていない。
