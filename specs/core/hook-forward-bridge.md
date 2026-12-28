---
id: hook-forward-bridge
title: Hook Forward Bridge — CLI hook relay・session mapping・runtime event 変換
area: core
version: 5
revision: 1
status: current
depends_on:
  - gwt-cli
  - runtime-daemon
issues:
  - 2022
supersedes_issues:
  - 2022
---

# Hook Forward Bridge — CLI hook relay・session mapping・runtime event 変換

> 転記注記: 原典は Issue #2022 の本文格納型 SPEC（spec=本文、tasks=本文、plan=コメント ID 4414022962、data-model=コメント ID 4414023082、research=コメント ID 4414023022、quickstart=コメント ID 4414023152。Issue 作成 2026-04-15、最終更新 2026-05-10、コメントはいずれも 2026-05-10 投稿）。原典の題名は「SPEC: gwt hook forward のローカル転送先と登録契約」。FR-001〜FR-010 は原典の ID と文面を保持する（FR-009・FR-010 は原典の「2026-04-20 更新: Runtime owner の切り出し先」の追加機能要件）。原典に ID 付きの受け入れ基準（AC）の節はないため、成功基準 SC-001〜SC-005 を番号順に AC-001〜AC-005 へ対応づけて原典の文面で転記した（SC-005 は 2026-04-20 更新の追加成功基準）。原典の NFR-001〜NFR-003 は NF-001〜NF-003 へ対応づけて原典の文面で転記した。原典の成功基準にチェック欄はない。原典の「Background」と「2026-04-20 更新」の背景は目的と対象範囲へ、「User Stories」（US-1〜US-3 と各 Acceptance Scenarios）と「Edge Cases」は振る舞いへ、plan の「Architecture Design」と data-model は設計へ転記した。原典に独立した対象外の節と用語の節はないため「なし」と明記する。原典の tasks、research、quickstart、plan の設計以外の節は転記対象外。状態注記: Issue は completed でクローズ（2026-05-10）。原典の tasks は全件チェック済みで、完了コメント（ID 4414832121）は PR #2609 の develop へのマージを記録している。

## 目的と対象範囲

SPEC-1942 では `gwt hook forward` を enum と stub handler だけ実装し、managed hook registration table には登録しない状態で止めている。そのため forward は現時点では dead code であり、registration target を定義する owner SPEC が別途必要である。

現行の gwt GUI は loopback 上の embedded axum server と `/ws` を使って native WebView と browser access の両方へ同じ backend event を配信している。forward hook の follow-up では、この既存 backend を再利用し、hook 側から arbitrary remote endpoint へ直接送る設計は取らない。

本 follow-up SPEC の目的は、`gwt hook forward` をどの hook event に登録するか、どの local transport で backend へ渡すか、失敗時にどこまで fail-open にするかを固定し、settings regeneration・migration・GUI live bridge を同じ owner で扱えるようにすることにある。

2026-04-20 更新（Runtime owner の切り出し先）: `SPEC-2077` を新設し、`gwtd` 常駐プロセス、daemon bootstrap、runtime owner、bundle update との接続を統合 owner とした。`SPEC-2022` は forward payload、registration、loopback-only / fail-open 契約を引き続き持つが、runtime 実行 owner 自体は `SPEC-2077` に委譲する。

## 対象外

なし（原典に独立した対象外の節はない。対象外に当たる内容は、原典では FR-001 と FR-010 が要件として定めている）。

## 用語

なし（原典に用語の節はない）。

## 振る舞い

### US-1: GUI/browser client が hook event を同じ live source として受け取れる (P0)

As a GUI/browser user, I want hook events from gwt-launched Claude/Codex sessions to reach the embedded backend in real time, so that native WebView and browser clients observe the same live session events without polling files.

Acceptance Scenarios:

1. Given gwt から起動した Claude/Codex session がある, when SessionStart または Bash tool call が発生する, then backend は forward event を受理し既存 `/ws` channel で frontend clients へ配信する。
2. Given 同じ project を native app と browser で同時に開いている, when hook event が届く, then 両方の client は同じ backend-originated event stream を受け取る。

### US-2: forward bridge は local-only かつ fail-open である (P0)

As a maintainer, I want `gwt hook forward` to use a loopback-only authenticated transport and to fail open on delivery problems, so that hook execution never depends on arbitrary remote network reachability.

Acceptance Scenarios:

1. Given forward target が未設定または stale である, when `gwt hook forward` が呼ばれる, then hook は tool call を block せず exit 0 で終了し、backend delivery failure は診断ログだけに残る。
2. Given forward target が loopback 以外の host を指す, when gwt が registration または delivery を評価する, then その target は無効として扱われ remote egress は発生しない。

### US-3: managed hook registration と migration を一つの契約に揃える (P1)

As a maintainer, I want the registration table, settings regeneration, and managed-command migration rules for `hook forward` to be defined together, so that enabling forward does not create duplicate or drifting hook entries across Claude/Codex configs.

Acceptance Scenarios:

1. Given follow-up implementation が `hook forward` rows を managed registration table に追加する, when settings を再生成する, then `.claude/settings.local.json` と `.codex/hooks.json` は forward entry を一貫した command 形状で持つ。
2. Given 既存 worktree の hook 設定に旧 managed shape または forward 未登録状態がある, when regeneration が走る, then gwt-managed entries は重複せず現在の registration contract に収束する。

### Edge Cases

- embedded server の port/token が GUI restart で変わり、agent session 側が stale な forward target を持つ。
- 複数の GUI/browser client が同じ project を監視しており、backend が 1 回の hook event を fan-out する必要がある。
- Claude/Codex が gwt 外から起動され、`GWT_HOOK_FORWARD_URL` などの registration env を持たない。
- hook payload に command text や tool input が含まれるため、forward endpoint 側でサイズ制限と redaction 境界が必要になる。
- PreToolUse / PostToolUse / Stop が短時間に連続し、到着順と観測順が厳密一致しない可能性がある。

## 機能要件

- **FR-001**: forward registration target は gwt embedded server が提供する loopback-only HTTP POST endpoint とし、arbitrary remote URL、raw WebSocket target、named pipe / unix socket は本 SPEC の対象外とする。
- **FR-002**: gwt launcher は gwt 管理 session に対して `GWT_HOOK_FORWARD_URL` と `GWT_HOOK_FORWARD_TOKEN` を注入し、これらが存在しない session では `gwt hook forward` は silent no-op を維持する。
- **FR-003**: managed hook registration table は `SessionStart`、`UserPromptSubmit`、`PreToolUse`、`PostToolUse`、`Stop` に対する `hook forward` row を owner contract として定義し、`settings_local::managed_hooks` と同一 change set で更新されなければならない。
- **FR-004**: forward payload は少なくとも hook event 名、session ID、発生時刻、source runtime、元の hook input から UI 判断に必要な情報を保持し、backend はその payload を internal backend event に正規化する。
- **FR-005**: backend endpoint は loopback listener 上で bearer token を検証し、受理した forward payload を既存 `/ws` fan-out 経路へ橋渡しする。forward のためだけに第二の browser transport を導入してはならない。
- **FR-006**: delivery failure、timeout、connection refusal、4xx/5xx、payload validation error は fail-open とし、hook process は exit 0 を返す。retry は行わず、診断情報はローカルログへ出す。（一部置き換え、2026-12-25 に明記：「retry は行わず」は、セッションの開始のときの送信には当てはまらない。後継は FR-011。失敗しても hook process を失敗させないことは有効。削除せず明記して残す）
- **FR-007**: managed command 検出と migration gate は新しい `hook forward` command 形状を gwt-managed と認識し、再生成時に duplicate entry や stale entry を残してはならない。
- **FR-008**: README と operator-facing docs では、forward bridge が gwt-launched GUI session でのみ自動有効化されること、非 gwt session では no-op のままであることを明記しなければならない。
- **FR-009**: `gwt hook forward` の daemon lifecycle、runtime owner、single live source への統合は `SPEC-2077` の owner boundary に従わなければならない。
- **FR-010**: 本 SPEC は forward payload shape、registration table、fail-open transport 契約に集中し、bundle update や daemon bootstrap を own してはならない。
- **FR-011**: 1 回の送信の待ちは 500 ミリ秒までとする。セッションの開始のときの送信に限り、失敗したら短い間隔で送り直し、送り直しを含めて全体で 1 秒までとする。プロンプトの送信のときのフックでは、全体の時間の上限の中で 25 ミリ秒までとする。時間が過ぎたら諦め、フックは成功として終わる。（現行の実装の動作。`crates/gwt/src/daemon_runtime.rs`、Issue #4740・#5542）
- **FR-012**: フックは、会話の状態（動いている、手が空いた）を送る前に、届けたい最新の1つを、その会話の記録に書く。届いたら消し、届かなかった物は残す。プロジェクトの実行の持ち主（gwtd）は、「動いている」と見せている担当のフックが10秒静かなたびに、この記録を見る。届いていない状態があれば、届いたのと同じに扱い、記録から消し、拾ったことをログに書く。ただし、拾った状態が「動いている」なら、扱わずに消す。もうそう見せていて、扱い直すと、その後に画面から見つけた許可待ちやサインイン切れが見えなくなるため。フックが送っている間は触らない。届いていない状態が無ければ、見せている状態は変えない（長い道具や長い考えの途中かもしれない）。
- **FR-013**: エラーで終わったターンの知らせ（`StopFailure`）も、FR-012 と同じ記録に、状態とは別に残す。届いたら消す。その後に同じ会話のほかのフックが来たら、担当はまた動いているので、届いていなくても消す（担当の横で動くコマンドの知らせは、動いた印としない）。残っていれば、持ち主が FR-012 と同じ時に見て、残っている状態の後に1回だけ扱う。持ち主は、もう聞いた同じ知らせと、その後に担当が動いたと聞いている古い知らせを扱わない。契約の上限かどうかの決め方は変えない（specs/usage/provider-usage-and-rate-limits.md FR-054）。

## 受け入れ基準

- **AC-001**: gwt から起動した Claude/Codex session で hook event が発生すると、frontend は filesystem polling なしで backend-originated live event を観測できる（検証方法：原典 SC-001）。
- **AC-002**: forward target が未設定または無効でも、Claude/Codex の tool call は hook failure で中断されない（検証方法：原典 SC-002）。
- **AC-003**: Claude/Codex hook config の再生成は `hook forward` entry を重複なく維持し、managed migration と registration table が一致する（検証方法：原典 SC-003）。
- **AC-004**: SPEC-1942 の Hook Registration Table は、この follow-up 実装で `hook forward` row を追加する owner SPEC 参照先として置き換えられる（検証方法：原典 SC-004）。
- **AC-005**: `SPEC-2022` と `SPEC-2077` の責務分界が artifact 上で明示され、forward bridge の runtime owner が曖昧でない（検証方法：原典 SC-005）。
- **AC-006**: 受け手が応答しないとき、セッションの開始の送信は 1 秒以内に、ほかの送信は 500 ミリ秒以内に諦め、フックは成功として終わる（検証方法：自動テスト。FR-011）。
- **AC-007**: ターンの終わりを知らせるフックがどれも届かなくても、担当はいつまでも「動いている」に見えない。全体の PM のターンの終わりが届かなかった時も、各プロジェクトの答えが全体の PM に渡り、Home の会話に出る。（検証方法：自動テストと、通しの試験。FR-012）
- **AC-008**: エラーで終わったターンの知らせが届かなくても、「動いている」と見せていた担当は、その理由とともに待機中になる。同じ知らせが2回着いても、待っている1回の続けは伸びず、増えない。担当がまた動いた後に古い知らせが着いても、止まったとはしない。（検証方法：自動テスト。FR-013）

## 非機能要件

- **NF-001**: forward delivery attempt は short-lived hook で扱えるレイテンシに収め、既定 timeout は 100ms 以下を目標とする（原典 NFR-001）。（置き換え、2026-12-25 に明記：100ms の目標は、負荷の高い端末で届くはずの送信を落とすため、FR-011 の値に改めた（Issue #4740・#5542）。短い時間で終える方針は有効。削除せず明記して残す）
- **NF-002**: forward bridge は loopback-only とし、remote network egress を既定動作に含めてはならない（原典 NFR-002）。
- **NF-003**: native WebView と browser access は同じ backend event source を共有し、forward bridge の有無で client 間のイベント整合性が分岐してはならない（原典 NFR-003）。

## 依存仕様

- gwt CLI（`gwt-cli`、Issue #1942）: 原典の SPEC-1942。`gwt hook forward` を enum と stub handler だけ実装した先行 SPEC で、その Hook Registration Table は本仕様を `hook forward` row の owner SPEC 参照先とする（AC-004）。
- ランタイムデーモン（`runtime-daemon`、Issue #2077）: 原典の SPEC-2077。`gwtd` 常駐プロセス、daemon bootstrap、runtime owner、bundle update との接続の統合 owner（FR-009、FR-010、AC-005）。

## 設計

原典の plan（コメント ID 4414022962）の「Architecture Design」と、data-model（コメント ID 4414023082）を転記する。

### Components

- Forward hook command: drains hook stdin, parses opportunistically, and returns success for malformed or missing payloads.
- Event dispatcher: invokes runtime-state, forward, coordination-event, policy, reminder, and skill stop-check handlers in a predictable order per hook event.
- Runtime bridge: normalizes hook input into a `RuntimeHookEvent` and delivers it to the configured target when present.
- Embedded server endpoint: accepts `POST /internal/hook-live` on loopback and authorizes with bearer token.
- Managed hook generator: adds and migrates `hook forward` rows for Claude/Codex hook events.

### Interfaces

- `gwt hook forward` and `gwtd hook forward` remain outward-facing commands and exit 0 on delivery failure.
- `GWT_HOOK_FORWARD_URL` and `GWT_HOOK_FORWARD_TOKEN` are injected only for gwt-launched sessions with a live endpoint.
- `POST /internal/hook-live` accepts normalized runtime hook events and fans out through the existing backend-originated event stream.
- Managed hook settings must not embed the endpoint URL or token in static config; they are runtime environment values.

### Sequences

- Managed launch: gwt starts embedded server -> creates loopback URL/token -> injects env vars into the agent session -> managed hooks call `gwt hook forward`.
- Hook event: runtime invokes hook -> dispatcher calls forward -> forward normalizes payload -> delivery to loopback endpoint succeeds or fails open -> backend broadcasts to `/ws` clients.
- Stale target: endpoint is missing, unreachable, non-loopback, or unauthorized -> diagnostics record failure -> hook command still exits 0.
- Migration: settings regeneration recognizes legacy/missing forward rows and converges to the current managed command shape without duplicates.

### Data Model

- **HookForwardTarget**: Runtime-only target containing a loopback HTTP URL and bearer token. Invariants: The URL must point to a local gwt-controlled endpoint. The token is injected through environment variables and is not persisted in hook settings.
- **ForwardHookPayload**: The original hook input plus normalized event metadata such as event kind, session ID, source runtime, timestamp, and sanitized context needed by the UI. Invariants: Malformed payloads must not cause blocking hook failure. Payload normalization must preserve enough context for backend-originated live events.
- **RuntimeHookEvent**: The backend event shape delivered to the embedded server and fanned out to GUI/browser clients. Invariants: The event is emitted through the existing backend live stream. Event delivery failure is diagnostic-only for the hook process.
- **ManagedForwardHookEntry**: A generated Claude/Codex hook row that invokes `gwt hook forward` through the configured gwt binary path. Invariants: The command shape is recognized as gwt-managed. Regeneration converges missing or legacy entries without duplicates.

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2022 から転記。2026-05-10 の completion reconciliation で CLI hook entry・daemon forward・session 解決と破棄・runtime event 変換・GUI 表示・重複排除・通知ファイル補完経路・契約テストが検証済み。2026-04-20 の runtime 分割（#2077）で FR-009 / FR-010 の実装責務が移管された旨を注記した。
- v2 r1（2026-12-08、#8149）：機能要件・受け入れ基準ほかを原典（Issue #2022 の本文。設計は plan のコメント 4414022962 と data-model のコメント 4414023082）から転記し直した。v1 の文面は、番号は原典と同じだが内容が原典と異なっていた（FR-001〜FR-010、AC-001〜AC-005、NF-001〜NF-003 の全件と、目的と対象範囲・対象外・用語・振る舞い・依存仕様・設計）。
- v3 r1（2026-12-25、#8149）：意味変更。送信の待ちと送り直しの値を現行の実装に合わせ、FR-011・AC-006 を足した。FR-006・NF-001 に置き換えを明記した。
- v4 r1（2026-12-28）：意味変更。届かなかった状態を、持ち主が記録から拾うことを FR-012 に、AC-007 とともに足した。1回届かないだけで PM がずっと「動いている」に見え、待っている知らせが渡らなくなっていた。
- v5 r1（2026-12-29）：意味変更。エラーで終わったターンの知らせも記録に残し、届かなければ拾うことを FR-013 に、AC-008 とともに足した。届かないと、止まった理由が分からないまま「動いている」に見えていた。
