---
id: profile-window
title: Profile ウィンドウ — プロファイル管理と環境変数グリッド
area: gui
version: 2
revision: 2
status: current
depends_on:
  - settings-and-profiles
issues:
  - 2015
supersedes_issues:
  - 2015
  - 2010
---

# Profile ウィンドウ — プロファイル管理と環境変数グリッド

> 転記注記：出典は Issue #2015 の本文に格納された SPEC 本体（`artifact:spec`、本体＋2026-05-28 follow-up の環境変数グリッド統合を含む）。原典の成功基準 SC-001〜SC-005 は AC-001〜AC-005 へ、NFR-001〜NFR-003 は NF-001〜NF-003 へ対応づけた。FR-001〜FR-015 は原典 ID を保持する。原典の tasks 節は転記対象外。
>
> 未取り込みの委譲注記：Issue #2015 のコメント（2026-04-21、issuecomment-4281140822）は、SPEC-1921 Phase 52 の Custom Agents MVP（Settings ウィンドウの `renderSettingsWindow` 等、`prompt()` ベースの最小 surface）の styled 化と env key/value editor を本 SPEC へ取り込むよう求め、SPEC-1921 tasks の T231 が「Deferred to SPEC-2015」とされたことを記録している。しかし本 SPEC の原典本文には Custom Agents に関する要件は含まれておらず、取り込みは行われていない。転記にあたっては原文どおりとし、この委譲が未処理のままであることをここに記録する。

## 目的と対象範囲

本仕様は、GUI canvas workspace 上の Profile ウィンドウ（環境プロファイルの一覧・切替・編集の表示・操作・UX）を定義する。ドメインロジック（設定モデル・プロファイルモデル・永続化）は設定とプロファイル（#1933）が所有し、本仕様は GUI ウィンドウとしての振る舞いのみを責務とする。backend snapshot を正本とし、frontend 側に独自の永続データモデルを作らない。

2026-05-28 follow-up では、Profile Metadata より下の環境変数操作を単一の環境変数グリッドへ統合した。設定ファイルの永続化スキーマは変更せず、既存の `env_vars` と `disabled_env` を source of truth として継続する。

## 対象外

- 設定モデル・プロファイルモデル・永続化のドメイン契約（設定とプロファイル #1933 の範囲）。
- Settings ウィンドウ全体の一般設定編集（Profile ウィンドウ実装とは分離して扱う）。

## 用語

- **env_vars**：プロファイルが保持する環境変数の上書き・追加の集合。
- **disabled_env**：OS 環境変数のうち最終環境から除外するものの集合。
- **merged preview**：OS 環境変数を基底に `disabled_env` を除外し `env_vars` を上書きした read-only な結果。2026-05-28 follow-up でグリッドの Result 列へ統合された。

## 振る舞い

### US-1: 開発者が Profile ウィンドウでプロファイルを管理できる (P1) -- completed

1. Profile ウィンドウを開いたとき、利用可能なプロファイル一覧、アクティブなプロファイル、選択中プロファイルの metadata が表示される。
2. プロファイルを選択して active にしたとき、`config.toml` に即時保存され、他の Profile window にも最新状態が反映される。
3. プロファイルを追加・名前変更・説明変更・削除したとき、変更は #1933 の `ProfilesConfig` 契約で検証され、成功時は即時保存される。
4. 選択中プロファイルの `env_vars` と `disabled_env` を追加・更新・削除したとき、変更は即時保存され、detail/editor と merged preview に反映される。
5. merged preview は現在の OS 環境変数を基底にし、`disabled_env` を除外し、`env_vars` を上書きした read-only 結果を表示する。
6. `default` profile の rename/delete は拒否され、active な非 `default` profile を削除した場合は同一操作の中で active profile が `default` に戻る。
7. 存在しない profile や重複 key など不正な操作を試みたとき、Profile window 内にエラーが表示され、永続化されない。

### US-2: 開発者が OS 環境変数と Profile 追加変数を単一一覧で編集できる (P1) -- in progress

1. Profile Metadata の下には単一の Environment Variables グリッドが表示され、OS 環境変数行と Profile 追加変数行が同じ一覧に並ぶ。
2. 各行には Key、OS value、Mode、Profile value、Result が表示される。
3. Mode は Use OS / Override / Disabled を提供し、Use OS は OS value を使い、Override は Profile value を使い、Disabled は最終環境から除外する。
4. Profile value を入力した行は自動で Override に切り替わり、空文字も有効な Override 値として保存される。
5. OS に存在しない Profile 追加変数は一覧下部、最下行の + Add variable の直前に並ぶ。
6. \+ Add variable 行を押すと、一覧内の末尾に空の追加行が作成される。key が空の追加行は保存対象にしない。
7. 追加行の key が既存 OS 環境変数と一致した場合、重複行を作らず対象 OS 行の Override として扱う。
8. 従来の Save Now ボタンは表示せず、変更は debounce 付きでリアルタイム保存される。
9. 従来の Merged preview セクションは Result 列に統合し、別セクションとしては表示しない。
10. OS value、Profile value、Result は UI 上では平文表示する。ただしログ、Board、Issue コメント、debug 出力には環境変数値を出さない。

### エッジケース

- 設定ファイルが破損している場合、エラーを通知し、破損ファイルを暗黙に上書きしない。
- プロファイル更新が競合した場合、操作ごとに最新 `config.toml` を読み直してから保存する。
- backend との通信が切断された場合、最後の既知の状態を表示し再接続を試行する。
- profile 名または env key が空の場合、保存を拒否する。ただし UI 上の未確定追加行は保存 payload から除外する。
- `default` profile が欠けている config を読み込んだ場合、#1933 の補完契約に従って default を表示・保存する。
- Override の Profile value が空文字の場合、Use OS へ自動復帰せず空文字 Override として保持する。

## 機能要件

- **FR-001**: Profile ウィンドウは #1933 の profile snapshot / persistence API を使用し、frontend 側に独自の設定モデルを持たない。
- **FR-002**: Profile ウィンドウはプロファイル一覧表示、アクティブプロファイル表示、selected profile metadata 表示、切替操作を提供する。
- **FR-003**: ウィンドウは canvas workspace の共通 contract（move / focus / arrange / stack / persistence）に準拠する。
- **FR-004**: Profile ウィンドウは profile metadata（`name`, `description`）の add/update/delete を提供し、`default` profile の rename/delete を拒否する。
- **FR-005**: Profile ウィンドウは selected profile の `env_vars` key/value add/update/delete と `disabled_env` add/update/delete を提供する。
- **FR-006**: Profile 操作は backend の `gwt-config::Settings` / `ProfilesConfig` を正本として読み書きし、各操作ごとに `config.toml` へ immediate persist する。
- **FR-007**: Profile 操作成功後、backend は最新の profile snapshot を返し、複数 Profile window の表示が同じ snapshot に揃う。
- **FR-008**: （FR-026 で置き換え）Profile ウィンドウは OS 環境変数、Profile override、disabled 設定、Profile 追加変数を単一の Environment Variables グリッドとして表示する。
- **FR-009**: （FR-026 で置き換え）各環境変数行は Use OS / Override / Disabled の mode を持ち、Result 列で最終値または Disabled を表示する。
- **FR-010**: （FR-028 で置き換え）Profile value 入力は当該行を Override に自動切替し、空文字 Override を有効な値として保存する。
- **FR-011**: （FR-026 で置き換え。Variables の最後に置く）+ Add variable はグリッド最下行に表示し、追加変数を同じ一覧へ埋め込む。
- **FR-012**: Save Now ボタンは表示せず、環境変数グリッドの変更はリアルタイム保存する。
- **FR-013**: （FR-027 で置き換え。値は最初は隠す）UI 上の環境変数値は平文表示するが、ログや coordination artifacts へ値を出力しない。
- **FR-014**: 不正な操作を試みたとき、Profile window 内に error を表示し、永続化しない。
- **FR-015**: Profile window の user-facing copy は英語のみとする。

### #7007 設計項目からの統合（2026-12-05、バッチ B14）

\#7007 の環境変数まわりの項目（102・103・153・166）を統合する。項目102は項目73・74の一部を置き換える確定であり、項目35・74は本項目を後継としてバッチ B2・B3 で廃止確定済み。項目103の用語改名（プロファイル→環境変数）は製品画面の文言に対する確定として取り込み、本仕様を含む既存仕様のスラッグ自体の改名は変換対象外とする（既存仕様の本文の「プロファイル」の語は原典（#1933・#2015）の転記のまま）。項目153・166の「既定セットは削除できない」は、既存の FR-004（`default` profile の rename/delete 拒否）と settings-and-profiles の FR-005b と重なるため対応付けとし、置き場と適用先の部分を新規に取り込む。

- **FR-016**: 環境変数の割り当てはプロジェクト側の設定だけに置く。プロジェクト設定で、そのプロジェクトで働く全エージェントに適用する環境変数を1つ指定する。エージェント設定には環境変数の割り当てを持たず、エージェント設定はラベル（名前・アバター）＋特性（推論レベル・速度・性格）だけとする。環境変数自体の定義・管理は端末側（環境変数画面）のままとする（#7007 項目102）
- **FR-017**: 割り当ての解決はプロジェクト側の1層だけとし、「エージェントの既定／プロジェクトの既定」という2層の解決順序は持たない。プロジェクトで未設定のときは、環境変数なしで起動する（エージェント側へのフォールバックは無い）（#7007 項目102。項目74の2層モデルを置き換え）
- **FR-018**: 割り当ての反映は次に始まるセッションからとし、動いているセッションは影響を受けない（#7007 項目102）
- **FR-019**: 環境変数の管理画面の一覧には、各束の割り当て先をプロジェクト単位で表示する（「割り当て：プロジェクト名」）。束を削除したとき、割り当てていたプロジェクトは未設定（環境変数なし）になる（#7007 項目103）（2026-12-26 追記：画面の言葉は「Assigned to 名前, 名前」。5 件以上は 3 件までの名前と残りの数、一覧から外れて名前が分からないプロジェクトは数だけを出す。束を消す前の確かめにも、使っているプロジェクトの名前を出す）
- **FR-020**: 環境変数を指す用語は「環境変数」に統一し、「プロファイル」の語は使わない。対象は作成・編集・削除の管理画面、プロジェクト側の割り当ての表示、説明文など、環境変数に言及する全箇所とする。名前付きの束として管理する形は維持する（#7007 項目103）
- **FR-021**: プロジェクトに属さないセッション（ホームで動く PM のセッション等）には、端末の既定セット（default）を適用する（#7007 項目153）
- **FR-022**: 端末の既定セットは、環境変数画面で他の束と並べて置き、削除不可の印つきとする（編集は可）（#7007 項目153・166）
- **FR-023**: PM は常に端末の既定セットを使う。プロジェクトの文脈で話しているときでも、PM 自身のセッションに効く環境変数は端末の既定であり、プロジェクト側の指定はそのプロジェクトで働くエージェントにだけ効く（#7007 項目166）

### 全体のモックに合わせた形（2026-12-25）

オーナーが 2026-12-25 に「この形で作る」とした全体のモックに、環境変数の画面を合わせる。US-2 と FR-008〜FR-013 の、1つの5列のグリッドと平文の表示を、ここで置き換える。保存の形（`env_vars` と `disabled_env`）、即時の保存、下書きを守る動き（保存の返事が遅れても、入力中の欄と未送信の内容を失わない）は変えない。

- **FR-024**: 環境変数の画面は、アプリ設定の Environment variables タブに置く。前からある独立したウィンドウも、同じ中身のまま開ける。設定では、このタブを初めて開くまで、環境変数を読み込まない。
- **FR-025**: 上に束の一覧を1行ずつ出す。行には、名前、端末の既定（Device default）と削除できない束（Built-in）の印、変数の数、渡さない変数の数、割り当て先のプロジェクトの数を出し、「Use as device default」と「Delete」を置く。行を押すと、その束を編集できる。新しい束は、一覧の下の欄に名前を入れて足す（ブラウザの入力の窓は使わない）。
- **FR-026**: 選んだ束の変数は、3つに分けて出す。(1) Variables：この束が決める値。(2) Not passed：この端末の環境変数のうち、渡さないもの。(3) From this computer：そのまま渡すこの端末の環境変数。(3) は件数だけを出して閉じておく。それぞれの行の操作で、値を決める、渡さない、元に戻す、を選ぶ。
- **FR-027**: 環境変数の値は、どの欄でも最初は隠す。行ごとの Show を押した時だけ、その行の値を出し、Hide でまた隠す。束を替える、画面を開き直す、のどちらでも隠した状態に戻る。自分が今足している行だけは、入力が見えるままにする。値を title 属性、読み上げの名前、ログ、テストの記録に入れない。
- **FR-028**: この端末の環境変数に値を決める操作は、値を1文字でも入れるまで保存しない。押しただけで、空の値に置き換わることは無い。入れた後に消して空にした時は、空の値として保存する。
- **FR-029**: 渡さない変数は、この端末に今は無い名前も足せる。同じ名前が既にある時は、足さずに理由を出す。

## 受け入れ基準

- **AC-001**: Profile ウィンドウでプロファイル一覧表示、active 切替、profile CRUD、env_vars CRUD、disabled_env CRUD、Result 表示ができる（原典 SC-001）。
- **AC-002**: Profile 変更が `config.toml` に即時反映され、複数 Profile window に同じ最新 snapshot が表示される（原典 SC-002）。
- **AC-003**: `default` profile 制約、重複 key、存在しない profile などの invalid 操作が backend contract で拒否される（原典 SC-003）。
- **AC-004**: canvas workspace の共通 window contract に準拠している（原典 SC-004）。
- **AC-005**: （AC-009、AC-010 で置き換え）Profile Metadata より下に旧 Profile variables / Disabled OS variables / Merged preview / Save Now が残らず、単一グリッドとして操作できる（原典 SC-005）。

### #7007 設計項目からの統合（2026-12-05、バッチ B14）

- **AC-006**: プロジェクト設定でそのプロジェクトの環境変数を1つ指定でき、エージェント設定に環境変数の割り当てが無い。プロジェクトで未設定の場合は環境変数なしでセッションが起動し、割り当ての変更は次に始まるセッションから反映される。（検証方法：プロジェクト設定・エージェント設定の表示確認とセッション起動時の環境確認）（#7007 項目102）
- **AC-007**: 環境変数の管理画面の一覧に割り当て先のプロジェクトが表示され、束を削除すると割り当てていたプロジェクトが未設定（環境変数なし）になる。管理画面・割り当ての表示・説明文で環境変数を指す用語が「環境変数」に統一されている。（検証方法：画面表示と文言の確認）（#7007 項目103）
- **AC-008**: 環境変数画面で端末の既定セットが他の束と並んで削除不可の印つきで表示され、プロジェクトに属さないセッションと PM のセッションに既定セットが適用される。（検証方法：環境変数画面の表示確認とセッション起動時の環境確認）（#7007 項目153・166）

### 全体のモックに合わせた形（2026-12-25）

- **AC-009**: 画面を開いた直後に、値がどこにも平文で出ていない。Show を押した行だけに値が出て、束を替えると隠れる。（検証方法：frontend のテストとブラウザのテスト）
- **AC-010**: この端末の変数で「Set a value」を押して、何も入れずに離れても、保存する内容に入らない。値を入れると保存される。（検証方法：frontend のテスト）
- **AC-011**: 設定の Environment variables タブを開くまで、環境変数の読み込みが送られない。開いた後は、独立したウィンドウと同じ束と変数を編集でき、どちらで変えてももう一方に出る。（検証方法：frontend と Rust のテスト）
- **AC-012**: 幅 1440、1024、390、360 で横にあふれず、狭い幅では操作が 44px 以上になる。（検証方法：ブラウザのテストと画像）

## 非機能要件

- **NF-001**: Profile window の user-facing copy は英語のみとする（原典 NFR-001）。
- **NF-002**: Profile window は mock 固定値を表示せず、backend snapshot から描画する（原典 NFR-002）。
- **NF-003**: （AC-012 で置き換え）Environment Variables グリッドは Profile window 内でスクロール可能で、画面外へ操作不能な領域を作らない（原典 NFR-003）。

## 依存仕様

- 設定とプロファイル（`settings-and-profiles`、#1933）：プロファイルのドメイン owner。Profile snapshot / persistence API と `ProfilesConfig` 契約、default 補完契約を持つ。

## 変更履歴

- v2 r2（2026-12-26、#7007）：FR-019 の、使っているプロジェクトの名前の出し方を書いた。
- v2 r1（2026-12-25、#7007、全体のモックの反映）：環境変数の画面をアプリ設定のタブに置き、値を最初は隠し、束の一覧と3つの分け方に変えた（FR-024〜FR-029、AC-009〜AC-012）。平文の表示と5列のグリッド（FR-008〜FR-011、FR-013 の一部、AC-005、NF-003）を置き換えた。
- v1 r3（2026-12-05）：#7007 設計項目の変換バッチ B14 として、項目102・103・153・166 を統合し、FR-016〜FR-023・AC-006〜AC-008 を追記した。対応表は specs/MIGRATION.md を参照。
- v1（2026-12-04、#8148）：Issue #2015 から転記。本体＋2026-05-28 follow-up（環境変数グリッド統合）を含む。SPEC-1921 Phase 52 の委譲（T231）が未取り込みであることを転記注記に記録した。
- 束ね記録（2026-12-04、#8148 第30弾）: Issue #2010（GUI SPEC: Knowledge Workspace Windows）を本仕様と memo-window（#2016）・knowledge-bridge-window（#2017）へ束ねた。根拠は #2010 本文自身の SUPERSEDED 宣言（#2015・#2016・#2017 への分割）とクローズコメント（issuecomment-4249404025）で、クローズ理由は分割による後継への移行であり不採用ではない。照合結果: #2010 本文に固有の FR／AC は無く（分割宣言と tasks のみ）、Settings & Profile ウィンドウ分（ドメイン所有 #1933）は本仕様が引き継ぎ、ドメイン所有の対応は本仕様の depends_on（settings-and-profiles）に残る。
