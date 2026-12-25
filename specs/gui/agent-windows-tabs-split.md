---
id: agent-windows-tabs-split
title: エージェント窓を自由配置キャンバスからタブ／分割へ（Works / Agents 面の分離と共通名簿化を含む）
area: gui
version: 34
revision: 1
status: current
depends_on:
  - issue-kanban-queue-surface
  - agent-tier-auto-selection
  - issue-window-primary-surface
issues:
  - 4777
  - 8530
  - 8533
supersedes_issues:
  - 4777
---

# エージェント窓を自由配置キャンバスからタブ／分割へ（Works / Agents 面の分離と共通名簿化を含む）

> 転記注記: 原典は Issue #4777 のコメント格納型 SPEC（2026-11-16 再投稿の 4 部、コメント ID 6919194962／6919195504／6919195972／6919196346、約 202,000 字）。本文は節インデックスのみで仕様実体はコメント側にある。原典は FR を持たず受け入れ基準（AC-1〜AC-88、AC-83a／83b／83c）で構成されるため、基底の規範文（背景の「守る性質」2 件と言語方針）から FR-001〜FR-003 を転記時に付番した（MIGRATION.md の付番対応表に記録）。FR-6749・FR-SI1／FR-SI2・FR-NRP1／FR-NRP2 は原典 ID を保持する。原典 AC-1〜AC-88 を AC-001〜AC-088 へ対応づけ、AC-83a〜AC-83c は原典 ID を保持した（原典のチェック欄は持ち越さない）。番号の再利用: 原典では 2026-11-09 のユーザー追補 2 件が AC-44／AC-45／AC-46 と AC-85／AC-86／AC-87／AC-88 を別の内容で再利用している。改番せず、出典（節名）を併記して区別する。改訂関係: AC-002 は 2026-10-24 改訂で縦リストへ置き換えられ、AC-010（Columns 保存）は同改訂で取り下げ、AC-003 のタブは Agents 面では使わないことになった。AC-041／AC-055 のうち Issue Settings で担当者や優先度を選ぶ部分は 2026-11-09 追補で廃止され、AC-068 は 2026-11-10 改訂で「名前は共有、担当は排他にしない」へ書き換えられた。状態注記: Issue は open（再オープン済み）。原典で未チェックのままの AC は AC-025〜AC-027、AC-043、AC-053〜AC-060、AC-066〜AC-082（AC-078〜AC-080 は #6749 裁定で未チェックへ戻された）、添付節の AC-085〜AC-088、2026-11-09 追補の AC-44〜AC-46 と AC-85〜AC-88 であり、本仕様は改訂が継続中である。

## 目的と対象範囲

エージェント窓の自由配置キャンバスを、タブ／分割とアプリが配置を決める一覧面へ置き換える（ユーザー、2026-09-29）。守るべき性質は 2 つあり、片方だけでは失敗である。(1) 走っているエージェントが全部動いていることが、ぱっと見で分かる。(2) そのうえで、ウィンドウを自由な座標に置き、その配置をユーザーが覚えることは捨てる。自由配置は「全部見える」を実現する手段の 1 つでしかなく、目的ではない。配置をアプリが決めても「全部見える」は達成できる。加えて、UI の読み取れなさ（「段」や「あなた」等の表示の意味が分からない）に対し、ホバーとキーボードフォーカスで説明を出すことを含む。その後の再オープン群で、Agents 面のリスト形式化、Works 面と Agents 名簿の分離、名簿の gwt 全体共通化、登録メンバーの実行設定編集、担当割り当ての規則までが本仕様の範囲に取り込まれた。

## 対象外

- Issue 本文と受け入れ基準の閲覧（issue-kanban-queue-surface の AC-023 で扱う）
- 段（tier）の決定ロジック（agent-tier-auto-selection）
- Kanban の列構成そのもの（issue-kanban-queue-surface）
- primary guard/resolver/registry/UI/schema/migration・profile順序や設定、live/history、Work/ECR、LC修復、既Windows受入を変更しない。原c21未push・f351 Windows FAIL/restore UNKNOWN/旧期限は保持。根拠はT-23 plan/tasks、ROコメント6565609116、PM c405dc2b。CLEARは本有限計画の準備だけで、実装開始や親AC完了ではない。（原典「Out of Scope / Related Artifacts」の本文）
- No new cache/store/permission/generation mechanism, blanket refresh prohibition, Rust lifecycle or snapshot/parser rewrite, R1/VI3 hunk changes, whole-parent acceptance, branch/worktree creation, new Work/ECR, authority regeneration or wait-cap reset. Explicit live empty, unknown/unavailable, foreign-project, Session/incarnation replacement and stale observations keep their existing guards. Retained presentation is never new process or input authority. Initial mount/unfit terminal, real resize, pending output/refresh, snapshot restoration, readonly previews, input/focus/scroll and owned cleanup remain required.（補完 2026-12-10：原典 spec コメント 6919195972 134 行、「T4 Works reactivation continuity — bounded owner addendum (2026-11-01)」の「Non-goals / untouched:」段落）
- 新timer/watchdog/永続operation ledger/query/automaticretry/一般Input refactor/transportbackpressure再実装、PM17AC/26tasks大feature。Related artifacts reference-only: closed3315/PR3333/779faa0(v9.70)、SPEC2012 FR075/077 SC022/031、SPEC2359既transport。既Primary4777はPM明示裁定で保持し新Issueを作らない。過去3315のlossy terminal event機序が再発したとは断定せず、今回のsend/owner ACK/target/UI retirement機序を区別する。（補完 2026-12-10：原典 spec コメント 6919195972 223 行、「受け入れ基準 — 有限添付 Queued 修復」の「Out of Scope:」段落。直前の ID は AC-88）
- UI、各memberのtool自動変更、通常割当のprimary方針、権限や容量、親SPECの他AC/Windows復元、別ownerのPA未配信source。変更境界はschedule.rs/issue_monitor.rs/必要時tiers.rsのみ。既存記録の過去PASSを今回の変更後PASSに流用しない。（補完 2026-12-10：原典 spec コメント 6919195972 261 行、「Issue #6749: 明示予約先の固定toolによる起動（PM be9391bc、2026-11-07反映）」の「Out of Scope:」段落。直前の ID は FR-6749）
- re-enabling legacy Codex booleans, changing provider/model/native binary to obtain green, weakening admission/Host authority, changing timeouts/retries/skips, altering other agents' Fast behavior, and Windows headed proof. Keep parent SPEC4777 OPEN and unrelated unproven AC unchecked.（補完 2026-12-10：原典 spec コメント 6919196346 25 行、「Codex explicit speed and owner admission interoperability (2026-11-12 amendme」の「Out of scope:」段落。直前の ID は AC-SI1）
- forcing CSI3J, replacing provider/model/version, artificial resize or viewport changes, relaxed counts/deadlines/retries, product renderer changes without a demonstrated defect, general ANSI parser/framework, general human PM workflow proof, a complete historical duplication diagnosis, and Windows headed proof. Parent4777 remains OPEN and other unproven AC stay unchecked.（補完 2026-12-10：原典 spec コメント 6919196346 46 行、「Native renderer reentry paint completion (2026-11-12 amendment)」の「Out of scope:」段落。直前の ID は AC-NRP1）

## 用語

- **Works 面**: 画面での名前は「Monitor」（モック v4）。動作中の作業（走っている全エージェント）を 1 エージェント = 1 行で表示する面
- **Agents 面**: エージェント名簿（登録メンバー）を表示・管理する面。gwt 全体で共通の名簿
- **surface**: レールで選択する表示面（PM 面 / Shell 面 / Works 面 / Agents 面等）。各面は開く対象を独立に選べる
- **休止（Resting）**: 廃止済み（#7775 / PR #7818 により撤去。PM 裁定 2026-12-19）。旧定義：名簿に登録されたまま無効化されている状態。登録・履歴・保存設定は保持される

## 振る舞い

- Kanban の Active 列の各カードが担当エージェントの最新出力を数行そのまま表示し、走っている launch が複数あればすべてが同時に見える。
- エージェントのウィンドウはタブとして開け、切り替えとクローズができる。クローズは画面を閉じるだけで、エージェントを停止させてはならない。閉じたタブは同じエージェントを再度開ける。
- 編集領域は 2 つに分割でき、各面は開く対象を独立に選べ、同じ対象を両面で開ける。（置き換え、2026-12-25、#7007、オーナー決定：画面の 2 分割はやめ、面は 1 つにする。端末を並べて見るのは Monitor の「Side by side」（AC-121）で行う）
- Works 面で行を選ぶとそのエージェントの端末が全画面で開き、入力は各エージェント自身の入力欄へそのまま打つ（gwt 独自の送信欄は持たない）。
- Agents 面では登録メンバーの名前・tool・model・推論レベル等をその場で編集でき、変更は次の新規起動から適用される。
- ユーザーとして、Issuesを選んだら独立したIssue一覧・Kanbanを見たい。Project Settingsでは設定内容を扱いたい。（原典「User Story T24-US1」のユーザーストーリー）
- User Stories: T25-US1=人物の登録・名前/保存設定のinline編集、T25-US2=PM eligibility/選択/引継ぎ、T25-US3=既存Works全情報を保つ承認構成、T25-US4=Work Board全履歴/返信/未読/PM横断read、T25-US5=実catalog/互換移行/実processと保存/live/historyの区別。（原典「T25 approved UX integration / 6410787337」の「User Stories:」の段落）

## 機能要件

- **FR-001**: 走っているエージェントが全部動いていることが、ぱっと見で分かる表示を保つ（元は ID なし、転記時に付番。原典 背景の「守る」性質）。
- **FR-002**: ウィンドウの自由配置は捨て、配置はアプリが決める。ユーザーは座標を指定しない（元は ID なし、転記時に付番。原典 背景の「捨てる」性質）。
- **FR-003**: 製品の文言は英語とする。モックの日本語は検討用であり、実装時に英語文言を確定する（元は ID なし、転記時に付番。原典 参照節）。
- **FR-6749**: AssignedByYou 予約から exact pending delivery への引継ぎも含め、admission と手動/Auto の profile 解決が同じ member の登録 tool を尊重する。別 tool や未選択 member へ自動 fallback せず、host、busy、pending claim/delivery、switch pin、permission、quota の既存防御を維持する。schema、UI、registry、pool 設定や順序を変更しない（Issue #6749）。
- **FR-SI1**: selected-member と requested-tier の freshness check は、Codex の legacy generic fast_mode を wizard と同じ実効 false へ正規化する。明示的な codex_speed、model、reasoning、runtime target と既存の owner/claim fence は厳密比較を保ち、実際の stale 設定と speed 変更は拒否する。他のエージェントの Fast 契約は保持する（2026-11-12 amendment）。
- **FR-SI2**: the shared saved core may retain the legacy boolean as compatibility data; it alone never activates Codex Fast. Explicit shared speed must reach persisted Session launch_args and actual provider argv. Do not assume Session has a separately serialized codex_speed field.（2026-11-12 amendment）。
- **FR-NRP1**: capture the browser receive boundary and same-runtime snapshot accepted/applied counters with ready/drained state atomically immediately before reentry, from a settled baseline. Pin the existing xterm node before hiding it and the open connection at the boundary; replacement fails closed. Inspect own post-boundary terminal_output and terminal_snapshot only, retaining an intact receipt range. Correlate the accepted-counter increase exactly with observed own snapshot receipts and require the latest accepted snapshot to be fully applied. A fresh baseline is either a complete synchronized own native paint with literal Ask Codex after its last display erase and synchronization start, or a newly received/accepted/applied own snapshot. After the newest snapshot, any newer display erase must be followed by a complete composer paint or a still-newer applied snapshot; reject a trailing incomplete synchronized update, erase or unfinished CSI/ESC control prefix. Never combine native paint evidence across completed segments. Old/cursor-only content, missing receipt ranges, uncorrelated/reset counters, unapplied snapshots and changed runtime/connection cannot establish freshness. Require the composer in the current physical rows, not historical or boundary-wrapped text. Existing internal owner/incarnation/stream-position fences are the transport premise; do not claim direct physical byte completeness or a resize ACK.（2026-11-12 amendment）。
- **FR-NRP2**: independently observe the reentry own sent grid with finite positive cols/rows and require current frontend metrics to match. Reset/arm this small witness at reentry. Do not depend on bounded best-effort diagnostics, require a dimension delta, or claim a physical resize ACK. Preserve output/snapshot drained, visible composer, exactly64 history markers in full order with no duplicates, single exact controlled input, native response markers exactly01-64 once, no-tool, identity/version/hash, all later scroll/Works/snapshot checks, ownership and exact cleanup.（2026-11-12 amendment）。

### #7007 設計項目からの統合（2026-12-05、バッチ B18）

- **FR-004**: プロジェクト側のエージェント画面（担当の履歴・予定）には、プロジェクトに関わる情報だけを出す。各カードに、エージェントのマスタ属性（推論・速度・性格のチップ）と環境変数のチップは出さない（マスタ属性はエージェント設定で、環境変数はプロジェクト設定で見るもの）。実行環境の表示と、それに付随する使用量の表示は残す（#7007 項目129）
- **FR-005**: プロジェクト側のエージェント履歴は、PM を含む全員分を横断で見る形とし、エージェント履歴には PM の行を含める。担当予定の方は、PM は課題を持たないため対象外とする（#7007 項目169。項目68の「エージェント履歴から PM の行を外す」部分を置き換える）
- **FR-006**: プロジェクト側のエージェント画面の見出しは「エージェント履歴・予定」とし、エージェント台帳と名前を分ける。エージェント履歴の表の列名は「ツール」ではなく「実行環境」とする（#7007 項目140の是正単位 (a)）

### T-27 addendum: PM launch editing in Agents (PM Board ruling, 2026-10-31)（原典）

- **FR-T27-PM1**: Reuse the existing PM profile writer and PM settings snapshot rather than adding a shadow store. The PM profile lives in machine-state/pm-settings.json, settings.launch_profile. Project-local pause and registration live in project-state/agents.json. set_pm_launch_profile validates current ProjectContext and supported PM tools, normalizes fields, writes under the existing lock and returns pm_status. A common Agents surface must route mutations to the exact project; its current unqualified PM snapshot is not sufficient for cross-project editing. The former per-project launch profile in pm.json is retired (#8576).
- **FR-T27-PM2**: Preserve configured/running and pending-change presentation. Saved values apply to the next NEW PM launch. Existing or restored PM Sessions retain their recorded profile; editing must neither stop/restart a PM nor hot-swap its model/reasoning. Keep conversation/status on the old PM surface and remove duplicate model/reasoning editors once the Agents editor is delivered.
- **FR-T27-PM3**: Use actual provider catalogs/capabilities and the canonical writer path. The current backend validates the PM tool but does not validate model catalog membership; model is currently free text and reasoning is normalized. Do not claim unsupported-combination rejection is already covered. Resolve the capability contract before implementing refusal tests; do not hard-code a model catalog or silently replace saved values. Read/catalog failures need field diagnostics and retry. A missing catalog entry alone is not an unsupported combination. Preserve legitimate existing custom profiles; investigate and explicitly define the canonical capability-validation boundary before changing writer semantics. This is not authority for a blanket catalog-membership gate.（2026-12-25 のオーナー決定で置き換え：担当と PM に、ツール、モデル、推論を設定する欄は置かない。担当が持つのは名前、アイコン、速さ、性格で、PM はいつも熟練度 3 で動く。保存済みの値は消さない。後継は specs/monitor/agent-presets.md の FR-032 と specs/monitor/launch-resolver.md の FR-025。削除せず明記して残す）
- **FR-T27-PM4**: Moving an editor does not itself require a new persisted schema. Preserve existing project PM profiles, unset-profile defaults and unknown historical running values. Any legacy migration or conflict handling needed by the global roster must be idempotent, resumable and project/identity qualified; never merge by name, overwrite a conflicting profile silently, or rebind a live Session.
- **FR-T27-PM5**: PM の状態通知はプロジェクトごとの起動準備と有効な起動処理を is_starting で示す。稼働確認済みの PM と起動拒否を優先し、保存済み登録や自動起動設定だけでは起動中にしない（#8511）。

### PA 有限範囲: 予定保存と起動受付の静的適合性（PM c405dc2b、2026-11-02 JST） ＞ Requirements / Edge Cases（原典）

- **FR-PA1**: 既存のlock/CAS/権限・source reservation検証を維持し、target memberを実際に変更する予約保存の前に現行の静的適合条件を検査する。同fileの最小private判定を共有してよいが、別policy/store/public APIを作らない。
- **FR-PA2**: 通常予約（queue_order）では、先頭候補とツールが異なっても、予約された本人の登録ツールに合う起動候補を使う。本人の候補不足とツール不一致を区別して通知する。予約がない場合の選定条件は維持する。PM裁定be9391bc（Issue #6749）により、明示的なAssignedByYou予約とそのexact pending deliveryは、選択済み予約先member自身の登録providerに一致するprofileで解決する。未選択profileやmember/tool不一致は許可せず、静的不適合を従来のbusy/assignment待ちと区別して返す。既存のString error/reason契約を使用し、UI/wire/schemaを変更しない。
- **FR-PA3**: legacy unbound poolは現行経路を維持する。foreign host/project、switch pin、pending claim/deliveryとexact member replayの既存防御を保持する。permission/model/runtimeを診断へ丸ごと出さない。 境界: 先頭だけ異なるprovider、同providerでもmember profileが未選択、保存後のprimary選択変更により不適合となった旧予約を扱う。busy・quota・stale CAS・別projectの同じIssue番号を同じ理由へ畳み込まない。

### 有限追補: 添付 Queued100% の正しい操作完了（PM ff27260f / ebc06ef6）（原典）

- **FR-AQ-1**: 新clientはupload/nativepath開始前にknown current activity+一致workspaceからtargetを一度捕捉し、send直前も同値を確認する。変更/不明なら置換せず拒否。expected_targetは既認証project/current native ownerに対する比較値だけで権限を生やさない。添付入力はgeneric reconnect queueへ入れない。
- **FR-AQ-2**: handler前の共通project/context拒否を含め、admitted/rejected operationは相関付きの正直な結果へ到達する。stagingから既owner completionまで元targetをcarryし、attachment専用typed physical receipt/attempted境界でだけAttachedを返す。ordinary Input queue受理を成功にしない。通常入力の既権限/queue/予約契約は変更しない。
- **FR-AQ-3**: frontendは既operation/controllerとhost/currentoperationを分離して照合し、retired/terminal後の遅いQueued・wrongtarget・oldtimerが現surfaceを再表示/変更/隠すことを防ぐ。Attachedだけ既700ms dwell後hide、Failed/Unknownは正直な理由を残し次の明示操作で置換。再入場/再接続/receiptだけでは再注入しない。
- **FR-AQ-4**: legacy構文はdeserialize可能に保ち、expected target/op契約を満たさないlegacy/raw pasteはvisible reload理由付き拒否でwriteしない。新clientと旧backendのmetadata欠落はAttachedにせずUnknownへ。unsafe成功経路との二重実装は作らない。既3315で配送済みのlossless ClientScopedSnapshot/coalesce operation/hardcap/terminal dirty repair、既drop-files/Unicode/本文整形を維持する。

### PM設定の Agents 統合 — Board c8c47598 の明示追補（2026-11-03）（原典）

- **FR-PM-AGENTS-ONLY**: PM専用の人間向け設定dialog/tabを廃止し、Agentsを共通設定先とする。共通 name/model/reasoning と PM担当可は既shared modelを使い、project PM autoStart/loop interval/pause/restart等は同面の対象projectが明示された欄へ移す。PM実行pane・会話・履歴は閉じず、既設定を保持する。（2026-12-25 のオーナー決定で置き換え：担当と PM に、ツール、モデル、推論を設定する欄は置かない。担当が持つのは名前、アイコン、速さ、性格で、PM はいつも熟練度 3 で動く。保存済みの値は消さない。後継は specs/monitor/agent-presets.md の FR-032 と specs/monitor/launch-resolver.md の FR-025。削除せず明記して残す）

### 原典の ID なしの規範的な箇条（2026-12-09 照合、転記時に付番）

- **FR-007**: AC-16〜AC-22 で定義した「動作中の全エージェントのリスト＋全画面端末」は、Agents 面ではなく新設する **Works 面**に置く。内容（PM を含む行、全画面端末、トークン・残量・活動グラフ、PR 非表示）は変えない。（元は ID なし、転記時に付番。原典「既存 AC の改訂」の箇条）
- **FR-008**: SPEC #2359 W-40 と Issue #3824 AC-2 の「名前は agent の生存期間中だけ維持する」は、本節の AC-25 で「プロジェクト単位で永続するメンバー名」に置き換える（後の契約変更なので古い受入を改める）。（元は ID なし、転記時に付番。原典「既存 AC の改訂」の箇条）
- **FR-009**: PM delivery2077a847-5e45-4f79-8bee-aa0efdb94432で伝達されたユーザー指示を同PRに含める。PM surfaceには名前が無く、Works/Agents側に名前だけがあるため同一人物と認識できない点を修復する。以前の「PMだけ」という表示と旧mockのPMidentity非表示より、この追補を優先する。PMが実装member pool/max_activeの外である契約は変更しない。（v34 で置き換え、2026-12-25：PM の名前とアイコンを無くした。どの画面でも「PM」と「Project Manager」だけで示し、画面の下の帯には PM の状態を文で出す。エージェントの端末の題は、作業の題だけにする。work-slots FR-002・FR-003）（元は ID なし、転記時に付番。原典「追加ユーザー要件: PMの名前と役割を3面で一致させる（2026-10-25）」の本文）
- **FR-010**: ユーザー指示を受けたPMコメント6407155685に従い、名簿の人物と利用ツールを固定の対応にする。サイドバーAC37–39の実装・実headed確認を終えた後に着手する。登録済みエージェントの人物選択が起動対象を決め、その属性からツールを解決する。モデル等の既存launch profile設定は保持する。新しい権限・課金・外部接続の追加は対象外。（元は ID なし、転記時に付番。原典「PM追補3: 登録エージェントの利用ツール固定（2026-10-26）」の本文）
- **FR-011**: この明示指示は、旧T-6cの「初期設定窓の既定Issues tabを維持し、実表示sectionへrailを合わせる」という構成判断を上書きする。過去の配送・受け入れ履歴はその時点の記録として保持する。今回のPrimary Execution Ownerは本Issue。Issue #4499のKanban機能、Issue #5016の共有状態モデル、Issue #5322 / Issue #3200の設定導線はreference-onlyとして再利用する。新しい依存マーカーや別ownerを追加しない。（元は ID なし、転記時に付番。原典「2026-10-26 ユーザー追補: IssuesをProject Settingsから独立させる（T-24）」の本文）
- **FR-012**: 設計: Project settings > Launch control の Max active 行（Auto/Manualセレクタ、数値入力、APPLYと同行専用の容量説明/配分表示）を撤去する。Launch controlには既存のAutonomousとMonitoringを残し、意味と保存先を分離したまま使う。登録メンバー数の設定は既存Agents名簿の登録/編集へ集約する。自動起動を有効にするAutonomousと、廃止する容量選択Autoを混同しない。（元は ID なし、転記時に付番。原典「2026-10-30 ユーザー追補: Project settings の重複した Max active 操作を廃止（T-26）」の「設計:」の段落）
- **FR-013**: 本追補はAC-45の「capacity設定をProject Settingsにも置く」部分と旧Max active入力UIの受入だけを後の明示ユーザー指示として改訂する。現行AC-27の『登録人数とmachine max_activeは独立』は維持する。裏側のAuto/Manual machine安全方針・保存値・資源測定・provider制限・Monitor slot/claim/identity/review gatesを削除/変更する依頼ではない。画面を開いたことを契機に既存人数/上限を変更しない。（元は ID なし、転記時に付番。原典「2026-10-30 ユーザー追補: Project settings の重複した Max active 操作を廃止（T-26）」の本文）
- **FR-014**: Primary Execution Owner: 既存Issue #4777。Spec Status: ALIGNED（人間が旧project-local登録をgwt全体登録へ明示改訂）。現在のmachine/Homeにおけるgwt全体が共有範囲であり、クラウド同期や複数端末の同時稼働上限はこの改訂から推測追加しない。Issue #1921はツールcatalog、Issue #3165 / Issue #3200は既存Monitor/admission、Issue #3431はPM、Issue #5016は共有modelをreference-onlyで継承する。（元は ID なし、転記時に付番。原典「2026-10-30 最新ユーザー改訂: Agentsをgwt全体の共通名簿へ（T-27）」の本文）
- **FR-015**: 改訂関係: 2026-10-24承認の『プロジェクトごとの永続名簿』を置換する。Agents/Worksの分離、永続名・履歴/Past、inline編集、相互リンクという既決要件は継承する。AC-25/26のproject-local identity/前回担当keyは本改訂のglobal identity＋repository/project-qualified ownerへ更新し、旧checkedの配送証跡は当時の履歴として残す。AC-27の登録人数とmachine安全上限を区別する契約は維持。T-26のProject settings重複容量操作撤去を継承する。（元は ID なし、転記時に付番。原典「2026-10-30 最新ユーザー改訂: Agentsをgwt全体の共通名簿へ（T-27）」の「改訂関係:」の段落）
- **FR-016**: Agents画面自体をgwt共通surfaceとする。project切替で別名簿に変わらず、同じ登録・名前・tool/profileを管理する。projectごとの登録画面を複製せず、共通entryから利用する。（元は ID なし、転記時に付番。原典「選択した設計」の箇条）
- **FR-017**: 起動数は端末全体の共有予算で制御する。上限4の実装枠ならproject A 2＋B 2で合計4とし、project別の上限を足し上げて超過しない。利用可能名簿人数と実際の安全admissionの双方を満たす場合だけ起動する。登録しただけで全員を起動したり安全上限を引き上げない。PM/独立reviewも共通machine観測と既存予約/安全予算へ含め、UIでは実装枠と監督/review予約の対象を明示し、名簿外の無制限起動を作らない。（元は ID なし、転記時に付番。原典「選択した設計」の箇条）
- **FR-018**: 共通Agentsに各人の担当project、現在Issue/作業、状態、全projectの担当履歴を表示する。project側にはそのprojectの担当Agentsが見え、共通名簿の同じassignmentから導出する。両向きの選択/Works遷移は正しいprojectとSessionへ到達し、project filterは見え方だけを変え、別名簿を作らない。（元は ID なし、転記時に付番。原典「選択した設計」の箇条）
- **FR-019**: 共有するのは登録と割当の管理であり、provider会話・worktree・project trust・実行中Sessionの設定/permissionを混ぜない。既存profile変更の次NEW launch適用と、live/過去snapshot保持を継承する。（元は ID なし、転記時に付番。原典「選択した設計」の箇条）
- **FR-020**: 既存project-local名簿は一度だけ、再開可能/冪等な移行で共通名簿へ取り込む。旧project/member identityからglobal identityへの明示対応を保存し、名前だけの自動統合・履歴の上書き・live assignmentの強制再bindを禁止する。同名やUUID衝突は別identityの出自を保持して識別/解決し、根拠のない同一人物推定や『ミドリ2』のような機械的同名suffixで隠さない。旧履歴とlive世代は不変のまま参照を維持する。（元は ID なし、転記時に付番。原典「選択した設計」の箇条）
- **FR-021**: 現checkoutではagent_names.rsのread/mutate/reserve/bind/releaseがproject prefsに名簿を保存し、assignmentはproject identityを明示保持していない。GUI Agentsとproject schedule、protocol views、過去担当集計、全launch/restore/cleanup経路を一緒に調査/変更する必要がある。名前のstore移動だけを完了としない。global registryとproject execution ownerの責任を分け、既存のauthority/CAS/lease機構を再利用する。全体schedulerの作り直し・実行プロセスの自動停止・会話共有・安全gate撤廃は追加しない。（元は ID なし、転記時に付番。原典「調査から計画への引継ぎ」の本文）
- **FR-022**: Goal: Keep already rendered Works content and the same terminal runtime continuous when the user activates the surface again for the same project, Session/runtime incarnation and layout. Activation alone must not clear visible output or present an apparent absence of running Agents. This is the existing Issue #4777 T4 lifecycle, assigned to Hikaru by PM Board c21a70e7. It is independent from pending VI3 higher-callback evidence and the frozen CI-R1 Rust fixture.（元は ID なし、転記時に付番。原典「T4 Works reactivation continuity — bounded owner addendum (2026-11-01)」の「Goal:」の段落）
- **FR-023**: PM裁定ebc06ef6が採用した既登録保持の表示不具合。Goal: 登録済みの非稼働memberがAgents Teamから消えず、履歴/保存設定/同stableIDを確認できる。Non-goals: 登録削除/復元、cap/admission変更、schema/PMrole/新優先度feature。旧定義の永続的な無効状態は廃止済み（#7775 / PR #7818）。旧データの enabled=false は読み込み時に解除し、同じ登録情報で選定対象に戻す。（元は ID なし、転記時に付番。原典「無効メンバー一覧保持の有限修復（2026-11-03、ユズ・アサノ）」の本文）
- **FR-024**: 表示用cacheを増やさずcanonical roster.membersをその順で描画し、enabled/census/capacityは既正本で計測する。（元は ID なし、転記時に付番。原典「無効メンバー一覧保持の有限修復（2026-11-03、ユズ・アサノ）」の本文）
- **FR-025**: 実効値説明は既sourceの経路別契約とする。登録manual NEWはmember UUIDの 最新global coreをproject候補に投影、Auto NEWは既明示tier、一般manual Workは 現在フォーム/当該toolの既previous preference、PM NEWは端末の pm-settings.json の configured profileを使う。未指定は各経路の既defaultへ委譲する。全経路共通の 優先順位を新設・断定せず、保存でlive Sessionをhot-swapしない。（元は ID なし、転記時に付番。原典「PM設定の Agents 統合 — Board c8c47598 の明示追補（2026-11-03）」の「実効値説明」の段落）
- **FR-026**: T-27 の「共通名簿の一人を同時に複数projectへ割り当てない」を撤回する。共有するのは名簿（名前・stable ID・tool/profile）と表示であり、担当の排他ではない。（元は ID なし、転記時に付番。原典「2026-11-10 改訂: 名前は共有、担当は排他にしない（ユーザー指示）」の箇条）
- **FR-027**: 同じ member が project A と project B で同時に担当を持てる。理由: 排他にすると、成績の良い member が 1 project に占有され、他 project で使えなくなる。（元は ID なし、転記時に付番。原典「2026-11-10 改訂: 名前は共有、担当は排他にしない（ユーザー指示）」の箇条）
- **FR-028**: 各 project 内では従来どおり 1 member 1 担当とし、project をまたいだ同時担当だけを許す。（元は ID なし、転記時に付番。原典「2026-11-10 改訂: 名前は共有、担当は排他にしない（ユーザー指示）」の箇条）
- **FR-029**: 端末共通の起動上限（AC-68 前半）は維持する。（元は ID なし、転記時に付番。原典「2026-11-10 改訂: 名前は共有、担当は排他にしない（ユーザー指示）」の箇条）
- **FR-030**: Agents の行は、同じ member の複数 project の担当をすべて並べて表示する（AC-69 の両向き表示を複数担当に拡張）。（元は ID なし、転記時に付番。原典「2026-11-10 改訂: 名前は共有、担当は排他にしない（ユーザー指示）」の箇条）

## 受け入れ基準

- **AC-001**: Kanban の Active 列の各カードが、担当エージェントの最新出力を数行そのまま表示する。走っている launch が 3 本なら 3 本すべてが同時に見える（検証方法：原典 AC-1）。（廃止済み：設計正本 #7007 項目 37,116,127,137,139 の決定「課題カンバン／キューボード…は…入れない／作業画面（カンバン含む）は廃止し」により、この行のうち「課題カンバン／キューボード・作業カンバン」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-002**: 走っているエージェントを等分に並べる一覧面がある。配置はアプリが決め、ユーザーは座標を指定しない（検証方法：原典 AC-2。2026-10-24 改訂で「等分に並べる一覧面」は縦 1 列のリストへ置き換えられた。グリッドのカードは使わない）。
- **AC-003**: エージェントのウィンドウをタブとして開ける。タブは切り替えとクローズができる。クローズは画面を閉じるだけで、エージェントを停止させてはならない（PM 裁定 2026-10-05）。クローズしたタブは同じエージェントを再度開ける（検証方法：原典 AC-3。2026-10-24 改訂で Agents 面ではタブを使わず AC-018 の全画面端末で開く）。
- **AC-004**: 編集領域を 2 つに分割できる。分割は解除できる。各面は開く対象を独立に選べる。同じ対象を両面で開けること。「面ごとに独立したタブ列を持つ」要求は取り下げた（PM 裁定 2026-10-05）（検証方法：原典 AC-4）。（置き換え、2026-12-25、#7007、オーナー決定：画面の 2 分割（Split view）はやめ、右側にはいつも 1 つの面だけを出す。面を替えても、端末、書きかけの入力、選んだ行は失わない。端末を並べて見るのは Monitor の「Side by side」で行う。検証方法：画面の単体テストと Playwright）
- **AC-005**: プレビュー（読み取り専用）と個別タブ（入力可能）の違いが画面から読み取れる（検証方法：原典 AC-5）。
- **AC-006**: 意味が自明でない表示に、ホバーとキーボードフォーカスの両方で説明が出る。詳細を閉じて元の行にフォーカスを戻した時は、一覧を隠さないように出さない。対象は最低限、列見出し・状態タイル・トグル・段のチップ・投入元（検証方法：原典 AC-6）。
- **AC-007**: 既存の自由配置キャンバスからの移行方針が決まっている（残す / 段階的に外す / 即時に外す のいずれかを本仕様で裁定する）（検証方法：原典 AC-7）。
- **AC-008**: 実 Chromium の headed E2E（dark / light 両テーマ）で AC-001〜AC-006 を実測し、console / page error がゼロであることを示す（検証方法：原典 AC-8）。
- **AC-009**: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が PASS する（検証方法：原典 AC-9）。
- **AC-010**: Agents 面の Columns（横に並べるエージェント数）の設定が保存され、面の再表示・GUI の再読み込み・アプリの再起動の後も同じ値で表示される（ユーザー指摘 2026-10-13: 現状は `agents-surface.js` が毎回既定値 2 で始まり、どこにも保存していない）。範囲外の保存値（0・5 以上・数値以外）は 1〜4 に丸めて表示する。headed E2E で「3 に変更 → 再読み込み → 3 のまま」を確かめる。（検証方法：原典 AC-10。2026-10-24 改訂で本 AC は取り下げられ、Agents 面から Columns の指定そのものが撤去された）。
- **AC-011**: レールの各面は自分の窓だけを表示する。PM 面に出すのは PM 窓と、PM 面から開いた補助窓（Settings など）だけで、実装エージェント・Start Work の窓・名前未確定（`Naming…`）の窓は Agents 面にだけ出す。GUI の再起動・自動復元・更新適用の後も、復元された窓が元の面に戻り、PM 面に紛れ込まないこと。headed E2E（dark / light）で、PM 窓 1 つと実装窓 2 つと Start Work 窓 1 つを置き、再読み込みと復元の後に PM 面へ PM 窓以外のエージェント窓が出ないことを確かめる（検証方法：原典 AC-11、2026-10-15 追加）。
- **AC-012**: Agents 面のカード見出しとタブの窓タイトルを 1 行に固定し、折り返さない。収まらない部分は見出しの中で横スクロールできる（ホバーやフォーカスで流れる表示でもよい）。全文はホバーとキーボードフォーカスで読める（AC-6 と同じ仕組み）。名前（AC-5 / #3824）は常に先頭に見えていること。見出しの高さは長いタイトルでも 1 行分のままで、端末出力の表示領域を削らないこと。headed E2E（dark / light）で、100 文字を超えるタイトルの窓が 1 行で表示され、スクロールまたはホバーで全文を読めることを確かめる（検証方法：原典 AC-12、2026-10-15 追加）。
- **AC-013**: PM 面と Shell 面はレールに固定された面であり、閉じる・移動する・リサイズするなどのキャンバス窓 chrome（× を含む）を持たない。PM 面から PM のセッションを止めたり、画面上から消したりする操作は存在しない。headed E2E（dark / light）で、PM 面のヘッダに閉じる操作が無いこと、キーボードとポインタのどちらでも閉じられないことを確かめる。（検証方法：原典 AC-13、2026-10-22 再オープン）。
- **AC-014**: 旧キャンバスの窓 chrome（close/minimize/geometry/group）は、すべての面から撤去されている。エージェント面のタブの close は AC-003 の改訂どおり「画面を閉じるだけ」の操作として残す。コード上にキャンバス配置用の geometry/camera/group の描画経路が残っていないことを grep ベースの構造テストで固定する（検証方法：原典 AC-14）。
- **AC-015**: 再起動・自動復元・更新適用の後も、AC-013／AC-014 が成り立つ（復元で旧 chrome が戻らない）（検証方法：原典 AC-15）。
- **AC-016**: Works 面は、PM と実装エージェントを区別せず、走っている全エージェントを 1 エージェント = 1 行の縦リストで表示する。PM の行は先頭に置く。行は状態（running / waiting / idle / error）を色の帯と状態表示で示し、名前・作業内容・Issue 番号（PM は「PM」）・provider・経過時間・モデル・警告数を持つ（検証方法：原典 AC-16、2026-10-24 再オープン）。
- **AC-120**（モック v4）: 動いていない行（入力待ち・停止・エラー）には、止まっている理由を 1 行で出す。理由は端末が届けた文を優先し、無ければその課題の対応待ちの理由を使う。どちらも無ければ何も出さない。見出しの Blocked には、入力待ちと停止の内訳を出す。見出しの下に、このプロジェクトの開始・停止（確認つき、#7728 と同じ部品）を置く。開いた端末の見出しから、確認を 1 回はさんでエージェントを停止でき、停止した席は同じ会話の続きから再開できる。PM の停止は無効のまま置き、理由を出す（検証方法：画面の単体テストと表示確認）。
- **AC-121**（全体のモック、2026-12-25）: Monitor は、見出しの切り替えで 4 つの見方を持つ。「Now」（動いているエージェント）、「Side by side」（端末を並べる）、「Agent history」（担当の記録）、「Results」（実績）。はじめは Now。切り替えても、端末、書きかけの入力、選んだ行を失わない。見ていない見方は描かず、定期の問い合わせもしない。Agent history と Results の内容は、その見方を開いた時に 1 回だけ読む（検証方法：画面の単体テスト）。（2026-12-25、#7007：Results は「Tasks」の画面へ移したので、見方は 3 つ）
- **AC-122**（全体のモック、2026-12-25）: Now は、上に稼働の数、その下に今日の合計と全体のグラフ、左にエージェントの一覧、右に選んだ行の詳細を置く。詳細には、課題、作業の種類、Level と推論、モデル、実行環境、会話の残り、ブランチ、検証の状態、トークン、始めた時刻、セッションの ID を出し、端末を開く、課題を開く、（課題が人の答えを待っている時だけ）答える、（PM の行だけ）話す、の操作を置く。種類は課題の今の設定から、Level と推論はそのセッションを始めた時の記録から読み、記録の無い項目は出さない。はじめに選んでおく行は、返事を待つエージェントがいればその行、いなければ先頭の行とする。幅が足りない時、詳細の欄は出さず、値は行に出す。行の題名は 3 行まで折り返し、行の中に横のスクロールバーを出さない。それより長い分は「…」で切り、全文は題名に重ねた時の説明と詳細に出す（検証方法：画面の単体テストと表示確認）。
- **AC-123**（全体のモック、2026-12-25）: 同じ課題で 2 つ以上のセッションが動いている時は、一覧で隣り合わせに並べ、課題の番号、件名、人数の見出しを付ける。並び順は、いちばん先の行の位置に合わせる。
- **AC-124**（全体のモック、2026-12-25）: 一覧の下に、起動できなかった課題（理由と「Open issue」）、手が空いている担当、次に始まる課題（順番の先頭から 5 件まで）を出す。この機械の検証の枠（使っている数と上限）は、測れている間、次に始まる課題が無くても出す（2026-12-25 のオーナー決定で、課題の画面の上の数字の帯を外したため）。該当が無い欄は出さない。値は、画面が既に受け取っている名簿、受信箱、順番から作り、新しい問い合わせをしない（検証方法：画面の単体テスト）。
- **AC-125**（全体のモック、2026-12-25）: Side by side は、選んだ 1〜4 つの端末を同時に出す。はじめは 2 つ（狭い画面は 1 つ）。どれも本物の端末で、そのまま打ち込める。1 つの端末は同時に 1 か所にだけ描き、選ばれていない端末は描かない。5 つ目は選べず、理由を出す（検証方法：画面の単体テスト）。
- **AC-126**（全体のモック、2026-12-25）: Agent history は、担当ごとに、今の作業、これまでの作業（新しい順に 8 件まで。それより前は件数を出す）、次の予定を 1 枚にまとめる。課題の番号を押すと課題が、今の作業を押すと端末が開く。全員を通した表は、今までどおり Agent history の画面にある。
- **AC-127**（全体のモック、2026-12-25）: Results は、作業の種類と Level、モデルごとに、終わった件数、1 回で通った件数、差し戻し、Level を上げた件数、あきらめた件数、かかった時間の中央値を出す（記録の決まりは #9052）。件数が少ない行もそのまま出し、割合やおすすめは出さない。読めなかった時は、0 件と見せず、理由と読み直しを出す。記録を読む口が無い間は、Results の見方そのものを出さず、見方は 3 つとする。課題の種類、Level、推論の記録が無い間も、AC-122 のとおり、その項目を出さない（検証方法：受け口と画面の単体テスト）。（2026-12-25、#7007 で置き場所を変更：Monitor ではなく「Tasks」の画面に出す。issue-window-sole-work-surface FR-064）
- **AC-128**（全体のモック、2026-12-25）: 開いた端末の見出しは、1 段目に課題の番号と件名、担当のアイコンと名前、状態、停止または再開、前後の端末への移動と位置（何番目 / 全部で。3 つはいつも同じ行に置く）、2 段目に作業の種類、Level、推論、会話の残り、検証の状態、トークンを出す。端末の幅が 1000px 以下の時は、件名と状態と名前だけを 1 段目に置き、操作はその下の 1 行にまとめるので、状態が長くなっても操作の位置と端末の大きさは変わらない。同じ課題のほかのセッションがあれば、押して移れる。「Details」を押すと AC-122 と同じ項目を横に出す（狭い画面では端末の上に重ね、端末の大きさを変えない）。出力のコピー（選んだ範囲、無ければ見えている画面）と、ファイルの添付を置く。課題が人の答えを待っている時は、待っている理由と「Answer」を端末の上に出す。端末の入力は止めない（検証方法：画面の単体テストと表示確認）。
- **AC-129**（全体のモック、2026-12-25）: 指で触る狭い画面では、端末に打ち込んでいる間だけ、端末の下に Esc、Tab、↑、↓、Ctrl+C のキーを出す。押しても入力の位置を失わず、文字のキーと同じ道で端末に届く。
- **AC-130**（抜けの確認 G296・G001、2026-12-25）: 新しい作業がプロジェクト全体で始まらない間は、Now の一番上にその理由を出す。GitHub の問い合わせの上限（理由と、また読み始める時刻。時刻が無ければ、無いと書く）、AI の提供元の上限と戻る時刻、停止中、停止の途中、更新待ち、GitHub のサインイン、担当の設定が無い、読み取りの失敗、枠が埋まっている、を区別する。GitHub の上限は、プロジェクトが止まっていても出す。次に始まる課題には、その課題だけの理由（依存先の番号、ほかのパソコンが受け持っている、計画が無い、人の答え待ち）を添える。どれも既に受け取っている状態から作り、わからない時は理由を作らない（検証方法：画面の単体テスト）。
- **AC-131**（抜けの確認 G072・G215、2026-12-25）: 人が止めていないのに端末が終わったエージェント（途中で落ちた、開き直した時に続けられなかった）は、「Agents that ended」に、名前、課題、終わった理由、自動でやり直した回数を出し、続きから始める「Resume」と「Open issue」を置く。人が止めたエージェントは、今までどおり一覧の行に残す（検証方法：画面の単体テスト）。
- **AC-132**（抜けの確認 G203・G214・G221・G289、2026-12-25）: 詳細には、記録があれば、今していること、進み具合のまとめ、自動でやり直した回数を出す。作業の記録に足りないものがある時は「Why it is not finished」に、止まっている理由、足りない検証、古い検証、切れた結び付き、マージを待つ理由と待ち始めた時刻、レビューの指摘、残っている用事、見守り（フック）の不調をまとめる。問題の無い項目は出さない（検証方法：画面の単体テスト）。
- **AC-133**（抜けの確認 G003、2026-12-25）: 開いた端末から課題のエージェントを止める時は、その課題を順番から外すかを同じ確認の中で選べる。はじめは外す（FR-4862-R7 と同じ）。外すと決めた時は、停止より先に順番から外し、自動の補充でも戻さない（検証方法：画面の単体テスト）。
- **AC-134**（#7007、2026-12-25）: Monitor の「Open a shell」は、このプロジェクトで動いている Shell があれば、新しく作らずにその画面へ戻る。無ければ新しく開く。Shell は一覧に並ばないので、ここが戻る入口になる（検証方法：Playwright）。
- **AC-017**: 各行は担当エージェントの端末の最新出力を数行そのまま表示する（AC-001 と同じ内容をリストの行に載せる）（検証方法：原典 AC-17）。
- **AC-018**: 行をクリック（またはキーボードで Enter / Space）すると、そのエージェントの端末が全画面で開く。全画面の中身はエージェント自身の端末そのもので、入力は Codex・Claude Code など各エージェントの入力欄にそのまま打つ。gwt 独自の送信欄は持たない。Esc を含むキー入力は端末へ渡し、全画面を閉じるのは「一覧に戻る」操作だけとする。全画面のまま前後のエージェントへ切り替えられる。閉じてもエージェントは止まらない。（検証方法：原典 AC-18）。（2026-12-25 改訂：詳細の欄（AC-122）が横に出ている幅では、マウスで行を押すと、その行を詳細に出す。端末は、行と詳細の「Open terminal」、ダブルクリック、行での Enter / Space で開く。詳細が出ない幅では、今までどおり行を押すと端末が開く）
- **AC-019**: 各行と全画面の見出しに、そのエージェントのトークン使用量（入力・キャッシュ・出力）とコンテキスト残量を表示する。値は provider が報告する実測値で、取得できないときは「—」と表示し、推定値を実測のように見せない。リストの上部に全エージェント合計のトークン使用量を表示する（検証方法：原典 AC-19）。
- **AC-020**: 各行に、直近 30 分のトークン/分（または同等の活動量）を示す小さな時系列グラフを表示し、リスト上部に全エージェント合計のグラフを表示する。動いているエージェントと止まって待っているエージェントが、グラフの形と色で一目で区別できる。`prefers-reduced-motion` のときはアニメーションしない（検証方法：原典 AC-20）。
- **AC-021**: 各行に、ブランチと develop からの先行コミット数、検証の状態（未実行 / 実行中 / 待ち とその見込み）、最後の操作とその時刻を表示する。個別PRの情報・一覧は表示しない（ユーザー指示 c280bf09）。日次着地PR数はAC35の集計として表示する。（検証方法：原典 AC-21）。（2026-12-25 改訂：詳細の欄（AC-122）が横に出ている幅では、AC-019 と本項の値は、選んだ行の詳細に出す。行に残すのは、使える会話の残りと、AC-020 の小さなグラフ。PM の行の「次のきっかけ」と「あなたへのお願い」は、どの幅でも行に出す）
- **AC-022**: 旧端末面の All agents / 個別 agent タブ列、grid、Columns 指定 UI が撤去されている。再起動・自動復元・更新適用後も戻らない。Agents 名簿の「チーム」「これまでの担当（実データ）」タブは承認モックどおり保持する（検証方法：原典 AC-22）。
- **AC-023**: 実 Chromium の headed E2E（dark / light 両テーマ）で AC-016〜AC-022 を実測し、console / page error がゼロであることを示す。幅 400px 前後でも行が崩れず横スクロールが出ない（検証方法：原典 AC-23）。
- **AC-024**: Works は動作中の作業（AC-016〜AC-022）を出す。左レールと分割表示の Agent history は、このプロジェクトの担当履歴・予定・割当を表示し、名簿の編集先を案内する。端末共通の名簿の登録・編集（特性・順序・削除を含む）と PM の管理はヘッダーの Agent roster で行う。ヘッダーの PM から判断待ちを開ける。レールに PM の入口や PM 設定の歯車を置かない。専用 PM を先頭の別枠に固定し、削除・並べ替えの対象から外す。旧 registry と旧 pm.json がなくても初回表示、更新、保存後の再表示ができる（#8553、#8519）。
- **AC-025**: エージェントはgwt全体共通の永続メンバーとして保存され、project切替でも同じUUID/名前を使う。旧project-local checked受入は当時の履歴として保持し、最新T-27/AC-66〜72の共通化は未実装。（検証方法：原典 AC-25。原典では未チェック — 最新の T-27／AC-066〜AC-072 の共通化は未実装と記録）。
- **AC-026**: repository/project-qualifiedな同SPEC/Issueの前回担当が共通名簿でidle/eligibleなら優先する。他projectの同番号や名前だけで割り当てず、busy memberを二重使用しない。旧project-local受入は歴史として保持する。（検証方法：原典 AC-26。原典では未チェック。2026-11-09 追補で担当順序の 2 番目として具体化された）。
- **AC-027**: 登録人数はmachine max_activeと独立。登録/PM可チェックでglobal容量を増やさない。enabled実装候補から現在PMを除き、Monitorの既存slot/capacity規則でadmitする。旧「roster人数=max_active」対応はこの明示承認で改訂。（検証方法：原典 AC-27。原典では未チェック）。
- **AC-028**: 名簿の行に名前、現在の作業、状態 pill（Works で稼働中 #Issue／待機中／追加直後で次の Issue 待ち）、担当 Issue 数・着地数・稼働時間・tokens を表示する。選択した右詳細に provider/model/在籍開始、同じ 4 集計、担当履歴、Works で端末を開く操作を置く。値は実測し、未取得は「—」（検証方法：原典 AC-28）。
- **AC-029**: メンバーを選ぶと、担当してきた Issue の履歴（日時、Issue 番号、作業内容、結果）を新しい順に表示する。稼働中のメンバーは、そこから Works の端末を開ける。PR は表示しない（検証方法：原典 AC-29）。
- **AC-030**: 「これまでの担当（実データ）」にこの project の担当実績 KPI と、名前・実装/レビュー種別・担当 Issue・期間（見る人の時計の時刻）・投稿数の表を置く。一回限りの legacy 名も含め、曖昧な同名を同一 member にしない。sample 人数/Issue を固定せず、実データが無ければ「—」（検証方法：原典 AC-30）。担当履歴と予定の課題番号を押すと、その課題が開く。
- **AC-031**: 実 Chromium の headed E2E（dark / light 両テーマ）で AC-24〜AC-30 を実測し、console / page error がゼロであることを示す。幅 400px 前後でも崩れない。名簿の永続と同時実行数の連動は、再起動をまたぐテストで確認する。（検証方法：原典 AC-31）。
- **AC-032**: Works と Agents を相互に移動できるようにする。 Works の各行と全画面端末の見出しにあるエージェント名はリンクとし、押すと Agents 面でそのメンバーを選んだ状態で開く。 Agents 面の各メンバーの「現在のタスク」（行と履歴の「いま」の両方）はリンクとし、押すと Works 面でその作業の端末を全画面で開く。待機中のメンバーには「現在のタスク」のリンクを出さない。どちらのリンクも、キーボード（Enter）でも同じ動作になる。（検証方法：原典 AC-32、2026-10-24 追加）。
- **AC-033**: Agents 面の各メンバーに、現在のタスクの次に担当する予定の Issue（queue の割り当て予定）を表示する。予定はメンバーごとに 1 件以上、割り当ての理由（同じ SPEC の続き／queue の順番）とあわせて出す。ユーザーは Agents 面で、予定の Issue を別のメンバーに付け替えたり、稼働中のメンバーの作業を予定の Issue に切り替えたりできる。切り替えでは、いまの作業を区切ってから（commit/push と記録を残して）次へ移り、作業は失われない。付け替えと切り替えは queue と Monitor の割り当てに反映され、再起動後も保たれる。（検証方法：原典 AC-33、2026-10-24 追加）。
  - Agent history で Reassign と Switch to next issue が無効な場合は、担当候補の有無や選択、更新待ち、切断、切り替え処理中など実際の理由を画面と読み上げの両方で伝える（#8920）。
- **AC-034**: 「Active」の件数が、いまこの端末で動いているエージェント数と一致する。現行の `issueQueueColumn`（knowledge-kanban-surface.js）は、次のいずれかに当たる Issue を Active に数えている。生きた窓がある／monitor_state が launching・launched／Work 記録の active_agents が 1 以上（終了した窓の古い記録を含む）。そのため、動いている窓が 5 でも 18 と出た。 Active は、この端末で生きている窓に結びついた Issue だけにする。終了した窓の Work 記録と、別端末が担当中の Issue は、それと分かる別の表示（例:「別端末で稼働」「記録のみ」）に分ける。 Kanban・Works・Agents の 3 面で、稼働数が同じ値になる。 2026-10-25 補足: 起動失敗/queued/IDLEの古いWorkやwindow記録だけではActive・`FOCUS WINDOW`・`Shown in Agents`を表示しない。Focus/Shown/terminal faceは、backendが実childとcurrent incarnationを確認したlocal-live集合と、現在projectの実窓がwindow_id+session_idで一致する場合だけ出す。Issue #4499/#5016の古い記録19件、実paneがIssue #4777+PMのみのケースで、人数2（Issue1/PM1）・Activeカード1件と一致する。（検証方法：原典 AC-34、2026-10-24 追加）。
- **AC-035**: Agentsは固定名簿＋Team/Past tabs・人数/容量バー・選択詳細/履歴・追加、WorksはPM先頭の1agent1行＋直近3行・状態件数・当日tokens/$/着地PR・全体tokens/min・native fullscreenとする。相互リンクは選択memberとexact現作業へ到達する。構成・項目・操作は承認mockに合わせ、色/フォント/余白は既存themeへ合わせてよい。UI PRはmockと同じ面の実装画像を並べ、欠落/別形の理由と次taskを記す。無言の差分は未完了。取得不能値は欄を保ち「—」、サンプル値で埋めない。（検証方法：原典 AC-35、承認モックの一致）。
- **AC-036**: 正規PM Sessionに結び付いた同じassigned agent_nameとPM role badgeを、PM surfaceのheader、Worksの先頭行、Agentsの先頭のPM identity行に表示する。PMという役割だけで実名を失わず、実名だけで役割を失わない。AgentsのPM identity行は実装memberの追加/予定/人数/容量に含めない。名前未取得時はPM役割を保持し架空の名前を生成しない。実GUI/実headed dark/lightでPM1＋実装4を起動し、3面の同名＋PM badgeの一致、PM currenttask/provider/runtime state/実測Claude usage/model/graph/実Gitbranch、reload/restart後の継続、console/page error0を確認し3面を並置したscreenshotを残す。（検証方法：原典 AC-36、2026-10-25 追加）。
- **AC-037**: The sidebar has no Stop all agents item or flyout. Existing individual-agent stop/restart controls and command-palette stop-all remain functional. Existing positive sidebar Stop-all structural/rail tests become absence contracts.（検証方法：原典 AC-37、2026-10-26 の user rail revisions）。（廃止済み：設計正本 #7007 項目 259(2),179(5) の決定「全エージェント停止は廃止する」により、この行のうち「全エージェント停止 / Stop All」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-038**: The sidebar has no List windows button, window-count badge or window-list panel. Remove the dedicated frontend rendering/open/close/list-only state/styles/models; shared window catalog and backend pane/window APIs remain where other features use them. Settings/Board remain reachable from existing sidebar items and agents through Works/Agents.（検証方法：原典 AC-38）。
- **AC-039**: The Add Window dialog and plus button (#add-button) are removed. Logs, Index and Profile have direct sidebar entries using existing create_window/navigation routes; Issues, Board and Settings are not duplicated. When available sidebar height is insufficient, the sidebar scrolls vertically so every item remains reachable. Actual headed dark/light verifies absence, each surviving/new route, low-height scrolling and zero console/page errors.（検証方法：原典 AC-39）。
- **AC-040**: memberはstable UUIDと保存済みprovider/model/reasoning/runtime/permissions設定を持ち、登録後も対応能力の範囲で編集できる。人物とtool永久固定という旧契約は最新の「エージェント設定も変更可」で改訂。現live Sessionの実設定と過去snapshotは別factとして保持。（検証方法：原典 AC-40、2026-10-26 PM 追補 3。旧契約「人物と tool 永久固定」は本 AC で改訂）。（2026-12-25 のオーナー決定で置き換え：担当と PM に、ツール、モデル、推論を設定する欄は置かない。担当が持つのは名前、アイコン、速さ、性格で、PM はいつも熟練度 3 で動く。保存済みの値は消さない。後継は specs/monitor/agent-presets.md の FR-032 と specs/monitor/launch-resolver.md の FR-025。削除せず明記して残す）
- **AC-041**: Issue Settings は登録人物を選択する。Agents でその人物の名前と設定を常時 inline 編集できる。既存 catalog/対応 model 候補を取得し、インストール/認証は共通 Tools へ接続する。provider fixture の固定出荷は禁止（検証方法：原典 AC-41。2026-11-09 追補で Issue Settings が登録人物を選択する部分は廃止された）。（2026-12-25 のオーナー決定で置き換え：担当と PM に、ツール、モデル、推論を設定する欄は置かない。担当が持つのは名前、アイコン、速さ、性格で、PM はいつも熟練度 3 で動く。保存済みの値は消さない。後継は specs/monitor/agent-presets.md の FR-032 と specs/monitor/launch-resolver.md の FR-025。削除せず明記して残す）
- **AC-042**: 保存設定の変更は次の NEW launch から適用し、live Work/実プロセスを即時変更しない。旧 Session 再開は元 tool を保持し、利用不能時の理由と回復導線を示して別 tool へ黙って切替しない（検証方法：原典 AC-42）。
- **AC-043**: 既存名簿/profileから保存設定へ冪等移行。名前/設定/選択/履歴を失わず再読込・再起動して保持。旧固定providerを実装済みとした証跡は歴史として残し、本改訂の新受入は未完了に戻す。（検証方法：原典 AC-43。原典では未チェック）。
- **AC-044**（T-24）: 左レールの Issues は独立した Issues host を開き、見出し・選択状態・実際の内容が Issues で一致する。Settings 見出しや Settings sidebar を伴わない（検証方法：原典 AC-44、2026-10-26 の T-24）。
- **AC-045**（T-24）: Project Settings は設定内容を表示し、Issue 一覧・Kanban・Issue 詳細本体を含めない。Monitor/capacity/refill/labels/registered-agent 設定は、設定用と分かる入口から引き続き操作できる（検証方法：原典 AC-45）。（v25 で一部を置き換え、2026-12-25：自動補充の設定と操作は無くなった。後継は specs/gui/issue-kanban-queue-surface.md FR-018）
- **AC-046**（T-24）: Issues と Settings を同時 split しても各 host・選択 section・入力・focus を奪い合わず、一方の navigation が他方の内容を切り替えない（検証方法：原典 AC-46）。
- **AC-047**（T-24）: Issues の検索/filter/selection/scroll/preview と Settings の編集中入力・focus を既存保持契約に従い維持する。共通状態モデルと既存 Kanban・設定制御を再利用し、重複 store や polling を追加しない（検証方法：原典 AC-47）。
- **AC-048**（T-24）: rail/keyboard/command/Issue リンク/設定 deep-link/reload/アプリ restore の各入口が正しい面へ到達する。旧 settingsSection:issues と旧 split 保存状態は、独立 Issues と Settings 設定欄へ互換移行できる（検証方法：原典 AC-48）。
- **AC-049**（T-24）: headed Chromiumのdark/light、通常幅と約400pxでAC44–48を実測し、console/page errorがゼロ。queue操作・状態件数・native terminal/preview・設定保存・project分離の既存回帰を保持する。（検証方法：原典 AC-49）。
- **AC-050**（T-25）: 新規登録で自由な表示名と対応 agent/provider/model/reasoning 等を選択できる。登録後 rename は同 member ID/担当履歴/進行中 Work を保持し、現在の表示名を関連表示へ追随させる。空名・正規化重複名を拒否し勝手な連番追加をしない。監査履歴は当時名 snapshot を保持する（検証方法：原典 AC-50）。（2026-12-25 のオーナー決定で置き換え：担当と PM に、ツール、モデル、推論を設定する欄は置かない。担当が持つのは名前、アイコン、速さ、性格で、PM はいつも熟練度 3 で動く。保存済みの値は消さない。後継は specs/monitor/agent-presets.md の FR-032 と specs/monitor/launch-resolver.md の FR-025。削除せず明記して残す）
- **AC-051**（T-25）: 登録済み member の編集は Edit/Save ボタンを挟まず inline autosave。IME 未確定・空/重複/無効 draft は canonical 値を破壊せず field error を表示する。saving/saved/error と retry、非同期応答の逆転/revision conflict を扱い、最新有効値を誤上書きしない。新規登録の Register 操作は維持する（検証方法：原典 AC-51）。
- **AC-052**（T-25）: stable member ID / 保存 config revision / live Session actual launch config / immutable historical snapshot を区別し表示する。current Work と対応履歴/Past 表を分け、Issue・role・結果・開始/終了・当時 name/provider/model を保持する。取得不能は「—/不明」で埋め、捏造や実測 0 への置換をしない（検証方法：原典 AC-52）。
- **AC-053**（T-25）: 登録/inline編集に「PMとして利用可能」を設け、eligible=trueからPM担当1名を選択。現在PMにもPMとPM可を別factで併記。選択PMは実装担当と同時選択できず、PMは実装slot外。登録人数変更でもmachine上限は維持。（検証方法：原典 AC-53。原典では未チェック）。（2026-12-10 のオーナー裁定で置き換え：PM は専用に固定し、選択式にしない。PM は端末に 1 人で、設定はプロジェクト単位にしない。PM のモデルは熟練度で持つ。この行のうち食い違う部分は廃止済み。後継は agent-presets FR-021〜FR-024。削除せず明記して残す）
- **AC-054**（T-25）: PM交代はsingletonを保ち、currentstatus/reports/decisions/pending asksのdurable briefを新PMへ引継ぐ。provider変更時は新native会話で開始し、異providerへ元native会話を移植するとは約束しない。途中失敗で依頼/責任が消えず、既存PM回復/再試行に到達できる。（検証方法：原典 AC-54。原典では未チェック）。（2026-12-10 のオーナー裁定で置き換え：PM は専用に固定し、選択式にしない。PM は端末に 1 人で、設定はプロジェクト単位にしない。PM のモデルは熟練度で持つ。この行のうち食い違う部分は廃止済み。後継は agent-presets FR-021〜FR-024。削除せず明記して残す）
- **AC-055**（T-25）: Issue Settingsは上部PM担当、enabled実装候補、queue/対象ラベル/自動登録/同時実行ポリシーをまとめる。人物固有の設定はAgents、install/authはToolsに集約。Issueヘッダーの既存自動実行・補充隣接操作とqueue正本を維持。（検証方法：原典 AC-55。原典では未チェック。2026-11-09 追補で Issue Settings で担当者や優先度を選ぶ部分は廃止された）。（v25 で一部を置き換え、2026-12-25：自動補充の設定と操作は無くなった。後継は specs/gui/issue-kanban-queue-surface.md FR-018）
- **AC-056**（T-25）: Worksの既存RUNNING/WAITING/IDLE/ERROR/Active、Today total/input/cache/output/cost/landedPR、Fleet/各行30分tokens/min graphを1項目も削除しない。未取得graphはunknownのまま。PMは同じ一人一行一覧の先頭に名前/PM role/現在作業/次の動き/user actionを追加し、別巨大カードで既存情報を縮小しない。（検証方法：原典 AC-56。原典では未チェック）。（2026-12-25 補足：次の 3 点は後の決定で置き換わった。Cost は、金額を読める元ができるまで出さない（specs/monitor/issue-auto-improve-monitor.md の FR-7524-3）。WAITING は、行の状態と、見出しの Blocked の内訳で示す（AC-120）。Active の件数は Running にまとめた（specs/monitor/derived-metrics-single-path.md の FR-001）。ほかの項目は、画面が新しくなっても残す）
- **AC-057**（T-25）: Works各行の名前/役割/目的/Issue/provider/model/経過/警告、実際のターミナル原文の抜粋（Settingsの整数3〜10行・既定3・即時反映/永続）、Input/Cache/Output、Context remaining、Branch/Ahead、Verification、Last actionを保持。Open terminal/戻る/前後Work/入力と既存リンクの意味を保つ。per-PR一覧へ置換しない。（検証方法：原典 AC-57。原典では未チェック）。（置き換え、2026-12-25、オーナー決定：行数は設定にしない。出すのは最後の 3 行で、長く読む時は端末を 1 つの大きさで開く。保存済みの値は設定ファイルに残す）
- **AC-058**（T-25）: 全体刷新せず現行tokens/spacing/radii/共通部品とMona Sans/Hubot Sans/JetBrains Monoを再利用。承認mockの情報階層/操作/項目を実装基準とし、実データ・共通部品との接続に必要な調整でも既存情報を削らない。dark/light・PC/mobile・狭幅で到達可能。（検証方法：原典 AC-58。原典では未チェック）。
- **AC-059**（T-25）: Worksから既存canonical Work lane/filterのBoardを直接開く。正本Board全履歴と既存paginationを用い、最新50件board_refsだけに限定しない。Session再開/agent交代のsuccessor系譜を越え同じ経緯を読める。（検証方法：原典 AC-59。原典では未チェック）。
- **AC-060**（T-25）: Work Boardでもmention/To/reply/未読/GeneralとPMのall:true横断read/blocked/handoff監督を維持。表示scopeは新しい秘密/認可境界ではなく、ログ分断やPM督励消失を起こさない。（検証方法：原典 AC-60。原典では未チェック）。
- **AC-061**（T-25）: provider/model 候補は実 catalog と対応能力に追随する。unsupported 組合せ・非同期候補取得失敗に field error/再試行を示し、保存済み値を無断に別候補へ置換しない。mock の例データを本番候補や実ログとして出荷しない（検証方法：原典 AC-61）。（2026-12-25 のオーナー決定で置き換え：担当と PM に、ツール、モデル、推論を設定する欄は置かない。担当が持つのは名前、アイコン、速さ、性格で、PM はいつも熟練度 3 で動く。保存済みの値は消さない。後継は specs/monitor/agent-presets.md の FR-032 と specs/monitor/launch-resolver.md の FR-025。削除せず明記して残す）
- **AC-062**（T-26）: Project settings > Launch control に Max active 行、Auto/Manual セレクタ、数値入力、APPLY、同行専用の容量説明/配分表示がなく、重複した人数設定操作を提供しない（検証方法：原典 AC-62、2026-10-30）。
- **AC-063**（T-26）: Project settings の Autonomous 切替と Monitoring の開始/停止は既存の正規操作・保存・再読込で動作し、両者の状態を互いに変更しない（検証方法：原典 AC-63）。
- **AC-064**（T-26）: 人数変更は既存Agents名簿の正規操作に集約され、Project settingsのopen/remount/status受信では名簿やmachine容量の書込みを発生させない。既存登録者・保存人数・live Session・安全admission境界を保持する。（検証方法：原典 AC-64）。
- **AC-065**（T-26）: 実appのheaded Chromiumでdark/light、約400px、同時hostと再読込を確認し、撤去箇所・残す二操作・Agents人数操作の実状態整合、console/page errorゼロを示す。既存制御回帰を残し、旧UIを前提としたtestだけを新契約へ整合する。（検証方法：原典 AC-65）。
- **AC-066**（T-27）: Agents 画面と登録名簿は gwt 全体で共通となり、project A/B 切替・同時表示・再読込/再起動でも同一 UUID の人物・保存設定・enabled 状態が一致する。project 未選択でも共通名簿を管理できる（検証方法：原典 AC-66。原典では未チェック）。（#4777、2026-12-25 改訂：プロジェクトを選んでいない Home では、Agent roster が、最後に見たプロジェクトか、開いているプロジェクトの画面で共通名簿を開く。開いているプロジェクトが無いときは Projects を表示する。#7646 AC-7 による）
- **AC-067**（T-27）: 人数/登録の操作は共通Agentsに集約され、Project settingsの重複Auto/Manual・数値・APPLYはT-26どおり撤去される。Autonomous/Monitoringはprojectごとの既存状態を維持する。（検証方法：原典 AC-67。原典では未チェック）。
- **AC-068**（T-27）: （2026-11-10 改訂）二つのproject/GUI/Monitorから同時にadmissionしても端末共通上限を超えない。同じ名前のmemberが複数projectで同時に担当を持つことは許可し、二重割当を理由に起動を止めない。busy/live/unknownの既存identity・安全判定とPM/review予約を維持し、project closeや古いreceiptが他projectのactive割当を解放しない。（旧文: 同じmemberの二重割当を防ぐ）（検証方法：原典 AC-68、2026-11-10 改訂後の文面。旧文は「同じ member の二重割当を防ぐ」）。
- **AC-069**（T-27）: 共通Agentsの担当project/owner/作業状態と、各projectの担当Agents表示が同じ確定assignmentを表し、開始・終了・移動時に一致して更新される。リンクはexact project/work/Sessionへ到達する。（検証方法：原典 AC-69。原典では未チェック）。（#4777、2026-12-25 補足：他プロジェクトの担当を選ぶと、そのプロジェクトの画面で、Session ID が一致する端末を開く。その Session がもう開いていなければ Issue を開き、別の端末を代わりに開かない）
- **AC-070**（T-27）: 担当履歴/Pastはproject名とrepository-qualified ownerを含めて保持し、共通一覧とproject絞込みを往復できる。取得不能を0や架空の担当で埋めず、表示名/Issue番号だけで履歴を混同しない。（検証方法：原典 AC-70。原典では未チェック）。（#4777、2026-12-25 改訂：担当履歴は台帳に置かず、プロジェクトごとの Agent history に置く（agent-registry FR-005）。このため、共通一覧と絞り込みの往復は対象外とする。モデルは、セッションに記録された値だけを示す。記録が無ければ「Tool default」とし、今の実行環境に保存されているモデルで補わない）（#4777、2026-12-25 補足：Agent history と Past は、プロジェクト名と GitHub のリポジトリ〔`owner/repo`〕を見出しの説明に示す。リポジトリが分からなければプロジェクト名だけを示す。別のリポジトリを記録したセッションの Issue には「another repository」と付け、今のリポジトリの同じ番号の Issue を開かず、件数も別に数える）
- **AC-071**（T-27）: 既存project名簿の移行は冪等・再開可能で、登録/保存profile/履歴/旧identity対応を失わない。同名/UUID衝突、途中失敗、live/unknown割当を含む回帰で誤統合・強制再bind・他owner解放が起きないことを示す。（検証方法：原典 AC-71。原典では未チェック）。
- **AC-072**（T-27）: 共通登録・二project同時admission・共通上限・両向き担当表示・project切替/閉じる/再起動・移行を既存unit/native回帰と実headed dark/light・約400pxで検証し、console/page error0と実画像比較を記録する。現在は全て未実装とし、旧project-local PASSを新契約の証明に転用しない。（検証方法：原典 AC-72。原典では未チェック）。
- **AC-073**（T-27 追補）: Agents explicitly shows the PM role and assigned project, and edits PM and implementation tool/model/reasoning through the same editor component/shared view model while preserving different per-Agent values.（検証方法：原典 AC-73、2026-10-31。原典では未チェック）。（2026-12-25 のオーナー決定で置き換え：担当と PM に、ツール、モデル、推論を設定する欄は置かない。担当が持つのは名前、アイコン、速さ、性格で、PM はいつも熟練度 3 で動く。保存済みの値は消さない。後継は specs/monitor/agent-presets.md の FR-032 と specs/monitor/launch-resolver.md の FR-025。削除せず明記して残す）
- **AC-074**（T-27 追補）: PM saves use the existing project-qualified canonical profile and writer, survive reload/restart, and apply on the next NEW launch; configured/running/pending remain distinct, with no unsolicited PM stop, restart, hot-swap or live Session rebind.（検証方法：原典 AC-74。原典では未チェック）。
- **AC-075**（T-27 追補）: Real provider catalog/capability handling rejects unsupported tool/model/reasoning combinations with actionable errors/retry, preserves saved values on retrieval failure and prevents cross-Agent/project leakage. Catalog absence alone does not prove a legitimate existing custom model unsupported. T-27f must establish the canonical writer/capability-validation boundary, including the current free-form model contract, and prove both unsupported rejection and legitimate-value preservation before acceptance.（検証方法：原典 AC-75。原典では未チェック）。（2026-12-25 のオーナー決定で置き換え：担当と PM に、ツール、モデル、推論を設定する欄は置かない。担当が持つのは名前、アイコン、速さ、性格で、PM はいつも熟練度 3 で動く。保存済みの値は消さない。後継は specs/monitor/agent-presets.md の FR-032 と specs/monitor/launch-resolver.md の FR-025。削除せず明記して残す）
- **AC-076**（T-27 追補）: Legacy/unset/conflicting profiles and project switching preserve source settings and identity with idempotent/recoverable handling; the common surface routes to the exact project rather than an unqualified snapshot. Unknown running values stay unknown.（検証方法：原典 AC-76。原典では未チェック）。
- **AC-077**（T-27 追補）: Existing unit/native tests and real headed Chromium dark/light at desktop and about 400px verify PM/implementation saves, current versus configured values, next NEW launch reflection, project switching/reload and no cross-Agent leakage or console/page errors. The PM conversation/status remains available and duplicate model/reasoning editors are removed.（検証方法：原典 AC-77。原典では未チェック）。
- **AC-078**（PA-1）: 担当を変更する際、登録ツールの起動候補がない場合は保存前に理由を示して拒否し、予約、スケジュールの版、名簿、レジストリ、設定を変更せず、claim や起動を行わない。本人専用の候補がなくても、同じツールの候補があれば、他の起動条件を満たす限り、再割り当て先の本人設定で起動できる。#7775 / PR #7818 で待機中の登録メンバーを選定できるようになったため改訂。（検証方法：既存の再割り当て、候補不足の理由表示、起動設定の復元テスト。）
- **AC-079**（PA-2）: 自身の登録providerに一致するprofileが選択済みの正当なtargetへの再割当はAssignedByYouとexact memberを保持して成功する。busyだけを新しい保存拒否条件にせず、provider/model/reasoning/runtime/permissions/pool順序を変更しない。（検証方法：原典 AC-79）。
- **AC-080**（PA-3）: 旧予約が起動条件を満たさない場合も、削除や自動再割り当てを行わない。通常予約では本人の起動候補の不足または登録ツールとの不一致を示し、先頭候補との違いだけでは拒否しない。明示予約では指定先のプロファイル不足または登録プロバイダーとの不一致を示す。最新の予約情報を読み直し、名簿・キュー・スケジュールの各版を照合する`schedule.assign` または `schedule.reassign` で適合する担当に変更して復旧できる。担当の決まっていない課題は、待っている理由と時刻と一緒に Agents に並び、PM が動いていないときは人がそこで割り当てられる。（検証方法：原典 AC-80）。
- **AC-081**（PA-4）: provider 適合以外の既存 host/project・busy・switch pin・pending claim/delivery・exact replay 防御と legacy unbound pool の挙動を維持する（検証方法：原典 AC-81）。
- **AC-082**（PA-5）: 既存 fixture を使う最小の拒否/不変性・理由表示回帰と正当保存の負例、既存 schedule/固定 tool 移行・復元テストで検証する。新 suite・実共有ホストの再割当・大きなテスト行列を作らない（検証方法：原典 AC-82）。
- **AC-083**: 廃止済み（#7775 / PR #7818 により撤去。PM 裁定 2026-12-19）。旧定義：canonical rosterに存在する無効memberはlive割当が無くてもTeamに同stableID/順序で残り、Restingを示す。selection・履歴・保存設定はreadback/切断再同期/画面reloadで保持し、表示のための登録/設定mutationを送らない。実canonical rosterから消えたmemberを過去cacheから復活させない。（検証方法：原典 AC-83、2026-11-03 追補）。
- **AC-084**: 登録総数、有効人数、Active、並行capacityを区別する。実census終了後も登録memberの行を消さず、起動・停止・再割当・容量変更を表示更新から発火しない。（検証方法：原典 AC-84）。
- **AC-085**（添付修復節）: 既unit回帰のRED→GREEN/独立reviewと、既works-agents headed Chromium dark/light・約400px・reload/切断再同期・console/page error0でAC-084を実測する。既Issueのfinal-head/Windows/CI/coverage/base包含も通常gateであり、局所unitやlistを実headed/配送PASSへ換算しない。 検証はplanの既commandを用いる。新store/backend/schema/permission契約は無い。保存/監査policyの新機能や大きいAgent優先/三粒度割当draftとは分離する。（検証方法：原典 AC-85、2026-11-03。原典では未チェック）。
- **AC-086**（添付修復節）: 元target/operationを保った正常添付は一つのphysical body writeだけを行い、実owner receipt成功後だけAttachedとなって既700ms表示後に隠れる。queue受理・upload100%・空event vectorだけでは成功にならず、他member/別Session/currentworkを変更しない。（検証方法：原典 AC-86。原典では未チェック）。
- **AC-087**（添付修復節）: missing window/tab/Session、handler 前 ProjectContext 不在/foreign 拒否、staging 中の target 置換、owner refusal/timeout/接続喪失、legacy 不足契約は同 operation へ Failed または正直な Unknown を返し、100% Queued に無限滞留せず、自動再送/二重 write/置換 Session への注入を行わない（検証方法：原典 AC-87。原典では未チェック）。
- **AC-088**（添付修復節）: 完了/retired operationの遅いQueued、wrong targetのreceipt、旧operationのsuccess/timer、reentry/reconnectがcurrentoperationのsurfaceを再表示/上書き/隠すことも再注入することもない。既clipboard/drop・backend owner completion testsと最終同headの実headed dark/light/約400px/keyboard・console/page error0で確認する。（検証方法：原典 AC-88。原典では未チェック）。
- **AC-044**（2026-11-09 追補、メンバー設定編集）: Agents の選択メンバー詳細で、名前に加えて利用 tool（Claude Code / Codex 等）、model、推論レベル（reasoning effort）、Fast Mode をその場で編集・保存できる。選択肢は tool ごとの実対応範囲から出し、対応しない項目は理由つきで無効表示にする（例: 非対応 model に reasoning/fast を出さない。#4108 / #4228 の回帰を起こさない）。（検証方法：原典 AC-44（2026-11-09 追補）。原典では未チェック。T-24 の AC-044 とは別内容）。置き換え済み: agent-registry AC-020（PM 裁定 2026-12-23）。
- **AC-045**（2026-11-09 追補）: Codex の Ultrafast モードは、その Codex アカウントで利用可能と判定できるとき（例: Pro 500 プラン）だけ選択肢に出す。利用可否はプラン名の固定表ではなく、Codex 側の実際の可否で判定する。利用不可・判定不能のときは選択肢を出さず、理由を表示する。可否は Codex のモデル一覧（`models_cache.json`）が示すモデルごとの提供速度で判定し、同梱のモデル一覧、未掲載のモデル、速度情報を読めないモデル、モデル未指定（Codex がモデルを選ぶ）は判定不能とする。速度情報を読めなくても、ほかのモデル情報は使う。保存済みの Ultrafast は書き換えず、利用できない設定として表示を残し、選び直せないようにする（検証方法：原典 AC-45（2026-11-09 追補）。原典では未チェック）。
- **AC-046**（2026-11-09 追補）: Fast / Ultrafast は tool ごとに独立した設定として保存し、別 tool へ伝播しない（#4228）。保存した設定は AC-42 どおり次の新規起動から反映され、起動したエージェントの実際の起動引数・設定に反映されたことを、実 headed E2E（dark/light）と launch 引数の検証テストで確かめる。Fast をオン／オフだけで保存する欄（Issues の起動候補）と、実行環境に保存済みの Fastは、Codex では Codex の速度設定として保存または反映し、保存済みの Ultrafast は、その欄を操作しない限り下げない。起動候補の担当を替えたときは、前の担当の速度を引き継がず、新しい担当の保存値を使う（検証方法：原典 AC-46（2026-11-09 追補）。原典では未チェック）。
- **AC-085**（2026-11-09 追補、担当割り当て規則）: Issue Settings に、担当エージェントの選択や優先度を設定する欄が存在しない。担当の候補と優先順位は Agents ウィンドウの一覧（有効なメンバー）の並び順だけで決まる。Agents 一覧で並び順を変えると、保存・再読込・再起動の後も、その順が次の割り当てに使われる（検証方法：原典 AC-85（2026-11-09 追補）。原典では未チェック。添付修復節の AC-085 とは別内容）。（#4777 AC-085、2026-12-24 改訂：Issues の設定画面から Candidates 欄を廃止した。担当は PM が決め、並び順は PM に示す推奨候補の順に使う（launch-resolver FR-001・FR-003）。保存済みの `prefer_for` は使わない）
- **AC-086**（2026-11-09 追補）: Issue の担当は次の順で決まる。(1) Issue 側に担当エージェントが明示指定されていれば、その人。(2) 明示指定が無ければ、同じ project・同じ SPEC/Issue の前回担当（AC-026 の条件どおり、共通名簿で idle かつ eligible のとき）。(3) どちらも無ければ、Agents 一覧の上から順に最初の空いている有効メンバー。明示指定された人が作業中のときは、その Issue は待機し、別の人には回さない。待機の理由を Issue と Agents に表示する（検証方法：原典 AC-86（2026-11-09 追補）。原典では未チェック）。
- **AC-087**（2026-11-09 追補）: Issue 側で担当エージェントを明示指定・解除する操作がある（Issues の Kanban カード/詳細から）。明示指定の有無と指定先は Issue 上と Agents の「次の担当予定」（AC-033）に表示される。明示指定が無い Issue に、PM や Monitor が勝手に担当を固定しない（検証方法：原典 AC-87（2026-11-09 追補）。原典では未チェック）。（廃止済み：設計正本 #7007 項目 37,116,127,137,139 の決定「課題カンバン／キューボード…は…入れない／作業画面（カンバン含む）は廃止し」により、この行のうち「課題カンバン／キューボード・作業カンバン」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-088**（2026-11-09 追補）: (1)〜(3) の各経路と、明示指定先が作業中で待機する場合、前回担当が作業中で一覧順に回る場合を、既存の schedule の回帰テストで正例・負例として確認する（検証方法：原典 AC-88（2026-11-09 追補）。原典では未チェック）。
- **AC-83a**: 廃止済み（#7775 / PR #7818 により撤去。PM 裁定 2026-12-19）。旧定義：Team 一覧の休止 member 行に「復帰」操作があり、押すとその member だけが enabled に戻る（同じ stable ID・名前・tool・履歴を保持する）。人数を増やす操作で別の休止 member が戻ることはない（検証方法：原典 AC-83a、2026-11-10 追記）。
- **AC-83b**: 廃止済み（#7775 / PR #7818 により撤去。PM 裁定 2026-12-19）。旧定義：新規登録が既存の休止 member の名前と衝突したとき、エラー文はその member を名指しし（例: 「小田 洋平（grok）が休止中で同じ名前を使っています」）、Team 一覧の該当行へ移動できる。利用者は、その member の復帰か、AC-50 の rename かを選べる。（検証方法：原典 AC-83b）。
- **AC-83c**: 廃止済み（#7775 / PR #7818 により撤去。PM 裁定 2026-12-19）。旧定義：AC-83a / 83b を、休止 member を含む roster を入力にした unit 回帰と、実 headed（dark / light）で検証する（検証方法：原典 AC-83c）。

### #7007 設計項目からの統合（2026-12-05、バッチ B18）

- **AC-089**: プロジェクト側のエージェント画面の各カードに、推論・速度・性格のチップと環境変数のチップが無く、実行環境と使用量の表示がある（検証方法：画面の表示確認）（#7007 項目129）。
- **AC-090**: エージェント履歴に PM の行が含まれ、担当予定には PM が現れない。画面の見出しが「エージェント履歴・予定」であり、履歴の表の列名が「実行環境」である（検証方法：画面の表示確認）（#7007 項目169・項目140の是正単位 (a)）。

### 再オープン: キャンバス状態とコードの撤去（2026-10-23 PM 裁定、comment6364456462）（原典）

- **AC-R1**: ウィンドウの位置・サイズ・viewport・camera を保持する状態（WindowCanvasState / PersistedWindowCanvasState / CanvasViewport / canvas_bounds）を製品コードから削除し、タブ／分割の配置はそれ自身のモデルだけで表現される。
- **AC-R2**: 既存の保存データ（旧 canvas geometry を含む）を読み込んでも起動・復元が失敗せず、旧フィールドは無視または一度だけ移行される（migration テストで固定）。
- **AC-R3**: フロントエンドに off-canvas placement / world-space 境界の分岐が残らない（構造契約テストで canvas 由来の配置分岐が 0 件であることを固定）。
- **AC-R4**: 内部名の canvas_ready 等の準備通知は、意味を表す名前へ改名するか、残すなら理由を README/コードコメントに明記する。
- **AC-R5**: 既存の unit / E2E（headed dark/light）/ 復元テストが通る。

### 2026-10-26 最新人間要求: Works表示行数設定（T25受入補正）（原典）

- **AS-T25-WORKS-LINES**: 3/中間/10を選択でき、無効値をcanonical設定へ保存せず、設定変更が通常Works/readonly previewへ即時反映しreload/native restart後も保持される。旧設定無しは3。（置き換え、2026-12-25、オーナー決定：行数は設定にしない。出すのは最後の 3 行で、長く読む時は端末を 1 つの大きさで開く。保存済みの値は設定ファイルに残す）
- **AS-T25-WORKS-RAW**: 実Session/runtimeの実解析terminal文字・改行・順序を保持し、表示例やAI要約を出荷しない。入力/footerを勝手に削除せず、previewとnative inputを区別する。
- **AS-T25-WORKS-KEEP**: 既存全Works情報・Fleet/各Work graph・履歴/Past・PM/PM可・Open terminal/戻る/前後Work/native inputを保持。通常/readonly split、狭幅、dark/lightで到達可能、ログ選択/scroll/resizeをterminal誤遷移にしない。

### Issue #4777 delivery prerequisite — refresh broker eligibility and host admission (PM 0460 supplement)（原典）

- **AC-4777-IC-1**: Preserve the ManualRefreshBrokerClock, old-deadline/before-rest None assertions, the full 30-second quiet reset, exact rest progression, repository identity, desired_epoch and payload assertions. At the eligible post-deadline instant, observe successful host admission using the existing bounded fixture mechanism without advancing the injected clock, adding another submission, or changing production code, thread count, process deadline, thresholds, or hook behavior. Prefer an existing causal event; where no public admission event exists, document why the existing bounded condition observer is needed and keep its existing watchdog bound. An absent claim must still fail.
- **AC-4777-IC-2**: Record the original hook/default failures and review the exact two-hunk candidate independently before editing. Prove that the chosen observation cannot admit a semantically premature/wrong-repository/wrong-epoch claim or hide a genuinely absent claim. Record admission uncertainty separately from clock eligibility; do not assert the unmeasured original root cause as proven.
- **AC-4777-IC-3**: Register and run the two exact cases and three consecutive identical default-parallel whole index_coordinator module executions with retries zero, preserving existing ignored tests and hygiene/fmt/scoped Clippy. Retain actual platform/commands/source fingerprint and every failure. Then pass ordinary commit hooks, the original #4777 final-HEAD canonical matrix/real headed checks and mandatory CI/coverage; confirm normal base inclusion before claiming delivery. These checks do not authorize production performance experiments or weaken existing acceptance.
- **AC-4777-IC-4**: Before implementation, copy this bounded scope and acceptance into the canonical Issue #4777 spec/plan/tasks, read each changed section back, and obtain independent exact review. Stop at a specific owner decision if the minimal repair requires production broker changes, broader infrastructure, another writer's hunk, or a native scope refusal. Do not bypass the Issue Monitor, manufacture a new Work/ECR, repeat the failed comparison beyond its exhausted cap, force/skip hooks, or relabel old failures.

### T27b.4b/c PM2048298e finite fleet caller repair and visual provenance investigation (2026-11-01, Hikaru)（原典）

- **AC-4777-FC-1**: Preserve the original registered-PM, predecessor Session, PID:start and missing-runtime negatives and final physical-close assertions. Measure a private fixture prefs-lock refusal as pre-effect WouldBlock and verify the exact target Session/ArcPTY/PID:start/current/live/claims are unchanged; release that owned lock before an identical request can succeed. No operational host lock or verification lease is manipulated.
- **AC-4777-FC-2**: Connect the exact final positive-close caller to control_fleet_request_after_prefs_contention. Preserve its existing hang guard, strict refusal prefix/request/target match, unchanged action, authority checks and original positive outcome. Preserve original CI job124779785519 RED, provenance and uncertainty; independently review the precise test-only patch before applying it.
- **AC-4777-FC-3**: Run the existing exact caller and related existing pane-control cases, hygiene/fmt/scoped Clippy; then ordinary commit hooks and fresh final-HEAD original full matrix/headed, required CI/scoped coverage/normal base. Provide immutable base/head/patch SHA/file-function-hunk, owner no-collision ACK and raw RED/GREEN packet to the authorized Issue #6622 integrator; no whole donor/wholefile/dirty import or whole-parent dependency.
- **AC-4777-VI-1**: One original T20a reproduction theme, original scenario, original timeouts and retries zero. Capture actual operation IDs, request digests and non-secret mode/resume/context differences with old/new Session/PID/window and FIFO/OFF/ON/dispatch order. Preserve raw failure and cleanup. Do not log full env, credentials, arbitrary serialized command bodies, or manufacture values from the removed original fixture home.
- **AC-4777-VI-2**: Attribute the actual differing field and caller, separating identical captured replay from separate preparation and the new successor operation. Keep original all29 PASS, original unexpected visual finding and prior-occurrence packet distinct. A healthy successor alone does not classify the predecessor refusal as expected.
- **AC-4777-VI-3**: If the shared adapter produces the conflicting request, repair only its proven owner hunk and reverify a new HEAD. If the existing Issue #4735 seam also reproduces on a verified baseline and violates none of this slice's actual AC, retain the explicit #4735 residual and continue #4777 delivery. If this slice requires absence of that error, keep the bounded repair as a prerequisite despite prior occurrence. Missing evidence remains unmeasured; no blind full-matrix repetition or generic human/PM approval wait.

### T4 Works reactivation continuity — bounded owner addendum (2026-11-01)（原典）

- **AC-4777-WR-1**: Repeated Works → another surface → Works activation with existing output and the same exact identity/size preserves the row, selection, native root/runtime, preview content and scroll state; no active Works frame becomes empty merely due to activation. Observe frames/mutations and actual output, not only the final DOM.
- **AC-4777-WR-2**: Initial mount/unready/unfit, actual layout/grid change, pending output/refresh and snapshot recovery continue to render and synchronize correctly. Reuse existing eligibility/refresh primitives; do not remove their guards or extend timeouts to pass.
- **AC-4777-WR-3**: Current live empty still removes retired entries; unknown is distinct from zero. Foreign/stale/new-generation metadata cannot restore prior terminal access or input. Background metadata updates preserve valid same-identity presentation without certifying stale process state.
- **AC-4777-WR-4**: Existing list/full/split/read-only navigation, input/focus/scroll and preview-settings behavior remains correct. Fresh canonical headed Chromium dark/light proves continuity and assertions, zero console/page errors and owned cleanup; record User Verification Result: n/a (autonomous) and separate Agent Visual Check. Full finalHEAD/CI/scoped coverage/normal-base delivery remains unfulfilled until actually achieved.

### PA 有限範囲: 予定保存と起動受付の静的適合性（PM c405dc2b、2026-11-02 JST） ＞ User Stories / Acceptance Scenarios（原典）

- **AS-PA1**: target memberを実際に変更する再割当では、3 CASが正しくてもtarget自身の登録providerに一致する選択profileのないtargetを保存前に拒否し、関連canonical bytesとrevisionは変わらない。
- **AS-PA2**: 自身の登録providerに一致するprofileが選択済みの正当なtargetは従来どおり保存でき、busyだけで拒否されない。
- **AS-PA3**: 旧予約を保持したまま、通常予約のprimary不一致と、明示予約先の登録provider/profile不一致または選択profile不足を区別できる。
- **AS-PA4**: fresh schedule snapshotの3 CASと正しいsource memberを使い、適合するtargetへの既存issue.monitor.schedule.reassignで修復できる。別member/toolへの自動書換えはしない。

### 2026-11-10 追記: Works の全行を Agents に対応させる（ユーザー指摘）（原典）

- **AC-WR1**: Works に出る稼働中の行（実装・独立レビュー・PM を含む）は、すべて Agents 上の行と 1 対 1 で対応し、相互に移動できる。名簿にいないエージェント名だけが Works に出る状態を作らない。
- **AC-WR2**: 独立レビュー窓の身元は、次のどちらかで名簿と整合させる。(a) 名簿の idle な member を、実装担当とは別人として割り当てる。(b) 名簿とは別の「レビュー」区分として Agents に表示し、レビュー対象 Issue と実装担当を示す。どちらを採るかは設計で決め、採らなかった案の理由を plan に記録する。
- **AC-WR3**: 独立レビュー窓を含む Works / Agents の対応を、unit 回帰と実 headed（dark / light）で検証する。

### 2026-11-10 改訂: 名前は共有、担当は排他にしない（ユーザー指示）（原典）

- **AC-SH1**: 同じ member を project A と B で同時に担当させても起動が拒否されず、Agents の同じ行に両方の担当（project 名・Issue・状態）が出る。project 内での二重担当は従来どおり防ぐ。
- **AC-SH2**: AC-SH1 を、二 project 同時 admission の unit 回帰と実 headed（dark / light）で検証する。

### Codex explicit speed and owner admission interoperability (2026-11-12 amendment)（原典）

- **AC-SI1**: both existing Rust regressions prove normalized matching admission and explicit-speed stale rejection; T20a passes in both themes from ordinary launch through restart, force requeue and Works. Require fresh complete AC-derived canonical evidence at the source head and final pushed head plus mandatory CI before finite delivery (PM ruling f1b46c2f, 2026-11-14).

### Native renderer reentry paint completion (2026-11-12 amendment)（原典）

- **AC-NRP1**: the existing configured-native renderer E2E passes both themes with a fresh complete-paint or correlated fully-applied own-snapshot baseline, safe subsequent output, the same xterm/connection, a physical current-screen composer and the own sent/current-grid witness. Preserve exactly64 genuine ordered history lines without duplicates, the single exact input/native response, no tools, native identity/version/hash, all later reading/scroll/Works/snapshot/input checks and exact cleanup. Require actual headed dark/light console/page errors0 and fresh complete AC-derived canonical PASS at the source head and final pushed head before Ready/delivery (PM ruling f1b46c2f, 2026-11-14).

### 原典の ID なしの規範的な箇条（2026-12-09 照合、転記時に付番）

- **AC-091**: 既存AC-7/T-6の最終移行として、起動・project切替復元、settings:open、focusOrSpawnPreset、frameWindow、通知/リンク遷移をrailの単一/2面hostに統一する。旧座標・viewport・groupは表示に使用せず保存データ互換性を保つ。world grid/stage/minimap/pan/zoom/窓drag/resize/ungroupをDOM/JS/CSSから撤去。Settings/Board/Issuesを初期focusにした旧データ復元と各入口をdark/light実headed Chromium、console/page errorゼロで検証する。Issue #5595のAC-1〜5が本sliceの受け入れ基準。（元は ID なし、転記時に付番。原典「Issue #5595: キャンバス撤去の受け入れ補足」の本文）
- **AC-092**: IssuesからSettingsへ移動して戻る場合、Issues/Settingsを同時にsplitする場合、旧Settings-Issues状態をreload/restoreする場合のいずれも、選択中の面・見出し・内容が一致する。単にSettingsの見出しを隠す変更は独立化の完了としない。Kanbanと設定の既存モデル・保存操作・project分離を保持する。（元は ID なし、転記時に付番。原典「Requirements / Acceptance Scenarios」の本文）
- **AC-093**: Windows実環境追加受入（コメント6410707340）: 旧AC19/20/35のfixture/過去証跡は保持するが、v9.145.0/Windowsの欠測原因を解消した証拠として流用しない。T21.6c/d/eは実環境計測・根因修復・再検証まで未完了。unknown/partialを0にせず、対象agentを黙って除外せず、native conversation重複を二重計上しない。（元は ID なし、転記時に付番。原典「T25 approved UX integration / 6410787337」の「Windows実環境追加受入」の段落）
- **AC-094**: User scenario: In Agents, identify the PM role and its exact assigned project, edit its tool/model/reasoning through the same editor component and shared view model used for implementation Agents, then distinguish the configured profile from the currently running profile. Return to the project PM surface for conversation/status. Change projects and verify that edits affect only the selected exact role/member/project.（元は ID なし、転記時に付番。原典「T-27 addendum: PM launch editing in Agents (PM Board ruling, 2026-10-31)」の「User scenario:」の段落）
- **AC-095**: source==targetのno-opは従来のCAS/source/pin/in-flight/enabled/local検証と無変更readbackを保持し、新しい静的保存拒否を追加しない。その成功は起動可能性を意味せず、旧不適合の理由は既存launch_exclusionから取得する。不変性は既存の正常preflightで初期化済みcanonical prefs/registryに対する再割当actionの前後を同じ境界で比較する。初期import/mirror replayの仕組み・既存条件は変更しない。（元は ID なし、転記時に付番。原典「受け入れ基準（PA-1〜5との対応。全件未実装）」のAC の後の段落）
- **AC-096**: 実装時は既存関連testのbaseline後、PA回帰の意図したRED→最小GREEN→既存module確認を行う。候補コマンドは plan のvalidation節に示す。今回のplanningでは実行しない。各コマンドは対象test実行件数・exit0を確認し、0件選択をPASSにしない。通常のfresh verify.plan/verify.run・レビュー・必須CI/スコープ別coverage・auto-merge・base包含を別途満たすまで配送を認定しない。（元は ID なし、転記時に付番。原典「Success Criteria / Verification」の本文）
- **AC-097**: 成功基準: 既pm-chat Node fixture・既work_projection/owner/transport contract・既file-drop-attachments headedを使い上記正負が実PASS。実コマンド/期待はplan/tasksの既最終matrixへ統合し、0 selectedを成功にしない。User Verification Result: n/a (autonomous)、Agent Visual Checkは実測別行。旧incidentとのsamefile/op/producerとwheel直接因果はUNKNOWNのまま、元Windows FAIL/必須CI13/scopedcoverage/正常base配送のgateを保持する。（元は ID なし、転記時に付番。原典「受け入れ基準 — 有限添付 Queued 修復」の「成功基準:」の段落）
- **AC-098**: 受入解釈（AC-73/74/76/77を置換しない）: 旧gear/commandと復元済Settingsの PM宛て経路もAgentsへ到達し、空の専用tabを残さない。global member既定と project PMprofileを混同せず、現/復元Workのrecorded値は変更しない。保存後に 再読・project切替・次NEWで実効設定を確認する。不完全/不明/foreign応答では 直前の既知own操作設定を保持してunavailable/disabledを示し、正本値を捏造しない。 profile tokenやconfigured memberが無いことだけで、正当なown ops snapshotまで 未知にしない。書込handlerも同じown ops条件で送信を拒否する。（元は ID なし、転記時に付番。原典「PM設定の Agents 統合 — Board c8c47598 の明示追補（2026-11-03）」の「受入解釈」の段落）
- **AC-099**: User story: enabledかつassignment=Noneの選択済みmemberへ明示予約したIssueは、GUI再起動とstopped Session削除後でも次scanで同じmember自身のprofile/providerを使って起動できる。別の選択済みmemberへfresh CASでreassignした場合も同様である。通常のqueue_order/unreservedは従来primary制約を保つ。（元は ID なし、転記時に付番。原典「Issue #6749: 明示予約先の固定toolによる起動（PM be9391bc、2026-11-07反映）」の「User story:」の段落）
- **AC-100**: User scenario: project B saves the same member's explicit Codex speed and model/reasoning. Project A can launch its assigned queued Issue through ordinary Issues while retaining A's permissions/routing and the member identity. Matching effective settings must not be falsely rejected as stale.（元は ID なし、転記時に付番。原典「Codex explicit speed and owner admission interoperability (2026-11-12 amendment)」の「User scenario:」の段落）
- **AC-101**: Success criteria: use the existing owner_rejects_stale_fresh_selected_member_tuning and issue_7016_owner_admission_revalidates_same_decision_prefs_churn tests for RED/GREEN matching admission from the actual wizard with legacy true plus explicit speed. Preserve their stale-speed rejection. Existing T20a headed dark/light retains saved legacy true and explicitly shares Fast; positively assert effective legacy false and speed options in persisted launch_args and actual argv. Preserve identity, model/reasoning, project permissions/routing, launch counts, restart, force requeue, Works, cleanup and zero console/page errors. The complete canonical matrix derived from the current acceptance criteria, including all required native and headed scenarios, is mandatory at both the source head and final pushed head for finite delivery (PM ruling f1b46c2f, 2026-11-14).（元は ID なし、転記時に付番。原典「Codex explicit speed and owner admission interoperability (2026-11-12 amendment)」の「Success criteria:」の段落）
- **AC-102**: User scenario: return from Works to the same owned native PM, preserve the genuine history and current physical-screen composer on the fitted grid, and prove a fresh settled baseline through a complete own native content paint or a newly applied authoritative own snapshot with safe subsequent output.（元は ID なし、転記時に付番。原典「Native renderer reentry paint completion (2026-11-12 amendment)」の「User scenario:」の段落）
- **AC-103**: Success criteria: the saved real full07 dark/light snapshot-repaired reentry and real native full/partial paint pass the candidate contract. Old/missing/unapplied/uncorrelated snapshots, missing receipt ranges, changed runtime/connection, history-only composer, trailing incomplete updates and newer destructive output without later content paint or snapshot repair fail. Preserve the original native paint rejections for cross-completed-frame mixing and composer-before-last-erase. Correlated same-runtime application proves freshness; physical current rows prove composer placement; existing native rollout equality and exact64 ordered history checks prove genuine content; own sent/current dimensions prove the fitted frontend grid. The existing actual-native headed command must pass all12 tests in dark/light under checkout/freshHOME/Node22 with unchanged provider/model,400px, console/page errors0 and exact cleanup. These offline checks supplement actual existing E2E RED/GREEN, never replace it. Keep all of these acceptance behaviors in the current AC-derived canonical matrix; the historical 81/16 command count is superseded by PM ruling f1b46c2f (2026-11-14). Repetitions explicitly required by an acceptance criterion remain mandatory.（元は ID なし、転記時に付番。原典「Native renderer reentry paint completion (2026-11-12 amendment)」の「Success criteria:」の段落）
- **AC-104**: PM の登録と保存 Session の帰属が矛盾した場合は、合わなかった項目と期待値を示す。Restart は他プロジェクトの窓を閉じず、未確認の登録を解除せず、拒否理由と次の操作を要求元の Agents に返す。PM 帰属修復では現在のプロジェクトの誤登録だけを解除し、元の Session と他のプロジェクトの登録を保持する。所属を確認できる候補を明示選択して登録するか、新規会話を開始できる。登録済みの正常な PM は上書きできない。入力待ちの場合は理由を表示し、停止期限を過ぎた場合は保持中の作業と強制停止の確認操作を表示する（裁定52）。
  - Register selected Session が無効なときは明示選択が必要なことを画面と読み上げの両方で伝える。修復候補には作成時刻を相対時刻とローカル時刻で示す。候補と確認文には同じ短縮 ID と候補番号を使い、同じ接頭辞の候補も区別できるようにする。選択後は ID 全文を展開して確認でき、登録では元の ID を送信する（#8920）。
- **AC-105**: #7775 の受け入れ基準に従い、メンバー単位で選定を永続的に無効にする設定を持たない。実行中・エラー・レート制限などで一時的に選定対象から外れたメンバーは、原因が解消すると操作なしで選定対象に戻る。プロジェクトの停止時は新規割り当てを止め、稼働中の作業が終わってから停止する（#7728 / PR #7856）。

- **AC-107**: 起動候補に入っているメンバーも、Agent roster から削除でき、Project Manager に選べる。候補は同じツールの別のメンバーが引き継ぐ。いなければ残りの候補をそのまま使い、候補が無くなる場合は別のツールのメンバーが引き継ぐ。引き継げるメンバーがいなければ操作を拒否し、別のエージェントの追加を案内する。起動待ちの作業が使っている候補は、起動が終わるまで拒否する（検証方法：名簿の保存テストと、削除・再読込の実 headed テスト。#4777、2026-12-24）。
- **AC-106**: Agents の PM 状態行は初回読み込みと Starting を区別する。起動中は停止・巡回中と併記せず、起動完了・失敗時は同じ行を更新する。ステータスストリップも同じ通知を使う（#8511）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- issue-kanban-queue-surface（#4499。先行する Issue サーフェスの Kanban 化）
- agent-tier-auto-selection（#4774。段の決定ロジック）
- issue-window-primary-surface（#3671。プレビュー）

関連する既存 Issue: #5595（キャンバス撤去の受け入れ補足）、#6749（明示予約先の固定 tool による起動。FR-6749 と PA 節の改訂）、#4108 / #4228（tool ごとの設定範囲の回帰対象）。

## 設計

AC-3 / AC-4 の改訂（2026-10-05、PM 裁定）: 正本 spec と PM の plan が別の操作モデルを指していたため、PM が正本側を改訂した。裁定 1 — クローズは入れる。ただし画面を閉じるだけで、エージェントを停止させてはならない（窓を閉じて作業を失う事故が繰り返されているため。エージェントの停止は Issue Monitor の責務）。裁定 2 — 面ごとの独立タブ列は取り下げ、surface 選択を正本にする。各面が開く対象を独立に選べる形とし、同じ対象を両面で開けることを要求に加えた。取り下げた「独立タブ列」は明記して残し、将来必要になったら別 Issue で起票する。

その後の改訂の流れ（原典の記録）: 2026-10-22 に旧キャンバス chrome の完全撤去とキャンバス状態・コードの撤去で再オープン。2026-10-24 に Agents 面のリスト形式化（AC-002／AC-010／AC-003 の改訂）と、名簿と Works 面の分離で再オープン。2026-10-25 に承認モックとの一致（AC-035）と PM の名前・役割の 3 面一致（AC-036）。2026-10-26 に user rail の改訂（AC-037〜AC-039）、登録エージェントの利用ツール固定（AC-040〜AC-043）、Issues の Project Settings からの独立（T-24、AC-044〜AC-049）。2026-10-27 に登録の具体化（T-25、AC-050〜AC-061）。2026-10-30 に Project settings の重複 Max active 操作の廃止（T-26、AC-062〜AC-065）と Agents の gwt 全体共通名簿化（T-27、AC-066〜AC-072、追補 AC-073〜AC-077）。2026-11-01 に T4 Works reactivation continuity の bounded addendum。2026-11-02 に PA（予定保存と起動受付の静的適合性、AC-078〜AC-082）。2026-11-03 に無効メンバーの一覧保持（AC-083〜AC-085）と添付 Queued 修復（AC-086〜AC-088）。2026-11-07 に #6749（FR-6749）が PA の明示予約制約を改訂。2026-11-09 にメンバー設定編集と担当割り当て規則のユーザー追補。2026-11-10 に休止メンバーの可視化と指名復帰（AC-83a〜AC-83c）、Works の全行と Agents の対応、名前共有・担当非排他の改訂（AC-068 改訂）。2026-11-12 に Codex explicit speed の相互運用（FR-SI1／FR-SI2）と native renderer reentry（FR-NRP1／FR-NRP2）の amendment。配送証跡と受入記録は原典 artifact の各節が保持し、本仕様の Issue は open のまま改訂が続いている。

## 変更履歴

- v20 r1（2026-12-25、#9052）：意味変更。担当と PM のツール、モデル、推論を画面で設定しないオーナー決定を反映し、食い違う要件に「置き換え」と後継を明記した。既存の文面は変えていない。
- v16 r1（2026-12-23、#4777）AC-045 に Ultrafast の可否の判定元と、保存済み設定の扱いを追加。
- v19 r1（2026-12-24、#4777）AC-044（2026-11-09 追補）を agent-registry AC-020 で置き換え済みとし、AC-046 から実行環境の編集欄を外した。
- v18 r1（2026-12-24、#4777）AC-046 に、Fast をオン／オフで保存する欄の Codex での扱いと、担当を替えたときの速度の扱いを追加。
- v17 r1（2026-12-23、#4777）AC-045 で、モデル未指定と読めない速度情報を判定不能とし、利用できない保存済み設定を選び直せないようにする。
- v15 r1（2026-12-23、#8511）FR-T27-PM5 と AC-106 に PM 起動中の表示条件を追加。
- v14 r1（2026-12-22、#8530、#8533）AC-104 に PM の帰属不一致時の診断と再起動拒否の表示を追加。

- v1 r1（2026-12-04）：初版。Issue #4777 から転記（#8148 第12弾）。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B18 として、項目129・169 と項目140の是正単位 (a) を統合し、FR-004〜FR-006・AC-089・AC-090 を追記した。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-08、#8149）：機能要件 3 行・受け入れ基準 52 行（計 55 行）の文面を、原典（Issue #4777 の spec コメント）の同じ ID の定義の全文に差し替えた。v1 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・ほかの節は変更なし。行末の注記は、FR-NRP1／FR-NRP2 の「要旨」の表記と、AC-032 の原典の箇条を要約した括弧書き（全文への差し替えに伴って外した）を除き変更なし。
- v2 r2（2026-12-08、#8149）：原典（Issue #4777 の spec コメント）に ID つきの定義行があるのに仕様に ID も文面も無かった 機能要件 12 行・受け入れ基準 33 行（計 45 行：AC-R 系 5、AS-T25-WORKS- 系 3、FR-T27-PM 系 4、AC-4777- 系 14、AS-PA 系 4、FR-PA 系 3、FR-AQ- 系 4、FR-PM- 系 1、AC-WR 系 3、AC-SH 系 2、AC-SI 系 1、AC-NRP 系 1）を、原典の ID のまま・原典の文面のまま追記した。同じ系列の並びがあるものはその並びへ、無いものは各節の末尾に原典の節名を小見出しにして置いた。既存の行と ID は変更なし。原典でユーザーストーリーの行の途中に書かれている AS-PA1〜AS-PA4 は、定義ごとに行を分けた。原典のチェック欄は持ち越していない（追記分のうち原典で未チェックのものは AC-WR1〜AC-WR3）。
- v3 r1（2026-12-09、#8149）：原典（Issue #4777 の spec コメント 6919195972、「Requirements / Edge Cases」）で FR-PA3 の直後に続き、仕様のどこにも無かった「境界: …」の行（FR-PA1〜FR-PA3 が扱う境界条件。1 行）を、FR-PA3 の行の末尾へ原文のまま戻した。ID・既存の文面・ほかの行は変えていない。
- v4 r1（2026-12-09、#8149）：原典に同じ ID の無い行を原典（Issue #4777 の spec コメント 6919194962／6919195504／6919195972／6919196346）と箇条単位で照合した。差し替え 1 件（AC-085 の 1 つ目〔原典の「無効メンバー一覧保持の有限修復」節の AC-85。行の括弧書きは「添付修復節」のまま〕：原典で AC-85 の直後に空行なしで続く「検証はplanの既commandを用いる。…」の 1 行が落ちていた）。原典の ID なしの規範的な箇条で仕様のどこにも無かった 40 件を、原典の文面のまま追加した（機能要件 FR-007〜FR-030 の 24 件：既存 AC の改訂・追補の本文・T-26／T-27 の設計と改訂関係・2026-11-10 改訂の箇条など。受け入れ基準 AC-091〜AC-103 の 13 件：ID なしのシナリオ・成功基準・受入の段落。「対象外」へ PA 節の Out of Scope 1 件、「振る舞い」へ T-24／T-25 のユーザーストーリー 2 件）。既存の ID の付け替えはない。原典で要件の群の後ろに空行をはさんで付く「Out of Scope:」「Non-goals:」「受入は…」の段落は、付け先が未決のため追加していない。
- v5 r1（2026-12-10、#8149）：段落単位の欠け 5 件を原典（Issue の spec コメント）から補った（オーナー裁定 2026-12-10「原典から補って着地させる。補った箇所が分かる形で」）。対象外に 5 行（「Out of scope:」「Non-goals:」の段落）。文面は原典のまま、補った行は行末に「補完 2026-12-10」と出所を付けた。既存の行は変更なし。
- v6 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 2 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：AC-001、AC-087。文面は変えていない。
- v7 r1（2026-12-10、#8149）：2026-12-10 のオーナー裁定と食い違う AC-053・AC-054 に「置き換え」を明記した。 既存の文面は変えていない。
- v8 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 1 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：AC-037。文面は変えていない。
- v9 r1（2026-12-14、#8576） FR-T27-PM1・FR-025 の PM 起動プロファイルを端末共通の `machine-state/pm-settings.json` に変更した。プロジェクト別の一時停止と登録は `project-state/agents.json` に保存する。
- v10 r1（2026-12-14、#8553） AC-024 で端末の名簿とプロジェクトの履歴を分離し、AC-104 に帰属修復、入力待ち、強制停止の確認条件を追加した。
- v11 r1（2026-12-19、#4777 PM 裁定） #7775 / PR #7818 に合わせて個別休止と復帰の要件を廃止し、AC-083・AC-83a〜AC-83c を旧定義として残した。FR-023 に旧データの移行、AC-085 に現行の検証範囲、AC-105 に自動復帰とプロジェクト単位のドレイン停止を明記した。
- v12 r1（2026-12-20、#4777 PM 裁定） #7775 / PR #7818 に合わせ、AC-078 で登録ツールの候補がない場合と一般候補から本人の設定を使える場合を区別した。
- v13 r1（2026-12-20、#4777 PM 裁定） #7027 / PR #7039 で、先頭候補とツールが違う空き担当も自動予約の対象になった。`schedule.rs:2089` で通常予約も本人のツールを使うことを検証している。 旧 FR-PA2「queue_order/unreserved のprimary/provider条件は維持する。」と旧 AC-080「旧不適合予約を削除・自動再割当せず、通常予約のprimary不一致と明示予約先の登録provider/profile不一致またはprofile不足の原因を表示する。fresh 3 CAS付きの既存schedule.reassignを利用でき、正常な明示操作で回復する。」を改訂した。
- v24 r1（2026-12-25、#4777）AC-066 と AC-070 に、後の決定で置き換わった部分を明記した。AC-070 に、担当履歴のモデルをセッションの記録だけで示すことを追加した。
- v23 r1（2026-12-24、#4777）Candidates 欄の廃止を AC-085 に、`prefer_for` を使わないことを AC-078 に反映し、起動候補に入っているメンバーの削除と PM 選定を AC-107 に追加した。
- v20 r1（2026-12-24、#8526）意味変更。自動の割当が無くなったことに合わせ、AC-080 に、担当の決まっていない課題の表示と、人による割当を加えた。
- v21 r1（2026-12-24、#7007、モック v4 の反映）：Works 面の画面での名前を、モック v4 に合わせて「Monitor」にした。レールの入口もこの名前で置く。表示する内容は変えていない。
- v22 r1（2026-12-24、#7007、モック v4 の反映）：AC-120 を加え、止まっている理由、Blocked の内訳、プロジェクトの開始・停止、開いた端末からの停止と再開を Monitor に置いた。AC-030 の時刻を UTC から見る人の時計の時刻に改め、課題番号から課題を開けるようにした。
- v24 r1（2026-12-25、#7007、全体のモックの反映）：AC-121〜AC-133 を加え、Monitor を 4 つの見方（今、端末を並べる、担当の記録、実績）にし、一覧と詳細、次に始まる課題、手が空いている担当、開いた端末の見出しと詳細を、決まった全体のモックに合わせた。AC-018 と AC-021 は、詳細が横に出る幅での扱いを改めた。AC-130〜AC-133 は、モックに無かった今の決まり（始まらない理由、途中で終わったエージェント、足りない記録、止めた課題の扱い）を、モックの部品で足したもの。各行の出力の末尾（AC-017）と、見出しの稼働の数の分け方（状態の帯と共通）は変えていない。
- v25 r1（2026-12-25、#8526）：意味変更。AC-045（T-24）と AC-055（T-25）のうち、自動補充に関わる部分に置き換えを明記した。
- v26 r1（2026-12-25、#4777）AC-069 に、他プロジェクトの担当を選んだときの行き先と、Session がもう開いていないときの扱いを補足した。
- v27 r1（2026-12-25、#7007、モック v4 の反映）：AC-006 に、詳細を閉じて元の行にフォーカスを戻した時は説明を出さないことを加えた。
- v28 r1（2026-12-25、#4777）AC-070 に、履歴のプロジェクト名とリポジトリの示し方と、別のリポジトリで記録されたセッションの扱いを補足した。
- v29 r1（2026-12-25、#4777）AC-056 に、後の決定で置き換わった項目（Cost、WAITING、Active の件数）を明記した。
- v30 r1（2026-12-25、#7007、オーナー決定）：意味変更。AC-124 に、検証の枠を順番の有無に関係なく出すことを加えた。
- v31 r1（2026-12-25、#7007、オーナー決定）：Monitor の行に出す端末の行数の設定をやめ、3 行に決めた（AC-057、AS-T25-WORKS-LINES に置き換えを明記）。
- v32 r1（2026-12-25、#7007、オーナー決定）：意味変更。画面の 2 分割をやめた（AC-004 と前提に置き換えを明記）。Monitor の「Open a shell」は、動いている Shell があればその画面に戻る（AC-134）。 AC-122 に、長い題名の出し方を足した。
- v33 r1（2026-12-25、#7007）：Results の置き場所を、Monitor から「Tasks」の画面へ移した（AC-121・AC-127 に注記）。
- v34 r1（2026-12-25、#7007）：意味変更。PM とエージェントの名前とアイコンを、端末の題、左の並び、下の帯から外した（FR-009）。
