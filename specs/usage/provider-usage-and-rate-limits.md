---
id: provider-usage-and-rate-limits
title: Provider Usage & Rate Limits — Codex/Claude Code 使用量・レートリミット表示
area: usage
version: 16
revision: 1
status: current
depends_on:
  - operator-design-system
  - server-url-surface
  - agent-color-coding
  - runtime-daemon
  - terminal-gwtd
  - notification-error-bus
issues:
  - 2970
supersedes_issues:
  - 2970
---

# Provider Usage & Rate Limits — Codex/Claude Code 使用量・レートリミット表示

> 転記注記：出典は Issue #2970 のコメントに格納された SPEC 本体（`artifact:spec`、コメント格納型、コメント ID 6814524941（part 1/2）と 6814525264（part 2/2）。Issue 本文は節インデックスのみ）。基底仕様に後続の follow-up 群（2026-06-25 アカウント識別子表示、2026-07-09 Fable 5 limit & usage credits、2026-07-15 Issue #3290 User-Agent probe、2026-08-30 Issue #3784 status labels、2026-09-14 Issue #4256 account-bound quota recovery、Issue #5037 native refusal evidence、Issue #5178 PTY acceptance、Phase 8 検証 AC、2026-11-01 Phase 11 モデル別常時表示、2026-11-01 Corrective addendum Issue #6638、2026-11-10 Codex credits）を積み重ねたものが現行形である。ID の対応づけ：原典に ID のない受け入れシナリオ 1〜14 を AC-001〜AC-014 へ、基底の成功基準 6 項目を AC-015〜AC-020 へ、2026-08-30 follow-up の成功基準 3 項目を AC-021〜AC-023 へ対応づけた。原典の AC-029〜AC-033（Phase 8）と AC-034〜AC-041（Phase 11）、および Issue 番号付きの AC-4256-*／AC-5037-*／AC-5178-*／AC-6638-*／AC-CX-CREDITS-* は原典 ID を保持する（AC-024〜AC-028 は原典・転記とも未使用）。FR-001〜FR-049 と FR-5037-*／FR-5178-*／FR-6638-*／FR-CX-CREDITS-* は原典 ID を保持する。原典の AC に付されていたチェック欄は転記しない。原典の plan／tasks 節と配送・検証証跡は転記対象外。
>
> 差異注記 1（UI の正本）：基底のシナリオ 1・6 は pill クリックで開く詳細パネルと Usage ウィンドウを前提とするが、2026-08-07 PM 正規化監査と Current Baseline (2026-10-22) により、canonical UI は status summary + hover popover と確定し、旧専用 Usage window/modal・pill click 前提は superseded された（FR-011／FR-021 が現行形）。基底シナリオは原文どおり転記する。
>
> 差異注記 2（#6638 による supersede）：2026-11-01 Corrective addendum（Issue #6638）は、FR-035／FR-036 の all-window Claude aggregate と Phase 11 FR-046 の all-window provider-warning 記述を supersede する（FR-6638-1〜FR-6638-3）。該当 FR は原文どおり転記し、addendum を併記する。
>
> 差異注記 3（対象外の精算）：Issue #3784 の AC-6〜AC-8（全 Agent preset provider の usage reader / usage source registry）は PM 裁定（2026-10-22）により本 SPEC の対象外として精算済みであり、本ファイルには含めない。全 provider 対応は必要時にユーザー判断で別 SPEC とする。

## 目的と対象範囲

Codex / Claude Code のサブスクリプション枠は「5 時間ローリング窓」と「週次窓」の二段構成で、枠を使い切ると作業が突然停止する。さらに各 CLI は自分のターミナル下部（Claude Code は右下フッター）に、そのセッション固有の要約（モデル / context window 残量 / 累計トークン / `usage credit limit reached` 等）を常時表示している。ユーザーはこの「常時出る要約」を高く評価しており、gwt にはその**上位版**——アカウント枠とセッション固有情報を統合した、より見やすく横断的な表示——を求めている。

現状 gwt は両エージェントを検出・起動するが、使用量・quota・rate-limit・telemetry の概念を一切持たず、`~/.claude` / `~/.codex` の状態も読んでいない。そのためユーザーは gwt 内で残量やセッション消費を確認できず、各 CLI のフッターや `/usage`・`/status`、外部モニタに頼るしかない。

調査の結果、データ源は二軸・非対称である。(1) アカウント枠: Codex は `$CODEX_HOME/sessions/.../rollout-*.jsonl` の `token_count.rate_limits` からローカルで堅牢に取得でき、Claude はローカル quota を持たず未文書化 `GET /api/oauth/usage` に Keychain 由来 OAuth トークンを付けて問い合わせる必要がある（2026-12-29 から、Claude Code 自身に聞く。FR-056）。(2) per-session: Codex は同じ rollout の `total_token_usage` と `model`、Claude は `~/.claude/projects/<encoded>/<session>.jsonl` transcript の token 集計と model から、いずれも**ローカルファイル読取のみ**で取得できる。

この非対称性が consent 設計を規定する。ネットワーク・資格情報を伴うのは Claude のアカウント枠取得のみであり、per-session（ローカル transcript / rollout）は両プロバイダとも自動取得してよい。本 SPEC は新規ドメインの新設であり、`feat` として TDD で実装する。表示は gwt-discussion で「アカウント枠＝ステータスバーの pill + 詳細パネル」「per-session＝各 agent ペインの session footer（CLI フッターの上位版）」に確定済み（その後の正規化で status summary + hover popover へ集約 — 差異注記 1 を参照）。

Phase 11（2026-11-01 追加）のユーザーストーリー US-11：利用者として、Codex / Claude Code の provider 区分を保ったまま、Claude Code の Fable 週次枠と Opus 週次枠をモデル名付きで同時に常時確認したい。hover、フォーカス移動、実行中モデルの変更や自動ローテーションで別の値へ切り替わる表示にはしない。Fable は要求どおりの名称で扱う。

## 対象外

原典の Out of Scope をそのまま保持する：

- Codex / Claude Code 以外のエージェント（Gemini / Copilot / OpenCode 等）の使用量・per-session 表示。
- API-key backend-override セッションのアカウント枠表示（サブスク枠と別プールのため）。
- context window 残量の厳密なトークナイザ計算（モデル別上限テーブルに基づく概算のみ）、および上限未知モデルの残量 %。
- 7 日を超える長期履歴グラフ、および閾値アラート / 通知（消費は直近 7 日の集計のみ）。
- Codex exec（headless）モードの `rate_limits`（上流が `null` のため取得不能）。
- agent の xterm ターミナル内部（CLI 自身のフッター領域）への描画上書き（gwt 側 chrome に session footer を出す）。
- prepaid 残高 / bundles / auto-reload（`/api/oauth/organizations/:org/prepaid/*`）の取得・表示。（2026-07-09 follow-up）
- messages API HTTP ヘッダ（`anthropic-ratelimit-unified-*`）由来の rate-limit 取得。（2026-07-09 follow-up）
- Codex / Claude Code 以外の provider reader、backend enum、protocol field の追加。専用 Usage window / modal、通知、アラート配送の再導入。reset 時刻・consumption・session usage の backend 集計変更。（2026-08-30 follow-up）
- new provider、authentication UI、session token aggregation。（Issue #4256）
- provider pool ordering、quota release/reset policy、new providers、authentication UI、full Phase 8 Fable/credit rendering。（Issue #5037）
- usage telemetry、quota policy changes、provider classifier weakening、GUI/frontend changes。（Issue #5178）

## 用語

- **Provider（プロバイダ）**: アカウント共有プールの単位。本 SPEC では Codex と Claude Code の 2 つ。
- **アカウント枠**: プロバイダ（アカウント）単位で共有される使用量制限。5h ローリング窓・週次窓・サブ制限を含む。gwt の session/worktree 単位ではない。
- **5h ローリング窓**: 直近 5 時間の制限窓（Codex `primary` / Claude `five_hour`）。
- **週次窓**: 1 週間単位の制限窓（Codex `secondary` / Claude `seven_day`）。
- **サブ制限**: モデル別・機能別の追加週次制限（Claude `seven_day_opus` / `seven_day_sonnet`、Codex code-review 週次）。
- **per-session 使用状況**: 個々の agent session 固有の使用情報（モデル / 累計入出力トークン / context window 残量概算 / 枠到達フラグ）。アカウント枠とは別軸。
- **context window 残量**: そのセッションの現在 context トークンとモデルの context 上限から算出する概算残量（%）。厳密なトークナイザ計算ではない。
- **使用量スナップショット**: あるプロバイダのアカウント枠 + 取得時刻 + 状態を 1 つにまとめた値。プロバイダ単位で 1 セット保持する。
- **UsageState**: 表示状態（`Ok` / `Disabled` / `NoData` / `Unavailable` / `Stale`）の単一真実。
- **pill**: ステータスバーに常時表示するコンパクトなアカウント枠サマリ要素。
- **詳細パネル**: pill クリックで開き、各プロバイダの全窓をバー・リセット時刻・更新経過付きで表示する面。（現行形は hover popover — 差異注記 1 を参照）
- **session footer**: 各 agent ペイン/カードに出す per-session 要約（Claude Code 右下フッターの上位版）。
- **opt-in**: Claude の**アカウント枠取得**（Keychain 読取 + Anthropic 通信）を明示同意で有効化する設定。per-session 取得は opt-in 不要。
- **rollout ファイル**: Codex が session ごとに書く `rollout-*.jsonl`。`token_count` イベントに `rate_limits`（アカウント枠）と `total_token_usage`（per-session）を含む。

## 振る舞い

Primary User Story：gwt を日常的に使う開発者が、Codex / Claude Code の枠（5h・週次）残量を起動前から一目で把握し、同時に動いている各 agent セッションがどれだけ context / トークンを消費しているかも、各 CLI の右下フッターのように——しかしより見やすく横断的に——確認したい。枠切れによる突然の作業停止と、CLI 個別フッターを覗き込む手間を減らす。

### シナリオ 1: アカウント枠の pill

ローカルに Codex の rollout があるとき、GUI を開くと、ステータスバーの pill に Codex の 5h%/週次% が表示され、クリックで全窓の詳細パネル（バー + リセット時刻 + 更新経過）が開く。（詳細面の現行形は hover popover — 差異注記 1 を参照）

### シナリオ 2: Claude アカウント枠 opt-in

Claude が未 opt-in のとき、GUI を開くと、詳細パネルの Claude アカウント枠行は `Enable in Settings` を表示する。Settings で opt-in を有効化すると、180 秒以内に Claude の 5h / 週次 / サブ制限が表示される。

### シナリオ 3: per-session footer（上位版）

Codex または Claude の agent ペインが起動中のとき、そのペインを見ると、session footer に モデル・累計トークン・context window 残量概算・枠到達フラグが表示され、各 CLI のフッターより見やすい体裁で出る（Claude の per-session は opt-in 不要でローカル transcript から取得）。

### シナリオ 4: 劣化表示

Codex の session が未作成なら、アカウント枠行は `No data yet`。Claude エンドポイントが 429/失敗なら `Unavailable` を表示し再試行間隔を維持。最終取得から時間経過したら `stale <age>`。モデルの context 上限が不明なら、context 残量 % は出さずトークン数のみ表示。

### シナリオ 5: GUI クローズ時停止

GUI を閉じる（WebSocket 切断）と、使用量ポーリングが停止し、バックグラウンドのネットワークアクセスが発生しない。

### シナリオ 6: 使用量一覧

Codex / Claude の使用量が取得できているとき、ステータスバー pill または menu から Usage ウィンドウを開くと、上段にプロバイダ別アカウント枠、下段に全 agent セッションの一覧テーブル（セッション名 / プロバイダ / モデル / 累計トークン / context 残量 / 枠到達）が表示され、context 残量・トークン・プロバイダでソートでき、開いている間も live 更新される。（現行形は hover popover への集約 — 差異注記 1 を参照）

### シナリオ 7: Fable weekly バー（2026-07-09 follow-up）

Claude アカウント枠 opt-in 済みで API 応答に Fable 週次制限が含まれるとき、Usage hover を開くと、Claude カードに「Fable weekly」バーが % とリセット時刻付きで表示される。

### シナリオ 8: Usage credits 行（2026-07-09 follow-up）

`extra_usage.is_enabled=true` の応答のとき、Usage hover を開くと、Claude カードに Usage credits 行（バー + used/limit + currency）が表示される。`extra_usage` が absent / disabled の場合は、行は出ないか理由表示に留まり誤表示しない。

### シナリオ 9: Fable セッションの context 残量（2026-07-09 follow-up）

claude-fable-5 の agent session のとき、session footer を見ると、context window 残量は 1M 基準で算出される。

### シナリオ 10: Safe Claude User-Agent Probe（2026-07-15 更新、Issue #3290）

Claude Usage polling で blocked-postinstall Bun placeholder が `PATH` の先頭にあるとき、User-Agent version probe が実行されると、unsafe target を spawn せず、first-good が無ければ Unavailable、last-good があれば FR-027 の Stale を維持する。fabricated User-Agent で network request を送らず、poller は継続し、OS dialog を表示しない。

### シナリオ 11: Provider label（2026-08-30 follow-up、Issue #3784）

Codex と Claude Code の使用量があるとき、status strip を見ると、`USAGE CX 10% CC 29%` のように各値へ provider short label が表示され、`⬡` / `◇` だけの識別には依存しない。

### シナリオ 12: 代表値と severity（2026-08-30 follow-up、Issue #3784）

1 provider に複数 window があるとき、status summary を描画すると、最大 `used_percent` を代表値として表示し、80% 未満は normal、80% 以上 95% 未満は warning、95% 以上または `limit_reached` は danger として Operator semantic token で区別する。popover 内の bar も同じ閾値を使う。（Claude の aggregate については FR-6638-1 が優先する — 差異注記 2 を参照）

### シナリオ 13: 3 provider 以上の省略（2026-08-30 follow-up、Issue #3784）

3 件以上の provider snapshot があるとき、status strip を描画すると、最も severity が高い provider 1 件と `+N` を表示して現行 2 provider 時以下の幅を維持し、accessible label / title と hover popover では全 provider の値と詳細を確認できる。

### シナリオ 14: 単一詳細面の維持（2026-08-30 follow-up、Issue #3784）

status summary が表示されているとき、hover / focus / click / touch で詳細を要求すると、既存の同一 popover に provider 別全 window、使用率、reset 時刻が表示され、専用 window / modal は開かない。

## 機能要件

### アカウント枠（プロバイダ単位）

- **FR-001**: gwt は使用量を二軸で保持する: (a) プロバイダ単位のアカウント枠スナップショット、(b) agent session 単位の per-session 使用状況。
- **FR-002**: Codex のアカウント枠は `$CODEX_HOME`（未設定時 `~/.codex`）配下の最新 `rollout-*.jsonl` の最終 `token_count.rate_limits` から読み取り、`primary` を 5h 窓、`secondary` を週次窓に対応付ける。（追記、2026-12-29：記録が古い時は、Codex 自身にも聞く。FR-057）
- **FR-003**: Codex パーサは `resets_in_seconds` と `resets_at` の両スキーマ、`rate_limits` が `null`（exec モード）、ファイル不在の各ケースを破綻なく処理する。
- **FR-004**: Claude Code のアカウント枠は `GET https://api.anthropic.com/api/oauth/usage` から取得し、`five_hour` / `seven_day` / `seven_day_opus` / `seven_day_sonnet` を対応する窓に対応付ける。（置き換え、2026-12-29：gwt は Claude Code のサインインの情報を読まず、自分では問い合わせず、Claude Code 自身に聞く。後継は FR-056。削除せず明記して残す）
- **FR-005**: Claude のアカウント枠取得時は OAuth トークンを macOS では Keychain（service `Claude Code-credentials`）、他 OS では `~/.claude/.credentials.json` から解決し、`Authorization: Bearer <token>` / `anthropic-beta: oauth-2025-04-20` / `User-Agent: claude-code/<version>` / `Content-Type: application/json` を付与する。（置き換え、2026-12-29：gwt は Claude Code のサインインの情報を読まず、自分では問い合わせず、Claude Code 自身に聞く。後継は FR-056。削除せず明記して残す）
- **FR-006**: Claude アカウント枠のポーリング間隔は 180 秒以上を保証し、429・非 200・トークン欠如時は対応する劣化状態に写像し、間隔を縮めない。（読み替え、2026-12-29：「429・非 200・トークン欠如時」は、Claude Code が答えない時、数字の無い答えの時と読む。180 秒以上の間隔は変わらない。FR-056）
- **FR-007**: 使用量ポーリングは GUI（WebSocket クライアント）接続中のみ稼働し、GUI 切断時に停止してバックグラウンドのネットワークアクセスを発生させない。取りに行く主体は gwtd とし、取りに行くのは次の 2 つの時だけとする。(1) 画面がつながっている間の表示の更新。(2) 起動の前に、使える枠があるかを照合する直前。画面がつながっていない間は (2) でも新しく取りに行かず、最後に読めた値と、それを読んだ時刻で照合する。(2) でも FR-006 の間隔は縮めない。（2026-12-13 の推奨案の採用（裁定27、設計者議論の結論）と、その前提を決めた 2026-12-23 のオーナー裁定（裁定83「GUI 切断中の使用量取得は増やさない」）による。取得は、既定では今も gwt の本体が動かす。gwtd が動かす形は、既定オフのスイッチで入れた。移し方と、既定を替える条件は specs/core/terminal-gwtd.md の FR-006〜FR-009 が持つ）
- **FR-008**: Codex のアカウント枠取得はローカルファイル読取のみであり、検出できたら既定で有効（自動 ON）とする。
- **FR-009**: Claude Code の**アカウント枠取得**（Keychain 読取 + Anthropic 通信）は明示同意の **opt-in** とし、既定では無効とする。Settings の Usage & Limits で有効化でき、未 opt-in の間は Keychain 読取・外部通信を一切行わない（受け入れシナリオ 2・FR-012 の `Enable in Settings` と整合）。Claude の per-session 取得（ローカル transcript のみ）は opt-in 不要で常に自動取得する。（2026-12-26 追記：設定の Usage & Limits は無くした。有効にする切り替えは、Claude のアカウントの詳細にある。）（読み替え、2026-12-29：有効にすると、gwt が Claude Code を短く動かして聞き、Claude Code が Anthropic に問い合わせる。gwt は Keychain もサインインのファイルも読まない。既定で無効なこと、無効の間は何も動かさないことは変わらない。FR-056）
- **FR-010**: 取得したスナップショットは `BackendEvent::ProviderUsage` として、開いている全画面へ送られる。アカウントの行と稼働中のセッションの行は全画面に、過去のセッションの行はそのプロジェクトの画面にだけ含める（#8121）。フロントエンドはステータスバーに**安定サマリ**（`USAGE ⬡<週次%> ◇<週次%>`、回転なし）として常時表示する。フロント接続時（`FrontendReady`）に即時ポーリングを発火し、ページ読込直後の空表示を避ける。（一部置き換え、2026-12-25 に明記：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。取得した使用量を開いている画面へ送ることは有効。削除せず明記して残す）
- **FR-011**: ステータスバー USAGE への**ホバー**で、全情報を集約した単一ポップオーバーを表示する（クリックで開く別ウィンドウ/モーダルは設けない）。ポップオーバーは**プロバイダ別カード**で構成し、各カードに全窓（5h・週次・Opus/Sonnet 週次・code-review 週次）を使用率バー + % + リセット時刻で、加えて消費（FR-024）と 7 日スパークラインを表示する。カーソルをポップオーバーに移すと保持・スクロールできる。（廃止済み：設計正本 #7007 項目 138,151 の決定「ステータスバーの使用量ポップオーバー…いずれも作らない」により、この行のうち「ステータスバーの使用量ポップオーバー／簡易表示」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-012**: データ欠損・劣化時は該当プロバイダ行を残したまま状態理由を明示する（Claude 未 opt-in=`Enable in Settings`、Codex 未 session=`No data yet`、取得失敗=`Unavailable`、鮮度切れ=`stale <age>`）。
- **FR-013**: Claude / Codex のアカウント枠取得有効状態は gwt 設定（`~/.gwt/config.toml` の `[usage]`）に永続化し、`#[serde(default)]` による後方互換マイグレーションを伴う（旧設定・欠損は Codex=ON / Claude account=OFF（opt-in）に解決する）。
- **FR-014**: アカウント枠表示の対象は Codex と Claude Code のサブスク（OAuth）プールに限定し、API-key backend-override セッションや他エージェント種別は対象外として誤表示しない。

### per-session 使用状況（session footer）

- **FR-015**: gwt は各 agent session について、その `agent_session_id` から特定したローカルファイルを読み、モデル・累計入出力トークン・context window 残量概算・枠到達フラグを per-session 使用状況として構成する。
- **FR-016**: Codex の per-session は当該 session の `rollout-*.jsonl` の `total_token_usage`（input/cached/output/reasoning/total）と最終 `model` から構成する。
- **FR-017**: Claude Code の per-session は `~/.claude/projects/<encoded>/<agent_session_id>.jsonl` transcript の token usage 集計と最終 model から構成し、ローカル読取のみで opt-in を要しない。
- **FR-018**: context window 残量は モデル別 context 上限テーブルと現在 context トークンから概算 % を算出し、概算であることを UI 上明示する。上限不明モデルは残量 % を出さずトークン数のみ表示する。
- **FR-019**: per-session 使用状況は各 agent ペイン/カードに session footer として表示し、Claude Code フッター相当（モデル・トークン・context 残量・枠到達）に加え、当該プロバイダのアカウント枠コンパクトバッジ（5h/週次%）を併記した上位版の体裁で出す。
- **FR-020**: per-session footer は対象外 session（API-key backend / 他エージェント種別）には枠・context 情報を出さず、得られる範囲（例: トークンのみ）に留めるか非表示とし、誤表示しない。

### ホバーポップオーバー（単一サーフェスに集約）

- **FR-021**: gwt は別ウィンドウ/モーダルを設けず、ステータスバー USAGE のホバーポップオーバー1面に全情報を集約する: プロバイダ別カード（アカウント枠の全窓バー + リセット + 消費 + スパークライン）に続けて、全 agent セッションの一覧（セッション名 / プロバイダ / モデル / 累計トークン / context 残量 / 枠到達）を表示する。（廃止済み：設計正本 #7007 項目 138,151 の決定「ステータスバーの使用量ポップオーバー…いずれも作らない」により、この行のうち「ステータスバーの使用量ポップオーバー／簡易表示」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-022**: ポップオーバーは開いている間も live 更新され、カーソルを移すと保持・スクロールできる（hover で表示、leave で短い遅延後に閉じる）。クリック/タッチでも表示できる。（廃止済み：設計正本 #7007 項目 138,151 の決定「ステータスバーの使用量ポップオーバー…いずれも作らない」により、この行のうち「ステータスバーの使用量ポップオーバー／簡易表示」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-023**: セッション一覧は対象外 session（API-key backend / 他種別）を枠・context 情報なしの識別可能な表示に留め、誤表示しない。

### 消費（日・週、Consumption）

- **FR-024**: gwt はローカル session 履歴（Codex rollout の `token_count.last_token_usage`、Claude transcript の assistant `message.usage`）からイベント timestamp の **local 日付**で消費トークンを集計し、`input(uncached)` / `output` / `cached` の内訳で保持する（Codex: input=input−cached, cached=cached_input_tokens / Claude: input=input_tokens, cached=cache_read+cache_creation）。集計するのは、このパソコンに足した全アカウントの会話とする。Codex は全アカウントの会話が 1 か所にあり、Claude Code は足したアカウントごとに置き場が分かれるので、既定の置き場と、足した各アカウントの置き場を合わせて数える。会話の写しに同じ答えがある時は 1 回だけ数える。 Grok は、会話ごとの `updates.jsonl` が閉じた turn に書いた合計から、同じ形で集計する（usage/multi-account-pool-proxy AC-008）。記録が 1 つも無い時は、行を出さない。
- **FR-025**: 消費はプロバイダ別に **Today** と **This week** を内訳付きで表示する。This week は対象プロバイダの週次 rate-limit 窓（`weekly.resets_at − 7d`）に同期し、窓が無い場合は直近 7 日 rolling にフォールバックする。
- **FR-026**: 消費は**直近 7 日のミニ棒グラフ**（日別合計、当日ハイライト）で表示する。集計は直近 N 日のファイルに限定し、上限超過時は明示する（silent truncation 禁止）。重い走査のため poller 内で短期キャッシュし、強制更新時は即時再計算する。
- **FR-027**: アカウント枠の一時的な取得失敗（429 / 認証 / ネットワーク）は直前の good 値を `stale` 表示で維持し、表示を消さない（first-good が無い場合のみ劣化理由を出す）。Claude home は `CLAUDE_CONFIG_DIR` を尊重し、token は macOS では Keychain 優先・ファイル fallback とする。（一部置き換え、2026-12-29：token を読むことは無くした。`CLAUDE_CONFIG_DIR` を尊重することと、直前の値を保つことは変わらない。FR-056）

### アカウント識別子表示（2026-06-25 Follow-up）

- **FR-028**: `Usage & Limits` は、追加の外部通信を発生させずにローカル認証情報から取得できる範囲で、プロバイダ別カードにアカウント識別子（例: email または name）を表示する。Codex は `$CODEX_HOME/auth.json` の `tokens.id_token` から `email` 優先、なければ `name` を表示する。Claude Code は既存 credentials に表示可能な識別子がある場合のみ表示し、未 opt-in 時に Keychain 読取・外部通信を発生させない。ステータスバーの `USAGE` chip には識別子を表示しない。（2026-12-26 追記：`Usage & Limits` の項目は無くした。カードはアカウントの詳細に出す。）

### Fable 5 limit & usage credits（2026-07-09 Follow-up）

- **FR-029**: Claude アカウント枠 parse は Fable 週次制限を `WindowKind::FableWeekly`（wire: `fable_weekly`）として取り込み、Usage hover の Claude カードに「Fable weekly」バー（% + リセット時刻）として表示する。`/api/oauth/usage` 応答の (a) `seven_day_overage_included` キー、(b) `model_scoped[]` / server `limits[]` 由来 per-model weekly のどちらの形状で届いても写像できること。実装前に live レスポンス capture（T-080 ゲート）で実形状を確定し fixture 化する（mock 前提の投機実装禁止）。（読み替え、2026-12-29：Fable の週の枠は、Claude Code の答えの `weekly_scoped` で、モデルの名前が Fable の物から読む。FR-056）
- **FR-030**: `extra_usage` を parse して `ProviderUsage` に保持し（`#[serde(default)]` で後方互換）、Claude カードに Usage credits 行を表示する。enabled 時は utilization バー + used/limit + currency、absent / null / disabled 時は非表示または理由の明示に留め、既存の graceful degradation（FR-012）を壊さない。（明記、2026-12-29：Claude Code が渡す金額は、その通貨の小さい単位である（USD はセント、JPY は円。公式の `SDKUsageReport` の説明）。表示は通貨の桁に直す。通貨が分からない金額は `—` とする）
- **FR-031**: `model_context::context_limit` は `claude-fable-5` / `claude-mythos-5` に 1,000,000 を返す。既存の `[1m]` override と Claude 系 200,000 fallback は維持する。

### Safe Claude User-Agent Probe（2026-07-15 更新、Issue #3290）

- **FR-032**: `claude_user_agent` version probe は SPEC-1924 の process plan/executor を使用し、Usage domain に Windows resolver を実装しない。（読み替え、2026-12-29：User-Agent は作らない。版は、使用量を答えられる Claude Code かを見るために調べる。FR-056）
- **FR-033**: safe resolution、run、version parse のいずれかが失敗した場合、fabricated User-Agent または unsafe fallback で HTTP request を送らない。first-good 無しは Unavailable、last-good 有りは FR-027 の Stale に写像する。（読み替え、2026-12-29：gwt は HTTP の問い合わせをしない。版が分からない時は Claude Code を動かさない。FR-056）

### Status usage labels and severity（2026-08-30 Follow-up、Issue #3784）

- **FR-034**: status summary は provider ごとに可視 short label を付ける。Codex は `CX`、Claude Code は `CC` とし、未知 provider は決定的な短縮 fallback を使う。provider logo / Unicode symbol だけを識別子として使用しない。（廃止済み、2026-12-25 に明記：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。削除せず明記して残す）
- **FR-035**: status summary の代表値は、その provider の利用可能な window の最大 `used_percent` とする。window が無い劣化状態は既存の `off` / `—` / `n/a` を維持する。（Claude の aggregate については FR-6638-1 が supersede — 差異注記 2 を参照）（廃止済み、2026-12-25 に明記：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。削除せず明記して残す）
- **FR-036**: 代表値と popover bar の severity は normal（80% 未満）/ warning（80% 以上 95% 未満）/ danger（95% 以上または `limit_reached`）の同一境界で分類し、`--agent-*`、`--color-state-needs-input`、`--color-state-blocked` 等の Operator token のみで表現する。raw color literal を追加しない。（Claude の aggregate については FR-6638-1 が supersede — 差異注記 2 を参照）
- **FR-037**: status summary は 2 provider 以下なら全件、3 provider 以上なら severity 最大の 1 件 + `+N` に省略する。同順位は snapshot 順で安定させ、accessible label / title と popover の全件表示は省略しない。（廃止済み、2026-12-25 に明記：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。削除せず明記して残す）

### Account-bound quota recovery（2026-09-14 Follow-up、Issue #4256）

- **FR-038**: Store a non-secret account/credential fingerprint with usage and quota evidence. Prefer stable local account identity when available; a one-way credential fingerprint is permitted when identity is unavailable. Never persist or log tokens. Refreshes that preserve known identity do not constitute an account switch.
- **FR-039**: Codex freshness and relative resets use the actual token_count event timestamp, never the time the file was reread. Old or unattributable readings are stale/unknown and must not be labelled as fresh readings of the new account. Authentication changes invalidate previously cached readings; missing credentials must not serve the previous account cache. Claude continues to honor opt-in and its minimum network cadence.
- **FR-040**: Before Monitor launch admission, compare current local identity with persisted quota identity and reconcile any change using the existing durable release and Issue retry-hold cascade. A delayed observation explicitly belonging to a different identity cannot restore the previous hold. Preserve same-account and unrelated-provider holds.
- **FR-041**: quota_hold.list evidence includes its account fingerprint and a computed freshness state/age. Unknown timestamps and observations older than the existing usage staleness threshold are explicitly stale. Fresh, nonempty, non-limited windows observed after the hold release a contradicted hold automatically; no-data/error alone is not healthy evidence.

### Native refusal evidence and usable quota telemetry（Issue #5037）

- **FR-5037-1**: Form screen-based provider holds only from the CLI's own anchored refusal in a recognized response/prompt or rate-limit-options region. Quoted tool output, Board text, Markdown blocks, and another provider's wording must not form a hold, even when usage reports 100% or the screen persists.
- **FR-5037-2**: Preserve provider-reported usage percentages. A full subscription window alone does not prove access was refused when provider evidence says access/credits remain available. Account usage readers must honor the provider's refusal and credit/extra-usage availability rather than manufacturing a hard limit from any 100% window. Verify against the same local account and live operation; retain observation timestamps and existing authentication boundaries.
- **FR-5037-3**: Persist pane identity, recognized screen region and matched refusal pattern with hold evidence, visible through issue.monitor.quota_hold.list. Old evidence remains readable with unknown provenance, without inventing a match.

### Complete native refusal in real PTY acceptance（Issue #5178）

- **FR-5178-1**: The real PTY acceptance fixture must observe the complete native Claude refusal, including its usage-credits footer, before asserting quota Waiting. PTY reads may split the response between heading and footer.
- **FR-5178-2**: Force that split with a child/parent acknowledgement rather than scheduling sleeps. Preserve the existing settle window, provider identity, reset instant and waiting detail assertions.

### Phase 11: Claude Code のモデル別 Usage 常時表示（2026-11-01 追加）

- **FR-042**: provider grouping は Codex / Claude Code のまま維持する。Codex の CX ラベル、利用可能 window の最大値、劣化 token、severity、および実 provider が 3 件以上の既存省略規則は変更しない。Fable / Opus は Claude Code account に属するモデル週次枠として同じ CC グループ内に置く。
- **FR-043**: Claude Code account 行が存在するとき、CC グループ内に `Fable weekly <value>` と `Opus weekly <value>` を固定順（Fable、Opus）で同時に常時表示する。既存 wire の `fable_weekly` は Fable、`opus_weekly` は Opus へ 1 対 1 で対応させる。例示値が 20%/70% なら双方を表示し、最大値 70% だけで置換しない。狭幅の期間表記は `7d` へ短縮してよいが、Fable / Opus のモデル名は省略しない。（一部置き換え、2026-12-25 に明記：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。Fable と Opus の週の値を取り違えず、一方だけに替えないことは有効。削除せず明記して残す）
- **FR-044**: モデル枠の選択は account snapshot の window kind だけに基づく。selected pane、active session、per-session model/token、現在実行モデル、hover/focus の有無を値の選択条件に使わない。同じ account snapshot ならこれらの切替によって表示モデル・数値・順序は変化せず、新 snapshot 到着時に両値と詳細が同じデータから更新される。
- **FR-045**: モデル枠の missing / null / 非数値は、そのモデル名を残して `—` とし、accessible 説明では `not provided` 等の未提供状態を示す。空文字・null の数値変換や共通枠による穴埋めで 0% を生成しない。有効な実値 0% は 0% として表示する。Disabled / NoData / Unavailable は既存状態に沿った `off` / `—` / `n/a` と理由を保持する。last-good の Stale は得られたモデル値を維持し、`stale` と既存 age 情報を明示して fresh と区別する。account 状態が不明なら正常と断定しない。
- **FR-046**: 共通 `five_hour` / 全体 `weekly` / 他の window を Fable / Opus の週次値へ偽装しない。各モデル値・期間・得られる reset は同一 snapshot の hover 詳細と一致させる。provider 全体の severity は従来どおり全 window と既存 `limit_reached` から評価し、共通 5h/全体週次が 95% 以上・上限到達なら CC グループの警告と accessible 説明を維持する。個別モデルが 20% で共通枠が 100% でもモデルの数値は 20% のままにし、共通枠由来の警告であることを詳細/説明から識別できるようにする。100% 表示だけから新しい refusal/hold は作らない。（provider-warning の all-window 記述は FR-6638-1 が supersede — 差異注記 2 を参照）
- **FR-047**: 通常幅・狭幅ともモデル名とそれぞれの値を同時に可視とする。幅不足時は CC 内を複数行へ reflow し、必要な Usage セル/strip の高さを確保する。片方を hover/title だけへ移す、ローテーションする、モデル名を F/O へ略す、ellipsis/clip/横スクロールの先へ隠す方法では満たさない。通常 1440px・狭幅 768px・360CSSpx の Usage 表示と 200% 表示倍率を検証対象とし、他の status/navigation 領域との重なり・意図しない viewport overflow を防ぐ。（一部置き換え、2026-12-25 に明記：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。モデル名と値を隠さないことは、実行環境の画面に当てはめる。削除せず明記して残す）
- **FR-048**: accessible name/説明には Claude Code、Fable weekly と Opus weekly、それぞれの数値または状態、stale/共通枠警告の区別を含める。色だけに依存せず可視モデル名・期間・数値/状態で識別できること。既存 keyboard focus/詳細 popover 導線を維持し、dark/light とも既存 Operator semantic token と正常/警告/危険の閾値で表示する。（一部置き換え、2026-12-25 に明記：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。色だけに頼らず、名前、期間、値で分かることは、実行環境の画面に当てはめる。削除せず明記して残す）
- **FR-049**: 既存 ProviderUsage snapshot と既存 reader を再利用し、表示のために新 endpoint、追加 polling、認証・opt-in 変更、rate-limit/reset 操作、backend wire/schema 拡張を導入しない。実 provider payload に必要なモデル枠が存在するのに既存 parser が落とすことを一次証拠で確認できた場合だけ、秘密を除いた fixture・元 field から既存 window への mapping・既存型で足りない理由を記録して同 owner の計画へ反映してから最小修正を検討する。推測の `seven_day_fable` 等や共通値からの補完はしない。未提供枠を正しく未提供表示できることは、payload を得るための新たな資格情報同意や実起動を要求しない。

### Corrective addendum: account versus model scope（2026-11-01、Issue #6638）

- **FR-6638-1**: Claude account limit_reached and the CC aggregate headline/aggregate severity/selection use only FiveHour (five_hour) and Weekly (seven_day). A full OpusWeekly, SonnetWeekly or FableWeekly window alone must not mark the account as limit reached. Missing shared windows do not fabricate a zero value.
- **FR-6638-2**: Preserve every supplied model window, percentage and reset in the existing named detail rows, e.g. Fable weekly 100%. Codex aggregation, degraded/stale handling, OAuth opt-in/cadence, native refusal and quota admission/release policies remain untouched.
- **FR-6638-3**: Confirm the root cause with a safe live /api/oauth/usage projection and cover model-only full windows and genuine shared full windows in parser, frontend and headed dark/light acceptance checks.

### Codex のクレジット消費中表示（2026-11-10 追記）

- **FR-CX-CREDITS-1**: Codex の `rate_limits.credits`（`has_credits` / `unlimited` / `balance`）を読み取り、`ProviderUsage` に保持する（後方互換、欠落時は表示しない）。
- **FR-CX-CREDITS-2**: 週次または 5 時間枠が 100% で `has_credits=true` のとき、ステータスバーと Usage popover は「枠を使い切り、クレジットで稼働中」と区別して表示し、残高と直近の消費ペース（例: 1 時間あたり）を出す。`has_credits=false` で 100% のときだけ「Limit reached」と表示する。（廃止済み：設計正本 #7007 項目 138,151 の決定「ステータスバーの使用量ポップオーバー…いずれも作らない」により、この行のうち「ステータスバーの使用量ポップオーバー／簡易表示」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

### #7007 設計項目からの統合（2026-12-05、バッチ B9）

- **FR-050**: 使用量の表示は2種類を分ける。残量・制限の状態（使用率・リセット・制限状態）はプロバイダー側の枠の状態でアカウントに紐づくため、出すのはアカウントの行に一元化し、1アカウントにつき1か所だけにする。消費の内訳（誰がどれだけ使ったか）はエージェントや作業の側の情報であり、アカウントの行には出さない。アカウントの行では識別・サインイン状態と残量・制限の状態を分けて読める表示とし、ツール側の参照行（「使っているアカウント」表示）には使用率などの数値を繰り返し出さず、アカウントへの参照だけにする。（#7007 項目75）（読み替え、2026-12-25：「アカウントの行」は「実行環境の行」と読む（オーナー決定 2026-12-25、specs/gui/agents-and-environments-screens.md FR-001）。残量と制限の状態を 1 か所だけに出すことは変わらない）

### rollout 履歴の走査（2026-12-23、Issue #8136）

- **FR-051**: Codex の `sessions/` の走査は、リンク解決後に走査中の祖先ディレクトリと同一になるディレクトリへは降りない。一律の深さ上限は設けず、深い履歴と祖先へ戻らない共有リンクは走査する。走査中のディレクトリを識別できない場所では、通常のディレクトリの走査を続け、`sessions/` より下のリンクへは降りない。
- **FR-052**: 担当の端末の画面から、Claude Code の上限とサインイン切れを読む。今の版（2.1.358 で実物を確かめた）は、上限を入力欄の下に「Usage limit reached · limit resets <時刻>」と出し、サインイン切れを「Please run /login · API Error: 401 …」か「Login expired · Please run /login」などと出す。前の版の出し方も読み続ける。入力欄の上に出る上限の文は、道具の出力と見分けが付かないので、それだけでは上限としない。
- **FR-053**: 上限が終わると、今の Claude Code は決まった文を自分に打って続きを始める。この文を人の発言と読まない。PM の会話には出さず、PM に質疑の報告を求めない。
- **FR-054**（上限で止まったという判定。オーナーの発言 2026-12-27「何のツールでも、100％で且つ止まっている判定は必要かと」「止まった時に、理由をもとに適切な処理を流す感じ」）: 担当が上限で止まったと決めるのは、担当が止まった時だけとする。動いている間は、使用量が 100 % でも、画面に前の断りの文が残っていても、何も決めない（Codex は、始めたターンの終わりまで続く）。
  1. 止まったと見るのは、フックがターンの終わりか返事待ちを伝えた時、Claude Code が `StopFailure` を伝えた時、プロセスが終わった時とする。合図の無い時は、画面に「esc to interrupt」が無く、断りの文が立ち続けた時とする（100 % と読めていれば 10 秒、ほかは 2 分）。断りの文の下に担当の答えやツールの実行が出たら、その文は終わった物とする。
  2. 止まった時に、ツールの断りの文と、担当が動いているアカウントの使用量を合わせて決める。100 %（モデル別の枠を含む）か、提供元が上限に達したと言う時は、上限とする。使用量が読めない、断りより 10 分を超えて前に読んだ値しか無い、断りより前に読んだ 95 % 以上の値しか無い、断りの文が gwt の読めない枠を名指ししている、のどれかなら、断りの文だけで上限とする。
  3. 100 % でないと分かっている時は、上限とは別の理由で止まった物として、理由を示して待つ。解除まで待つ扱いにも、別のアカウントへ移すこともしない。断りの文が無い時は、100 % でも上限で止まったとはしない。
  4. Claude Code が `StopFailure` で、上限（`rate_limit`）のために止まったと伝えた時は、それを断りとする。文が gwt の知らない物でも、どのモデルにも共通の枠（5 時間、週の全体）が 100 % と読めていれば上限とする。モデル別の枠だけが 100 % の時と、戻る時刻を過ぎた値しか無い時は、知らない文から上限とは決めない。混雑の断り（HTTP のエラーの番号が付いた物、「temporarily limiting requests」「Request rejected (429)」）は、100 % でも上限としない。断りの文に戻る時刻が無い時は、100 % の共通の枠の戻る時刻を使う。上限の時に Claude Code が開く選択画面（待つ、追加のお金を払う）が閉じるのを待たずに決める。この画面が開いている間、gwt は何も打たない。断りを伝えられていない時の、お金の選択は、今までどおり人を待つ。
  5. 上限の記録は、アカウントごとに新しい物で置き換える。新しい断りに戻る時刻が無い時は、前の記録の戻る時刻がまだ先なら、その時刻を残す。
  新しい作業をどこで始めるか、PM が早めに移るかは、この判定とは別に、使用量だけで決める（specs/monitor/launch-resolver.md FR-020・FR-026・FR-030・FR-032）。
- **FR-055**（上限が来そうな時期の見込み。オーナーの発言 2026-12-29「現状のペースだといつ頃にリミットが来そうかの予測も表示対象にしてほしい」）: 契約の枠ごとに、今のペースが続くと、戻る時刻より前に上限になりそうかを、その枠の使った割合と戻る時刻のすぐ下に出す。
  1. ペースは、枠の長さの 5 分の 1（長くても 24 時間）の間に、使った割合がどれだけ増えたかで測る。5 時間の枠では直近の 1 時間、週の枠では直近の 24 時間になる。それだけ前の記録が無い時は、枠の始まり（戻る時刻から枠の長さを引いた時刻、0 %）から測る。使用量を読んでいない間（gwt の画面が 1 つも開いていない間）があっても、測る長さは変えない。測り始めの時刻の割合は、その前と後の記録から割り出す。
  2. 出す答えは 5 つとする。上限になりそうな時期。戻る時刻まで持つ。戻る時刻の頃に上限に近い。まだ早くて分からない。しばらく使っていないので見込めない（測る長さの間に 1 ポイントも増えていない時。休みの後のペースは、休みからは分からない）。割合の丸め（1 ポイント）とペースの揺れ（1 割）を見込んでも答えが変わらない時だけ、時期か「持つ」を出す。測れた間が、測る長さの 3 分の 1 に満たない時は、まだ早いとする。
  3. 時期は目安として、細かい時刻では言わない。5 時間以内は 10 分、24 時間以内は 1 時間の単位で、早い方へ丸める。それより先は、日付と、その日の時間帯だけを言う。10 分以内は、まもなくと言う。
  4. 次の時は、見込みを出さない。もう上限になっている（共通の枠が 100 % か、提供元が上限と言う）。まだ使っていない。割合、戻る時刻、枠の長さのどれかを読めない。読んだ値が、測る長さの 3 分の 1 より古い。戻る時刻を過ぎた。
  5. 戻る時刻が変わった時と、サインインしている人が変わった時は、前の記録を使わない。戻る時刻より前に割合が減った時（提供元のリセット）は、そこから測り直す。
  6. 見込みは、表示と、ブーストのゲージと、ブーストを聞くかどうか（specs/monitor/boost.md FR-002・FR-003）だけに使う。担当の人数、アカウントの選び方と切り替え、上限で止まったという判定（FR-054）は変えない。このために使用量を取りに行く回数を増やさない（FR-006・FR-007）。
  7. 測るための記録は、この端末に、アカウントの枠ごとに、時刻と割合だけを 14 件まで残す。書くのは、5 時間の枠で 5 分に 1 回、週の枠で 2 時間に 1 回までとする。戻る時刻を過ぎた枠の記録は消す。サインインの情報、メールアドレス、名前は書かない。
- **FR-056**（Claude Code の枠は、Claude Code 自身に聞く。2026-12-29）: Claude のアカウント枠は、Claude Code が公式に渡す数字だけから読む。
  1. アカウントごとの `CLAUDE_CONFIG_DIR` で、インストール済みの Claude Code に `/usage` を聞き、答えの `usage_report`（公式の Agent SDK の `SDKUsageReport`。形は experimental で、変わることがある）を読む。`session` を 5 時間の窓、`weekly_all` を週次窓、モデルだけに効く `weekly_scoped` を、Fable・Opus・Sonnet の週の枠に対応付ける。知らない枠は出さない。
  2. サインインは Claude Code が行う。gwt は、使用量のためにサインインの情報（token、Keychain の中身）を読まず、Anthropic に自分では問い合わせない。
  3. 聞く時は、モデルを動かさず、会話を残さず、人のフック・プラグイン・MCP サーバーを動かさない。場所は、プロジェクトの無い gwt の空のフォルダーとする。答えは、使用量の表示に使う数字のほかは記録しない。
  4. 聞くのは、FR-007 の 2 つの時と、FR-006 の間隔に従う。15 秒で答えが無ければ待つのをやめ、動いているツールは、サインインの更新の途中で止めないように、自分で終わるまで（長くて 90 秒）置く。追加の利用の形だけが読めない時は、枠は読む。
  5. 数字の無い答えは、新しい値としない。前に読めた値を、読めた時刻つきの `stale` で出し、無ければ理由を出す。分からない枠を 0 % や空きと見なさない。契約のサインインではないと分かった時、サインインしている人が替わった時は、前の値を出さない。
  6. `/usage` の答えに数字の付く版（2.1.273）より前の Claude Code には聞かず、要る版を理由に出す。その間も、上限に当たったことは画面の知らせから読む（FR-052）。
- **FR-057**（Codex の枠は、手元の記録が古い時、Codex 自身に聞く。オーナーの発言 2026-12-29「Codexの弱みはどうやって解消する？」）: Codex の枠は、FR-002 の記録に加えて、Codex の公式の app-server の `account/rateLimits/read` の答えからも読む。
  1. 出すのは、記録と答えのうち、新しい方とする。どちらも、読めた時刻を持つ（FR-039）。
  2. 聞くのは、手元の数字が 3 分より古い時、読めた時刻が分からない時、枠の戻る時刻を過ぎた時だけとし、同じアカウントには 3 分に 1 回までとする。人が読み直しを頼んだ時は、すぐ聞く。担当が動いている間は、その記録が新しいので聞かない。始める前の照合（FR-007 の (2)）も、この数字で行う。
  3. FR-007 は変わらない。画面がつながっていない間は、聞かない。
  4. アカウントごとの `CODEX_HOME` で、インストール済みの Codex を動かし、答えを受け取ると終わらせる。会話もモデルも始めず、プラグインを動かさない。gwt の環境変数のうち、鍵は渡さず、proxy と証明書の指定は渡す。サインインは Codex が行い、gwt は枠のためにサインインの情報を渡さない。
  5. 答えが無い時は、手元の記録を、読めた時刻つきで出す。聞いている間にサインインが替わった時は、答えを捨てる。待つ時間は FR-056 の 4 と同じとする。前に聞いたツールがまだ動いている間は、同じアカウントには、人が頼んだ時も、もう1つ動かさない（Claude Code も同じ）。
  6. サインインの情報がファイルに無い（OS の鍵束に置いた）Codex は、誰の枠か分からないので、これまでどおり `No data yet` とする。

## 受け入れ基準

- **AC-001**: シナリオ 1（アカウント枠の pill）の期待結果を満たす。（一部置き換え、2026-12-27 に明記：画面の下の帯に使用量の印と、押して開く詳細は置かず、契約の枠ごとの使った割合と戻る時刻は、アカウントの画面の行に出す。FR-010 の置き換え、specs/core/tools-and-accounts.md FR-025）
- **AC-002**: シナリオ 2（Claude アカウント枠 opt-in）の期待結果を満たす。
- **AC-003**: シナリオ 3（per-session footer（上位版））の期待結果を満たす。（一部置き換え、2026-12-27 に明記：端末の下の帯には出さず、モデル、トークン、会話の残りはタスクの画面の「Session details」に出す。specs/gui/task-conversation-screen.md FR-022）
- **AC-004**: シナリオ 4（劣化表示）の期待結果を満たす。
- **AC-005**: シナリオ 5（GUI クローズ時停止）の期待結果を満たす。
- **AC-006**: シナリオ 6（使用量一覧）の期待結果を満たす。（廃止、2026-12-27 に明記：使用量だけの窓は作らず、契約の枠はアカウントの画面の行に、作業ごとの値はタスクの画面の「Session details」に出す。FR-021 の廃止、specs/core/tools-and-accounts.md FR-025、specs/gui/task-conversation-screen.md FR-022）
- **AC-007**: シナリオ 7（Fable weekly バー）の期待結果を満たす。
- **AC-008**: シナリオ 8（Usage credits 行）の期待結果を満たす。
- **AC-009**: シナリオ 9（Fable セッションの context 残量）の期待結果を満たす。
- **AC-010**: シナリオ 10（Safe Claude User-Agent Probe）の期待結果を満たす。
- **AC-011**: シナリオ 11（Provider label）の期待結果を満たす。（廃止、2026-12-27 に明記：画面の下の帯に使用量のまとめを置かないので、会社の短い名前も出さず、アカウントの画面の行に会社と製品の名前を出す。FR-034 の廃止、specs/core/tools-and-accounts.md FR-025）
- **AC-012**: シナリオ 12（代表値と severity）の期待結果を満たす。
- **AC-013**: シナリオ 13（3 provider 以上の省略）の期待結果を満たす。（廃止、2026-12-27 に明記：画面の下の帯に使用量のまとめを置かないので、1 件と `+N` に省く形も無く、アカウントの画面に全部を 1 行ずつ出す。FR-037 の廃止、specs/core/tools-and-accounts.md FR-025）
- **AC-014**: シナリオ 14（単一詳細面の維持）の期待結果を満たす。（廃止、2026-12-27 に明記：画面の下の帯のまとめと、そこから開く小さな詳細は作らず、使った割合と戻る時刻はアカウントの画面の行に出す。FR-011・FR-022 の廃止、specs/core/tools-and-accounts.md FR-025）
- **AC-015**: `cargo test -p gwt-core --all-features` の usage パーサ / 状態機械テストが GREEN（アカウント枠 Codex: 両 reset スキーマ・null(exec)・ファイル不在・最新ファイル選択 / Claude: 全窓・部分窓・opus null・非 200）（原典 成功基準）。
- **AC-016**: `cargo test -p gwt-core --all-features` の per-session テストが GREEN（Codex `total_token_usage` 集計、Claude transcript 集計、モデル context 上限テーブル、上限未知モデルの残量非表示）（原典 成功基準）。
- **AC-017**: `cargo test -p gwt --all-features` の protocol/event 契約テストとポーラー間隔テスト（Claude アカウント枠 ≥ 180s、GUI 切断で停止）が GREEN（原典 成功基準）。
- **AC-018**: `cargo clippy --all-targets --all-features -- -D warnings` が警告ゼロ、`cargo fmt --check` が差分なし（原典 成功基準）。
- **AC-019**: `cargo test -p gwt-core --all-features` の Consumption テストが GREEN（イベント→local 日付バケット、内訳算出、week_start 境界、空シリーズ）。`cargo test -p gwt --bin gwt` の poller テスト（force-refresh、provider mapping、active 判定、cached-fallback）が GREEN（原典 成功基準）。
- **AC-020**: gwt-verify（WebView 視覚, `--mode pre-pr`）: gwt 起動 → ステータスバーに安定サマリ `USAGE ⬡% ◇%` → ホバーで集約ポップオーバー（Codex/Claude のカード: 5h/週次バー + リセット + 消費 Today/Week 内訳 + 7 日スパークライン、Sessions 一覧）をユーザー視覚確認 `confirmed`（原典 成功基準）。（廃止済み：設計正本 #7007 項目 138,151 の決定「ステータスバーの使用量ポップオーバー…いずれも作らない」により、この行のうち「ステータスバーの使用量ポップオーバー／簡易表示」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-021**: frontend contract test が `CX` / `CC`、記号廃止、最大 window 代表値、79/80/94/95 境界、`limit_reached`、3 provider 以上の `+N`、accessible full summary、popover reset 時刻を固定する（原典 2026-08-30 follow-up 成功基準）。（廃止済み、2026-12-25 に明記：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。削除せず明記して残す）
- **AC-022**: frontend contract / embedded web test が変更 CSS の Operator token 使用と raw color literal 非追加を固定する（原典 2026-08-30 follow-up 成功基準）。
- **AC-023**: headed Chromium で dark / light の両 theme、normal / warning / danger、2 provider / 3 provider 以上、hover / click popover を確認し、console / page error がない。User Verification Result が `confirmed` になるまで PR を create / update しない（原典 2026-08-30 follow-up 成功基準）。（廃止済み、2026-12-25 に明記：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。削除せず明記して残す）
- **AC-4256-1**: Authentication switch fixtures invalidate the old account usage/reset and durable provider/Issue retry holds, including persistence/reload.（Issue #4256、原典 ID を保持）
- **AC-4256-2**: Evidence exposes fingerprint and actual observation age; rereading an unchanged rollout does not advance freshness or a relative reset deadline.（Issue #4256、原典 ID を保持）
- **AC-4256-3**: A newer usable observation releases the same-account hold; older/unknown observations and another provider do not do so.（Issue #4256、原典 ID を保持）（一部置き換え、2026-12-27 に明記：使用量の新しい値が良くても、断られた記録は解かず、人が解いた時、アカウントが替わった時、戻る時刻が来た時に解く（古い値や、ほかの会社の値で解かないことは有効）。specs/monitor/launch-profile-candidate-pool.md の #4908 の追補）
- **AC-4256-4**: Relevant regression tests, cargo test -p gwt-core -p gwt --all-features, cargo clippy --all-targets --all-features -- -D warnings, and required headed UI verification pass.（Issue #4256、原典 ID を保持）
- **AC-042**: Given account A has a provider quota hold, when local authentication changes to account B, the next usage poll / Monitor scan invalidates A usage/reset and records a durable release that also clears the matching Issue retry holds. A newer usable observation for the same account releases a contradicted hold through the same path.（Issue #4256 の User scenario、元は ID なし、転記時に付番）
- **AC-5037-1**: Native refusal positives and the incident/tool/Board/code-block negatives pass at parser and runtime entrypoints.（Issue #5037、原典 ID を保持）
- **AC-5037-2**: Correct the proven telemetry causes, preserve raw percentages, and record same-account observation/operation evidence. Historical Claude evidence is investigated independently rather than assuming the Codex cause applies.（Issue #5037、原典 ID を保持。2026-10-06 の PM 裁定により、実証済みの Codex 側原因の修正で充足し、Claude 側は一次証拠なしに推測で変更しない）
- **AC-5037-3**: Evidence roundtrip and quota list projection expose window, region and pattern; legacy evidence parses without these new optional fields.（Issue #5037、原典 ID を保持）
- **AC-5037-4**: This slice's requirements, plan, task state and delivery evidence are synchronized.（Issue #5037、原典 ID を保持）
- **AC-043**: Given the Oct 5 Board quotation of "You've hit your weekly limit · resets Oct 8, 6am" appears in a Codex agent's output, even with full usage telemetry, no candidate or provider hold is created. A genuine CLI refusal in its own response/options region is still detected.（Issue #5037 の Acceptance scenario、元は ID なし、転記時に付番）
- **AC-5178-1**: Record a local develop-based RED reproduction and establish whether the test or production contract is wrong.（Issue #5178、原典 ID を保持）
- **AC-5178-2**: Correct only the proven side, preserving native-refusal authentication and existing assertions.（Issue #5178、原典 ID を保持）
- **AC-5178-3**: The develop-based full Rust workspace nextest matrix is GREEN, with no additional combination regression.（Issue #5178、原典 ID を保持）
- **AC-044**: Given a live PTY has rendered only the Claude weekly-limit heading, no quota candidate/hold forms. When the child is acknowledged and the complete usage-credits footer is rendered, the original settle-window and Waiting assertions pass.（Issue #5178 の Acceptance scenario、元は ID なし、転記時に付番）
- **AC-029**: live T-080 で観測した raw limits[].weekly_scoped の Fable window/reset、および既存 SPEC の legacy/model_scoped 形を重複なく取り込み Fable weekly と表示する。（Phase 8、原典 ID を保持）
- **AC-030**: optional extra_usage を保持し、enabled 時のバー・used/limit・currency、nullable 値と absent/null/disabled の表示を検証する。実アカウントの credits は disabled、enabled は確認済み schema の fixture で検証。（Phase 8、原典 ID を保持）
- **AC-031**: claude-fable-5 / claude-mythos-5 は 1M、既存 explicit1M / Claude200k / unknown fallback は維持。（Phase 8、原典 ID を保持）
- **AC-032**: 旧 snapshot の serde 互換と credits-only の cache/cooldown/failed-refresh 維持を検証する。（Phase 8、原典 ID を保持）
- **AC-033**: checkout+fresh HOME の実 headed dark/light により機能 assertion と console/page error ゼロを確認する。（Phase 8、原典 ID を保持）
- **AC-034**: (US-11, FR-042/FR-043) Codex と Claude Code、Fable20%・Opus70% を含む snapshot で、CX の既存集約と CC 内の `Fable weekly 20%` / `Opus weekly 70%` が hover 前から同時に見え、モデルが provider 件数へ加算されない。(visual)（Phase 11、原典 ID を保持）（一部置き換え、2026-12-27 に明記：画面の下の帯に CX と CC の欄は常に出さず、Fable と Opus の週の値は、アカウントの画面の行に別々に出す。FR-043 の一部置き換え）
- **AC-035**: (US-11, FR-044) 同じ account snapshot で active pane/session/model を Fable→Opus→Codex へ切替え、hover/focus 無し・focus 有りを比較しても両モデル名・値・順序が変わらない。次の snapshot で一方の値だけを変えると対応するモデルだけが更新され、詳細も一致する。（Phase 11、原典 ID を保持）（一部置き換え、2026-12-27 に明記：比べる場所は画面の下の帯ではなく、アカウントの画面の行である（見ている担当やモデルを替えても、Fable と Opus の値と順が変わらないことは有効）。FR-043 の一部置き換え、FR-044）
- **AC-036**: (US-11, FR-045) Fable0%/Opus 欠損、Fable 欠損/Opus0%、両枠欠損、null/非数値、Disabled/NoData/Unavailable、last-good Stale を検証し、実 0% と未提供/取得不能を区別し、stale 値を fresh にも 0% にも捏造しない。（Phase 11、原典 ID を保持）
- **AC-037**: (US-11, FR-046) 共通 5h100%・全体週次 95%・Fable20%・Opus70% 等でモデル値を保持したまま CC 全体の既存警告を示す。hover 詳細の各モデル kind/value/reset と常時表示が一致し、reset 欠損を捏造せず、quota/refusal/admission の契約を変更しない。（Phase 11、原典 ID を保持）
- **AC-038**: (US-11, FR-042/FR-046) Codex 最大 window、劣化 token、79/80/94/95 境界、limit_reached、既存 3+provider selection/安定順/全件 accessible summary の回帰を検証する。CC が選択されたときは両モデルが残る。（Phase 11、原典 ID を保持）（一部置き換え、2026-12-27 に明記：画面の下の帯のまとめが無いので、CX と CC の代表の値と、3 社以上を省く形は当てはまらない（上限と、読めない値の見分け方は有効）。FR-035・FR-037 の廃止、FR-043 の一部置き換え）
- **AC-039**: (US-11, FR-047) 1440/768/360CSSpx と 200% 表示倍率で両モデル名・期間・値/状態が同時に見え、重なり/clip/ellipsis/横スクロールによる隠蔽がない。reflow しても popover trigger、他の status/navigation 領域、更新時のレイアウトが機能する。(visual)（Phase 11、原典 ID を保持）（一部置き換え、2026-12-25 に明記：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。FR-047 の注記のとおりに読む。削除せず明記して残す）
- **AC-040**: (US-11, FR-048) dark/light の実 headed browser で、モデルごとの通常/警告/危険/未提供/stale 表示、accessible name、keyboard 導線、可視 focus、既存 popover/reset を機能 assertion で確認し、console/page error をゼロとする。screenshot/trace と Agent Visual Check を保存し、実ユーザー確認が無い場合はその結果を作らない。(visual)（Phase 11、原典 ID を保持）
- **AC-041**: (US-11, FR-049) 新規 backend schema/polling/auth/quota 変更がないこと、または実 payload 一次証拠がある最小 mapping 変更の根拠と回帰検証を確認する。今回 source HEAD に一致する fresh canonical verification、独立 review、必須 CI/coverage、配送先への source 包含を確認して初めて追加 slice を完了とし、旧 PR/旧 PASS を新 slice の実績へ転用しない。（Phase 11、原典 ID を保持）
- **AC-6638-1**: Only shared Claude windows determine account limit_reached and the CC aggregate headline; model-only 100% does not produce an account-wide limit.（Issue #6638、原典 ID を保持）
- **AC-6638-2**: Named model detail retains a full model window and its reset while shared-limit positive and degraded/unknown/Codex behavior remain correct.（Issue #6638、原典 ID を保持）
- **AC-6638-3**: Safe actual response evidence records the full window without credentials or account identifiers.（Issue #6638、原典 ID を保持）
- **AC-6638-4**: Focused unit/DOM tests and isolated headed dark/light assertions pass in fresh canonical verification; the source is merged and contained by origin/develop before delivery is declared.（Issue #6638、原典 ID を保持）
- **AC-CX-CREDITS-1**: 週次 100% かつ `has_credits=true` の応答を入力にすると、ステータスバーは `CX 100%` 単独ではなく、クレジット稼働中であることと残高を示す。`has_credits=false` の応答では従来どおり Limit reached を示す。両方を fixture テストで検証する。（原典 ID を保持）（読み替え、2026-12-25：画面の下の帯に、使用量の常設のまとめは置かない（ポップオーバーは #7007 項目151、帯の中身は裁定39 と、オーナーが 2026-12-25 に「この形で作る」とした全体のモック）。使った割合と戻る時刻は、実行環境の画面の行に出す。後継は specs/gui/agents-and-environments-screens.md FR-002。「ステータスバー」は、実行環境の画面の行と読む。クレジットで動いていることと残高を示すことは有効）
- **AC-CX-CREDITS-2**: Usage popover の Codex カードに、クレジット残高と、直近の観測から求めた 1 時間あたりの消費量が表示される。観測が 1 点しかないときは消費量を出さない。（原典 ID を保持）（廃止済み：設計正本 #7007 項目 138,151 の決定「ステータスバーの使用量ポップオーバー…いずれも作らない」により、この行のうち「ステータスバーの使用量ポップオーバー／簡易表示」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-CX-CREDITS-3**: 実 headed の dark / light で、クレジット稼働中の表示の証跡を残す。（原典 ID を保持）

### #7007 設計項目からの統合（2026-12-05、バッチ B9）

- **AC-024**: アカウントの行に残量・制限の状態（使用率・リセット・制限状態）が一元化して表示され、消費の内訳はアカウントの行に出ない。ツール側の参照行には使用率などの数値が繰り返し表示されず、アカウントへの参照だけが出る。（検証方法：アカウント画面とツール側の参照行の表示確認）（#7007 項目75）

### rollout 履歴の走査（2026-12-23、Issue #8136）

- **AC-045**: `sessions/` 内に祖先へ戻るシンボリックリンクがあっても、各 rollout は 1 回だけ列挙され、走査が終わる。深い階層の rollout と、祖先へ戻らない共有リンク先の rollout は列挙される。ディレクトリを識別できない場所でも、通常のディレクトリの rollout は列挙され、祖先へ戻るリンクは再訪しない。
- **AC-046**: エージェントの画面に残った制限の表示は、書かれたリセットの時刻を過ぎたら制限として扱わない。年の無い日付は現在に最も近い年と読む。時刻だけの表示は、今日のこれからの時刻か、日付をまたぐ直前なら翌日の時刻と読み、それ以外は過ぎた時刻と読む。リセットの時刻を読み取れない表示は、これまでどおり制限として扱う。
- **AC-047**: 画面が 1 つもつながっていない間は、予約済みの Issue の起動の前の照合があっても、使用量を取りに行く通信と資格情報の読み取りが 0 回である。照合は、最後に読めた値とその時刻で行われる。画面がつながっている間の照合でも、Claude への問い合わせの間隔は 180 秒を下回らない。（検証方法：自動テスト）（FR-006・FR-007）
- **AC-048**: 既定のアカウントと、足した Claude Code のアカウントの両方に会話がある時、Today と This week と日別の数は、両方の合計になる。2 つの置き場に写しがある答えは 1 回だけ数える。前の版で既定の置き場への参照になっているアカウントの分は、2 重に数えない。（検証方法：Rust の単体テスト）（FR-024）
- **AC-049**: 2.1.358 の画面をそのまま入れると、上限は戻る時刻と一緒に、サインイン切れはサインイン切れとして読まれる。同じ文が道具の出力や返事の引用にある時と、戻る時刻を過ぎた時は読まれない。（FR-052。検証方法：自動テスト）
- **AC-050**: 上限の後の決まった文だけの発言は、人の発言に数えない。人の言葉が付いていれば数える。（FR-053。検証方法：自動テスト）
- **AC-051**: Codex と Claude Code のどちらでも、100 % で断りの文が画面にあっても、動いている間は止まったと出さず、アカウントも担当も替えない。止まると上限とし、1 回だけ替える。100 % でないと読めている時に断られて止まったら、上限とせず理由を出す。読めない枠の断りは上限とする。ほかのアカウントの使用量では決めない。決めた上限は、ほかのアカウントの使用量が届いても消えない。（FR-054。検証方法：自動テスト）
- **AC-052**: 週の枠を 24 時間で 24 ポイント使い、残りが 40 % で、戻るまで 3 日ある時は、およそ 40 時間後の時期が出る。同じ残りで、24 時間に 4 ポイントしか使っていない時は、戻る時刻まで持つと出る。始まりから長く休み、直近の 24 時間だけ速く使った枠では、始まりからの平均ではなく、直近のペースで出る。使用量を 2 日半読んでいなかった後も、その間で薄めずに出る。丸 1 日使っていない枠では、「持つ」ではなく、見込めないと出る。（FR-055 の 1・2。検証方法：自動テスト）
- **AC-053**: 枠が始まってすぐの時は、まだ早いと出る。上限、使っていない、割合か戻る時刻を読めない、読み取りが古い、のどれでも、時期は出ない。戻る時刻をまたいだ時と、サインインが替わった時は、前の枠や前の人の記録から時期を出さない。（FR-055 の 2・4・5。検証方法：自動テスト）
- **AC-054**: 見込みが変わっても、使用量を見る側（上限の扱いと `issue.monitor.status` の記録）に渡る値は変わらない。記録のファイルには、時刻と割合と枠の名前、アカウントの番号だけがあり、メールアドレスと名前、サインインの情報が無い。gwt を開き直しても、前の記録から続けて測る。（FR-055 の 6・7。検証方法：自動テスト）
- **AC-055**: 見込みは、アカウントの一覧の行と詳細の両方で、枠ごとに、戻る時刻のすぐ下に出る。明るい色と暗い色、幅 1280px と 390px で、読めて、はみ出さない。（FR-055。検証方法：画面のテストと、画面の見た目の確認）
- **AC-056**: Claude のアカウント枠を有効にすると、足したアカウントごとに、そのアカウントの Claude Code の答えから、5 時間、週の全体、モデル別の週の枠が、使った割合と戻る時刻つきで出る。別の人のサインインに替わった時と、聞いている間に替わった時は、前の人の数字が出ない。（検証方法：自動テスト、本物のアカウントでの確認）（FR-056）
- **AC-057**: Claude Code が数字の無い答えを返す、または答えない時は、前に読めた値が、読めた時刻からの経過つきの `stale` で残る。数字を答えない古い版には聞かず、要る版が理由に出る。（検証方法：自動テスト）（FR-056）
- **AC-058**: Claude Code 2.1.358 の上限の選択画面（「Stop and wait for limit to reset」「Add funds to continue with usage credits」）が開いたままでも、断りの知らせが届くとすぐ上限とし、ほかのアカウントへ移る。移る先が無ければ、上限で止まっている事を今までどおり人に知らせる。選択画面には、gwt は Enter も数字も文も打たない。選択画面の文が変わっても同じ。混雑の断りと、断りの無いお金の選択では、移らずに今までどおりにする。（FR-054 の 4。検証方法：自動テスト）
- **AC-059**: Codex を動かしていない間も、画面を開いていれば、アカウントごとの枠が、読んでから 3 分あまりより古くならない。枠の戻る時刻を過ぎると、次の読み取りで、新しい枠の数字に替わる。聞いた後に、Codex のプロセスが残らない。（検証方法：自動テスト、本物のアカウントでの確認）（FR-057）
- **AC-060**: 戻る時刻つきの上限を記録した後に、時刻の無い断りが来ても、戻る時刻は残り、そのアカウントでは新しい担当もレビューも始まらない。時刻を過ぎた後の、時刻の無い断りでは、前の時刻を使わない。（FR-054 の 5。検証方法：自動テスト）

## 非機能要件

なし（原典に非機能要件の節はない。ポーリング間隔の下限は FR-006、severity の token 制約は FR-036 が担う）。

## 依存仕様

- Operator Design System（`operator-design-system`、#2356）：status bar の design owner。
- Server URL Surface（`server-url-surface`、#2785）：status bar の隣接 surface。
- エージェント色分け（`agent-color-coding`、#2133）：agent 種別の表示規約。
- ランタイムデーモン（`runtime-daemon`、#2077）：runtime の owner。
- 通知・エラーバス（`notification-error-bus`、#1924）：FR-032 の process plan/executor の owner。

## 設計

原典の Related Artifacts と優先関係の記録：

- Reference code: `crates/gwt-agent/src/detect.rs`, `crates/gwt-agent/src/session.rs`（`agent_session_id`）, `crates/gwt/src/protocol.rs`, `crates/gwt/src/app_runtime/mod.rs`, `crates/gwt/web/{index.html,operator-shell.js,app.js,socket-receive-dispatcher.js,styles/components.css}`
- External reference: Anthropic Rate limits / OAuth usage（未文書化 `/api/oauth/usage`）, OpenAI Codex config-reference（`rollout-*.jsonl` の `token_count.rate_limits` / `total_token_usage`）
- Phase 11 と既存契約の優先関係（原典の表「既存契約／Phase 11での扱い」を行ごとに原文で転記）：
  - FR-029 / AC-029: Fable weeklyを既存hoverカードへ表示 → 配送済みとして維持する。詳細は引き続きモデル枠とresetを示す。新FR-043が常時表示を追加するため、hoverで見られるだけでは新ACを充足しない。
  - FR-034: CX / CCのprovider識別 → 維持する。Fable / Opusを新providerや新accountとして扱わない。
  - FR-035 / 受け入れ12: provider内の最大windowを1代表値にする → Codexと対象外providerの従来集約は維持する。Claude Codeの可視数値については新FR-043〜FR-046が優先し、1つの最大値だけを2モデルの代わりに表示しない。既存の全windowに基づく警告評価は維持する。
  - FR-036: 80% / 95% / limit_reached → 閾値・Operator token・provider全体の警告を維持する。モデル値のseverityと共通枠由来のprovider警告を区別し、他枠の100%をモデル値へ転記しない。
  - FR-037 / 受け入れ13: 実provider数による3+省略 → 実provider数と既存selectionを維持する。2モデルをprovider数へ加算しない。CCが表示される場合はその中の両モデルを欠落させない。Codex / Claude Codeの通常2provider表示では両モデルが常時可視である。
  - FR-011 / FR-021〜FR-023 / 受け入れ14 → 同一popover、既存全window・reset・消費・session表示と操作導線を維持する。専用Usage窓やmodalを再導入しない。
  - FR-027 / FR-038〜FR-041 / FR-5037-* → stale・account境界・provider refusalの意味を維持する。表示の変更によってquota hold、admission、reset/release policyを変更しない。
- 2026-08-30 follow-up の Edge Cases（原典）：`used_percent` は表示前に 0〜100 へ clamp し、非数値 window は代表値候補から除外する。provider の全 window が非数値または欠損の場合は劣化 token を表示し、warning / danger を付けない。ただし `limit_reached` は danger を優先する。3 provider 以上で省略した provider に danger がある場合、最も高い代表値または `limit_reached` の provider を status strip に残す。provider 名・window 名・reset 時刻は既存 popover の全件表示を維持し、status strip の省略で情報を失わせない。
- Issue #5037 の AC-5037-2 scope ruling（PM Board、2026-10-06）：AC-5037-2 は実証済みの Codex 側原因（null provider refusal と利用可能 credits があるのに full subscription usage から refusal を合成していた）の修正で充足する。報告された 100% は保持し、account reader を per-session reader の明示 refusal signal に合わせる。Claude の 2026-10-05 raw response は入手不能であり、推論で Claude を変更しない。The current same-account live API and poller agree. Record the historical evidence limit and recurrence capture procedure in the PR/Issue; any recurrence with primary evidence is separate work.

## 変更履歴

- v7 r1（2026-12-26、#7007）：意味変更。FR-024 で、消費を、足した Claude Code のアカウントの会話も合わせて数えることにし、AC-048 を足した。これまでは既定のアカウントの分だけだった。
- v4 r1（2026-12-24、#2970）：意味変更。AC-046 を追加。リセットを過ぎた制限の表示を、翌日や翌年の制限と読み替えて席を止め続けないようにする。
- v1（2026-12-04、#8148）：Issue #2970 から転記。シナリオと成功基準へ AC 番号を付番し（AC-001〜AC-023）、原典 ID の AC 群（AC-029〜AC-041、Issue 番号付き AC 群）はそのまま保持した。UI 正本の popover 集約（差異注記 1）、#6638 addendum による supersede（差異注記 2）、#3784 AC-6〜8 の対象外精算（差異注記 3）を記録した。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B9 として、項目75（使用量の2種類の分離とアカウントの行への一元化）を統合し、FR-050・AC-024 を追記した。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-08、#8149）：原典（Issue #2970 のコメント 6814524941・6814525264）と照合し直した。原典にあって仕様に無かった ID なしの受け入れシナリオ 3 件（Issue #4256 の User scenario、Issue #5037・#5178 の Acceptance scenario）を AC-042〜AC-044 として原文で足した。あわせて、対象外に Issue #4256 の 1 項目を足し、目的の US-11 に落ちていた 1 文を戻し、設計の「Phase 11 と既存契約の優先関係」を要約から原典の表 7 行の原文へ差し替え、AC-5037-2 scope ruling の末尾 2 文を足した。差し替えた要件・受け入れ基準は無い。
- v3 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 6 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-011、FR-021、FR-022、FR-CX-CREDITS-2、AC-020、AC-CX-CREDITS-2。文面は変えていない。
- v3 r2（2026-12-23、#8136）：祖先へ戻るシンボリックリンクで rollout の走査が終わらない不具合の修正に合わせ、FR-051 と AC-045 を足した。
- v4 r1（2026-12-24、#8121）：意味変更。FR-010 で、過去のセッションの行を送る先を、そのプロジェクトの画面だけにした。長く使った端末では過去の行が 1 万件になり、30 秒ごとに全画面へ送っていた。
- v5 r1（2026-12-25、#8149）：意味変更。FR-007 に、使用量を取りに行く主体（gwtd）と、取りに行く 2 つの時を加え、AC-047 を足した。2026-12-13 の推奨案の採用（裁定27）と、2026-12-23 のオーナー裁定（裁定83）の反映。
- v5 r2（2026-12-25、#9051）：FR-007 の注記を、gwtd が使用量を集める形を既定オフで入れたことに合わせた。決まりは変えていない。
- v6 r1（2026-12-25、#7007）：意味変更。下の帯の使用量のまとめと、「アカウントの行」という置き場所が無くなったことを、FR-010・FR-034・FR-035・FR-037・FR-043・FR-047・FR-048・FR-050 と AC-021・AC-023・AC-039・AC-CX-CREDITS-1 に明記した。元の文面は変えていない。
- v7 r2（2026-12-26、#7007、全体のモックとの比べ直し）：設定の Usage & Limits を無くし、アカウントの詳細へ寄せたことを、FR-009・FR-028 に書いた。
- v8 r1（2026-12-26、#7007）：意味変更。今の Claude Code の上限とサインイン切れの出し方を読むこと（FR-052、AC-049）と、上限の後に自分で打つ文を人の発言と読まないこと（FR-053、AC-050）を足した。出し方が変わっていて、どちらも読めなくなっていたため。
- v8 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 10 件に、置き換えの印を付けた（廃止 4 件：AC-006、AC-011、AC-013、AC-014。一部置き換え 6 件：AC-001、AC-003、AC-4256-3、AC-034、AC-035、AC-038）。文面は変えていない。
- v9 r1（2026-12-27、#8149）：意味変更。FR-024 の集計に Grok を足した。
- v10 r1（2026-12-27、オーナーの発言）：意味変更。上限で止まったと決めるのを、止まった時だけにし、使用量と合わせて決める（FR-054、AC-051）。Codex が 100 % を超えて続けている間に、画面に残った断りの文で止まったと取り違え、別のアカウントや担当へ移すことがあったため。
- v11 r1（2026-12-29、オーナーの発言）：意味変更。今のペースだと上限がいつ頃来そうかの見込みを、枠ごとに戻る時刻のそばに出すこと（FR-055、AC-052〜AC-055）を足した。
- v12 r1（2026-12-29、#2970）：意味変更。Claude のアカウント枠を、gwt がサインインの情報で問い合わせる形から、Claude Code が公式に渡す数字を読む形に変えた（FR-056、AC-056・AC-057）。FR-004・FR-005 を置き換え、FR-006・FR-009・FR-027・FR-029・FR-032・FR-033 に読み替えを明記した。元の文面は変えていない。
- v12 r2（2026-12-29、#2970）：明記。Usage credits の金額は、通貨の小さい単位で届くので、通貨の桁に直して出す（FR-030）。
- v13 r1（2026-12-29）：意味変更。Claude Code が上限と伝えた時は、選択画面が閉じるのを待たずに決めることを足した（FR-054 の 4、AC-058）。本物の上限の試しで、新しい選択画面を「お金の選択」と見て、画面が閉じるまでの約 1 分、ほかのアカウントへ移らなかったため。
- v14 r1（2026-12-29、#2970）：意味変更。Codex の枠を、手元の記録が古い時に、Codex 自身にも聞く（FR-057、AC-059）。FR-056 の 4 に、待つのをやめた後のツールの扱いと、追加の利用が読めない時を足した。
- v15 r2（2026-12-30、#9052）：意味は変えない。FR-054 の参照先を、くじの決まり（specs/monitor/launch-resolver.md FR-030・FR-032）に合わせた。
- v15 r1（2026-12-30）：意味変更。時刻の無い断りで、先にある戻る時刻を消さないことを足した（FR-054 の 5、AC-060）。前は消えて、上限のアカウントでレビューが始まっていた。
- v16 r1（2026-12-30）：意味変更。上限の見込みを、ブーストのゲージと、ブーストを聞くかどうかにも使ってよいとした（FR-055 の 6）。担当の人数、アカウント、上限の判定には、今までどおり使わない。
