---
id: pm-self-completion-operations
title: PM が自律的に完結できない操作の棚卸しと実装 — 人間に投げている作業を機能に落とす
area: pm
version: 9
revision: 1
status: current
depends_on: []
issues:
  - 4249
  - 8617
  - 9979
supersedes_issues:
  - 4249
---

# PM が自律的に完結できない操作の棚卸しと実装 — 人間に投げている作業を機能に落とす

> 転記注記: 原典は Issue #4249 のコメント格納型 SPEC（spec=コメント ID 7219444422／7219444852、2026-11-27 再投稿 2 部。plan=コメント ID 7219449740／7219450224、tasks=コメント ID 7219455063／7219455478）。基底（FR-001〜FR-007・AC-1〜AC-9）に、原典内の追補・子 Issue 節（2026-09-11 の FR-006／FR-007 追加、2026-09-24 の FR-007a／FR-007b と AC-10〜AC-13、2026-10-15 の AC-14〜AC-19、#4800 節、#5353 節の FR-5353-1〜4・AC-20〜AC-23、B1 節の FR-B1-001〜008・AC-B1-01〜09、#7501 節の FR-7501-01〜04・AC-7501-01〜05、#7361 節、#7311 節の FR-7311-1〜2・AC-7311、#4489 節）を含む統合状態を転記する。FR-001〜FR-007・FR-007a・FR-007b と Issue 番号付き FR は原典 ID を保持し、原典 AC-1〜AC-23 を AC-001〜AC-023 へ、AC-B1／AC-7501 系と AC-7361・AC-7311 は原典 ID のまま対応づけた（原典のチェック欄は持ち越さない）。ID のない追補要件には転記時に付番した: #4489 節（重複クローズ）→ FR-008、#7361 節（PM のエージェント登録）→ FR-009、#4800 節（release.status のローカル更新待ち診断）→ FR-010（いずれも元は ID なし、転記時に付番。対応は MIGRATION.md 第11弾の表に記録）。原典の成功基準は設計節へ要約転記した。原典に独立した非機能要件の節はないため「なし」と明記する。
>
> 状態注記: Issue は open。原典で未チェックのままの受け入れは AC-007（運用観測）・AC-008（実 prepare-release dispatch）・AC-018（段階制の実運用観測）、AC-B1-01／03／06／07／08（B1 は未実装の追補）、AC-7501-05（main 配送）、AC-7361、AC-7311 であり、本転記はその状態をそのまま保持する（達成済みとは記録しない）。原典コメント（2026-09-11、コメント [2]）で FR-006 の当初の前提（`actions.dispatch` の新規追加＝operation 不足）は「PM guidance の欠落」と訂正された経緯があるが、再投稿された現行形では FR-006 は actions.dispatch の追加として確定しているため、その形で転記する。

## 目的と対象範囲

常駐 PM agent は、オーナーの唯一の会話窓口として backlog の登録・順序付け・実行の観測・報告を担う。設計上、PM が自分で完結できない操作が残っていると、その分だけ作業がオーナーへ差し戻される。2026-09-11、オーナーから「いまだに PM がユーザーに作業を投げることが多い」と指摘を受けた。直前のサイクルで PM が「ユーザー操作待ち」として報告していた 3 件を実測で切り分けたところ、2 件は PM の権限内で、投げる必要が無かった（真に不足していたのは Issue の state を変更する operation の不在のみで、他は PM の判断ミスだった）。

本仕様は、PM が自律的に完結できない操作を棚卸しし、不足 operation の追加、稼働世代と権限の自己記述、「オーナー操作待ち」を宣言する前のチェックの契約化、禁止事項の「一律禁止」から「許可の段階」への見直しを定める。

## 対象外

- `pr.update_branch` の追加 — pr-lifecycle-monitoring（#3835）AC-015 が owner。本仕様では扱わない。
- PM への Ready / merge 権限の付与 — 2026-09-11 のオーナー裁定（案 A）で確定済み。機械検証可能な条件は #3835 AC-012〜AC-017 が owner。
- `autonomous_mode` の ON 方向を JSON へ開放すること。設計上の安全境界として維持する。
- GWT.app の自動更新の有効化。`auto_apply_updates` の既定を変える判断はオーナーに残す（変更 operation 自体は AC-016 で追加する）。
- リポジトリの管理のうち、FR-012 の表で利用者が行うとしたもの。GitHub の身元の分け方と管理権限の隔離の条件は specs/core/github-identity-separation.md が持つ（v3 で追加、#8617）。
- 残すと決めたブランチの復元（FR-018）のうち、まだ取り込まれていない PR、外部の fork、`work/` 以外の名前、`main`／`master`／`develop`／`release/` のブランチ、既にあるブランチの付け替え、GitHub の「取り込んだらブランチを消す」設定の変更、PR の作り直し（v9 で追加、#9979）。
- 2026-09-24 追記（#4685）: prepare-release.yml / release.yml、新規 publish operation、PM guidance、既存 Phase 1〜4 の残件は対象外。
- Issue #4800 節の範囲: #4800の残ACを対象とし、インストーラ置換方式は変更せず、version mismatchを診断で区別する。自動download接続は既配信#4801/#4828を維持する。#4854はWork記帳の原因候補を扱い本変更に含めない。PM operation/Board面は変更しない。
- Issue #5353 節: 強制 merge、任意 API の承認バイパス、repo protection の緩和、GUI は対象外。
- B1 節の非目標: c21受入/未公開source転送、元host完全等価、任意remote code/URL、全REST移行、nightly転用、diagnostic-only Ready push、盲rerun、新branch/Work/ECRによる迂回、旧FAIL/他owner/親全体精算。
- Issue #7501 節: workflow trigger の置換、イベント保護の例外追加、権限設定・secrets の変更、branch protection/必須 CI の緩和、force/admin merge、任意 API、外部 fork gate の緩和、develop→main PR は対象外。
- Issue #7311 節: `required_pull_request_reviews` の変更（個人リポジトリで自己マージを塞ぐため、レビュー数の設計を伴う別判断とする）、保護が存在しない branch への保護新規作成、push restrictions の変更。

## 用語

- **PM 完結可能操作** — PM surface の JSON operation だけで、オーナーの手を借りずに最後まで到達できる操作。
- **権限不足** — operation は存在するが PM から呼べない（例: `autonomous_mode` の ON 方向）。
- **operation 不足** — 対応する operation がそもそも存在しない（例: Issue の state 変更）。
- **判断ミス** — 権限内なのに PM が投げた。機能ではなく PM の運用で直す。
- **稼働世代** — 現在稼働している GWT.app のバイナリが、どの commit から生成されたか。
- **許可の段階** — AC-018 で定める段階 1（ユーザー指示）／段階 2（承認）／段階 3（禁止のまま）の区分。段階 2 は v3 で、承認を待たずに実行して後で確かめる形に置き換えた（#8083）。確認付きの画面の操作を除く。

## 振る舞い

- シナリオ 1（重複として閉じた Issue を PM が開き直す）: PM は Issue を open に戻して再実行キューに載せたいが、`issue.edit` は `title` / `body` / `labels` しか受理せず、`issue.reopen` も `issue.state` も存在しないため、オーナーに `gh issue reopen` を頼む。受け入れ: PM が JSON operation だけで Issue を open / closed に変更でき、変更後に `issue.monitor.requeue` までを一続きで実行できる。
- シナリオ 2（マージした修正が稼働していない）: PM が PR をマージして解放を報告したが、稼働中のバイナリはその修正を含まない。PM はこれを operation から確認する手段を持たず、ファイルの mtime を見て初めて気づく。受け入れ: PM が「稼働中バイナリの世代」と「既定 branch head との差」を operation から読め、乖離しているときは報告に含められる。
- シナリオ 3（PM が「投げる」前に自分の権限を確認する）: PM が操作の可否を判断できずオーナーに確認する。受け入れ: PM が「この操作は自分でできるか / できないならオーナーの何の操作が必要か」を機械可読に取得でき、報告の文面をそこから生成できる。
- AS-B1-01〜06（B1、公開済み source 限定 Windows 診断）: 正規 PM・明示 allowlist・固定 profile なら要求でき、foreign/unknown/未許可は effects 0 と回復表示になる。正常 HTTP 200 の run ID を同 request へ直接束縛し、POST 後 crash/返答欠落/保存前 crash は UNKNOWN、再送 0。元 recipe を Windows で一度実行し、compile/setup/ケース FAIL/no-repro/cleanup/unknown を区別して回収する。不一致は実観測前に拒否し、確実な NoStart だけ一回訂正でき、欠測から未実行と推定しない。exact tuple 結果を一度だけ受理し、改変/foreign/stale/矛盾を拒否する。取消ACKや窓消失をcleanup完了にしない。historical f351 結果を c21 受入、元 host 完全再現、Ready、元正式 FAIL 解除へ流用しない。
- AS-7501-01〜03（#7501、同一リポジトリ PR の auto-merge 復旧）: Auto Merge PR の起動が失敗しても、登録済み PM が exact PR number / full reviewed head SHA に束縛された scoped instruction または native approval を持ち、fresh snapshot が同一リポジトリ・OPEN・非 Draft・全 CI 成功・既存 Ready predicate 通過なら auto-merge を有効化でき、前後監査を残す。repository identity が unknown、SHA が不一致、非 OPEN、Draft、CI pending/failure/unknown、Ready predicate の blocker がある場合は mutation を行わない。実装 agent による自己承認、caller の自己申告、未知の状態からの成功推定は認めない。外部 fork PR は従来どおり明示的な APPROVED review と unresolved threads ゼロを含む既存 gate を要求する。同一リポジトリ向け復旧を理由に外部 fork の条件を緩和しない。
- 2026-09-24 追記（#4685）の受け入れシナリオ: remote タグが v9.101.1、ローカルが v9.79.0 のとき `version` は v9.101.1。remote の未配信 bump が v9.102.0 なら `pending_version` は v9.102.0 で、Release PR が無ければ中断回復を案内する。次回に v9.102.0 タグが追加されたら `version` が追随して pending が解消し、state/default_action も配信済みへ揃う。
- Issue #5353 節のユーザーシナリオと受け入れシナリオ: オーナーが外部コントリビューターの PR のレビューと配送を PM に委任する。PM はレビュー済み head SHA を固定した正規 operation で auto-merge を有効にし、GitHub の CI と review の保護に従う。リポジトリ自動化が fork を除外する場合にも、同じ提案を繰り返さず、委任経路と人間によるマージが必要な条件を説明する。
- B1 の Edge cases: invalid digest/profile、RefDrift、caller失効、200 malformed、durable失敗、UNKNOWN、semantic duplicate、複数run/attempt2、artifact missing/expired、cancel race、before不一致、hard kill/cleanup unknownを区別する。新UUID/自己承認/secret/手製recordで失敗や予算を消さない。

## 機能要件

- **FR-001**: Issue の state 変更 operation を追加する。`issue.close`（`params.number`, `params.reason?`, `params.comment?`）と `issue.reopen`（`params.number`, `params.comment?`）を `issue.*` 系列に追加する。`gwt-spec` Issue と plain Issue の双方で動く。閉じた Issue の Monitor inbox 行は次スキャンで消え、開いた Issue は readiness 判定へ戻る。既存 Issue #3539 が同趣旨で起票されたが未実装のまま CLOSED になっている。本仕様が後継。
- **FR-002**: 稼働世代を報告する operation を追加する。`release.status`（または `daemon.status`）の出力に、稼働中バイナリの build commit / build 時刻 / 既定 branch head / 両者の差（behind commits）を含める。乖離しているとき `stale_runtime: true` と、更新に必要なオーナー操作を 1 行で返す。これが無いと PM は「マージ済み」を「稼働中」と誤って報告する。
- **FR-003**: PM 権限の自己記述を返す operation を追加する。`pm.capabilities`（仮称）が、PM surface から実行可能な operation と、実行不能なものについて `reason`（`permission` / `missing_operation`）および `owner_action`（オーナーが行う具体操作）を返す。PM はこの出力からのみ「オーナー操作待ち」を生成する。
- **FR-004**: `issue.monitor.status` に「なぜ進まないか」を 1 フィールドで載せる。`enabled` / `autonomous_mode` / `max_active` / quota hold / trust 未登録 のどれがキューを止めているかを `stall_reason` として返し、GUI 専用操作が必要な場合はその操作名を添える。`autonomous_mode` の ON 方向が GUI 専用である設計はそのまま維持する（誤って全件を通す方向へは働かせない）。可視化だけを足す。（2026-12-26 追記、#9043）待ち行列が空の時は、準備の足りない開いた課題の件数（`not_ready_count`）も載せる。テーマは数えない。`spec`、`plan`、`tasks` の節のどれかが無いか空の SPEC は、自律駆動に関係なく準備不足とし、足りない節の名前を理由に出す。
- **FR-005**: 「オーナー操作待ち」を宣言する前のチェックを PM 契約に固定する。`gwt-pm` skill に、(a) 同等 operation の不在を実測で確認したか、(b) 自分の権限内でないかを `pm.capabilities` で確認したか、の 2 点を通過しなければオーナーへ投げないという規定を追加する。併せて、operation 不足を見つけた時点で PM が Issue を起票することを規定する。
- **FR-006**: （2026-09-11 追記）GitHub Actions の workflow_dispatch を JSON operation から実行できるようにする。`actions.dispatch`（`params.workflow`, `params.ref`, `params.inputs`）を追加する。許可するワークフローを設定で絞れること（既定は拒否、明示的に許可したものだけ実行可）。`prepare-release.yml` を許可対象の第一候補とする。背景: 正規の経路は workflow_dispatch で、ワークフロー本体が「no local develop checkout, no raw gh from an agent」と明記しており、agent / PM から起動する手段が意図的に存在しなかったため、オーナーの承認が GitHub UI のクリック待ちに変わっていた。
- **FR-007**: （2026-09-11 追記）`release.status` の version 検出を修正する。Cargo.toml が `9.94.1` のとき `v9.79.0` を返す誤検出のため `ensure_release_pr` が「既にタグ済み」と判断してリリース PR を作らない。
- **FR-007a**: （2026-09-24 追記、#4685）`release.status` は呼出しごとに remote のタグと release branch の履歴を既存 GitHub command/budget 経路で取得する。タグ一覧は pagination を扱い、semver の比較で最新タグを選ぶ。ローカル ref やキャッシュを情報源にしない。`state` / `default_action` / `version` / `pending_version` は同じ fresh 観測結果から導出し、同一応答内で旧データを混在させない。ここで `version` は remote の最新 semver タグ、`pending_version` は release branch 上の未配信 bump を表す。既存 #3516 の `ensure_release_pr` は未配信 bump の回復として維持する。
- **FR-007b**: （2026-09-24 追記、#4685）fresh 観測に失敗した場合は明示エラーを返し、古い値を成功として返さない。`ensure_release_pr` の PR title / CHANGELOG 対象は `pending_version` を使用し、配信済みの `version` で回復 PR を作らない。稼働世代の補助フィールドに関する既存 FR-002 の unknown/null 契約は変更しない。
- **FR-008**: （#4489、元は ID なし・転記時に付番）利用者は `issue.close` の `reason: duplicate` と同一リポジトリ内の `duplicate_issue_number` を渡し、対象 Issue を重複として閉じられる。重複先が未指定、0、または対象と同じ場合は、GitHub へのアクセス前に必要な引数を示して拒否する。重複先 Issue 番号を REST の数値 ID に解決し、`state_reason: duplicate` と `duplicate_issue_id` を同じ PATCH に含める。拒否・失敗と、成功時の従来理由の互換性を検証する。実 API の負例測定は Issue #4489 AC-1 で管理する。経緯: duplicate は 2026-09-17 PM 裁定で重複先 ID の API 契約確認が必要なため #4489 へ分割され、Phase 1 では入力時に拒否されていた。
- **FR-009**: （#7361、元は ID なし・転記時に付番）FR-003 の公開カタログから、現在の登録済み PM が共通名簿に有効な実装メンバーを 1 人追加できる。PM が表示名とツールを指定すると、追加したメンバーの ID が返る。登録には既存の名簿と同じ名前・ツールの検証を適用し、現在の割当と起動候補を保持する。
- **FR-010**: （#4800、元は ID なし・転記時に付番）`release.status` は保存済み manifest の `pending_update_version`（payload 消失時も版を保持し、`update_stage: payload_missing` と再ダウンロードを案内）、staged/drain 待機状態、観測時刻・次評価時刻・理由、および直近 apply result を別フィールドで返す。存在しない payload の適用を owner_action で案内しない。apply-result の attempt は直近 marker 内の値であり通算試行回数として扱わない。失敗後の再試行は認め、同時進行中の要求と graceful commit は一度に収束させる。待機や拒否は update ログに stage/reason を記録する。再起動なし・仮想時刻の回帰テストで確認する。remote の未配信 bump（`pending_version`）と、この端末に download 済みの pending update は異なるものであり、`pending_version` の既存意味は維持する。
- **FR-016**: 操作の一覧は 1 つだけにする。1 行ごとに、区分（読むだけ・変える・消す）、範囲（端末・プロジェクト）、必須の引数、読むだけの操作を書き込みに変える引数を持たせる。`pm.capabilities` はこれを `class`・`scope`・`required_params`・`changes_with` として返し、今ある欄は変えない。画面でしかできない、人だけの操作には付けない。フックが「読むだけ」とみなす操作も同じ一覧から引く。書き込みに変える引数が付いた呼び出しは、読むだけとみなさない。（#9168。pm-agent FR-087・FR-088 の一部）
- **FR-017**: 独立レビューに合格したコミットのままで、GitHub が今取り込める PR（非 Draft、同じリポジトリ、`MERGE-CANDIDATE`、自動の取り込みの予約なし）は、`pr.list` の行に `pr.auto_merge.enable` を名指しする。取り込む仕組みを持たないリポジトリでは、ほかに取り込む者がいないので、PM がこの操作で取り込む。使うのは既存の操作（FR-7501-01）だけで、必須の検査・保護・SHA の一致の確かめは変えない。gwt 自身は取り込みを有効にも無効にもしない（[[issue-monitor-autonomous-mode]] FR-018）。取り込む者がいないまま 10 分たって人の対応待ちになった PR（[[issue-monitor-autonomous-mode]] FR-019）も、レビューに合格したコミットのままなら、続けて名指しし、PM が取り込んでよい（2026-12-27 オーナー決定）。人がタスクを止めた時、自動の実行を切っている時、ほかの理由で人を待つ時は、名指ししない。レビューの前、レビューの後に新しいコミットが載った PR、Draft、外部の fork には名指ししない。
- **FR-018（残すと決めたブランチの復元）**: 取り込みの直後に GitHub が消した公開の作業ブランチを、登録済みの PM が `branch.restore_retained {number, retained_by?}` で、同じ名前、同じ先端に戻せる。`number` は取り込んだ PR。次の全部を確かめられた時だけ、ブランチを新しく作る。1 つでも確かめられなければ、GitHub に何も書かずに理由を返す。
  - PR が取り込み済みで、取り込み先も元のブランチもこのリポジトリにあり、提出した先端のコミットが GitHub の PR の記録から分かる。
  - 元のブランチの名前が `work/` で始まる。
  - そのブランチから出た最後の PR である。後の PR があれば、古い先端に戻すことになるので断り、その番号を返す。
  - 残すことが明示されている。明示と認めるのは、設定の `protected_branches`（specs/core/settings-and-profiles.md FR-045）にその名前がある場合と、`retained_by` に渡した番号の利用者の指示が、本人の発言と照合済みで、取り消されておらず、質問でなく、原文にそのブランチ名を書いていて、同じブランチを原文に挙げた照合済みの指示のうち最も新しい場合だけとする。より新しい指示を探す時は、`origin/work/...` や URL の中の名前も、そのブランチを挙げたとみなす。PM の要約や、呼び出し側の申告は明示と認めない。
  - 公開先にそのブランチが無い。同じ先端で既にあれば、GitHub に何も書かずに成功とし、変えなかったことを返す。この時も、残すブランチの記録（FR-019）は書く。別の先端で既にあれば断る。
  作成は、既にあるブランチを上書きできない GitHub の ref の作成だけで行う。作った後と、作成の返事が失敗か不明だった時は、公開先を読み直し、その先端で結果を決める。作成はやり直さない。強制の push、履歴の書き換え、設定の変更、PR の作成はしない。実行の前後は監査に残し、残すか戻すかを Decide の項目で聞く。
- **FR-019（戻したブランチを残す）**: 指示を証拠に残すと認めたブランチは、プロジェクトの記録（200 件まで。いっぱいなら、戻す前に断る）に、証拠の指示の番号と一緒に持つ。記録はそのパソコンの中だけにあり、ほかのパソコンの gwt の片付けには効かない。取り込みを確かめた後の自動の片付けと、ブランチを名指ししない `branch.prune_merged` は、記録にあるブランチを消さない。`branch.prune_merged` は、残した理由も返す。記録が読めない時は、この 2 つの片付けと名指しの `branch.prune_merged` は、どのブランチも消さない。片付けは、記録を読んでから消し終わるまで、ほかからの記録の変更を待たせる。待つのは 60 秒までで、過ぎたら、この 2 つの片付けと名指しの `branch.prune_merged` は何も消さず、復元は何も作らず、理由を返す。復元は、記録を書いた後の公開先の状態で、作るかどうかを決める。名指しの `branch.prune_merged` は、利用者の承認（specs/core/gui-gwtd-operation-parity.md FR-025）などの今の条件で消せて、消えたら記録も外す。利用者が画面でブランチを選び、リモートのブランチも消すと決めた時は名指しとみなし、GitHub から消えたと確かめられたら記録も外す。外せなければ、消えたが記録に残っているかもしれないことを結果に出す。設定の `protected_branches` にある名前は、名指しでも消さない。
- **FR-5353-1**: （#5353）raw GitHub write の拒否は timeout、env、nice、command、xargs、bash/sh/pwsh の command 本文、subshell、pipeline の後段、loop 本体に適用する。quoted data と read-only gh の利用は維持する。任意 shell の汎用 sandbox を新設しない。
- **FR-5353-2**: （#5353）外部 fork PR 専用の `pr.auto_merge.enable` は既存 PM 権限基盤を利用し、同一 repository、exact PR number、レビュー済み head SHA に結び付いた instruction_id または native approval_id を要求する。caller の自己申告で承認を生成しない。既存の正規 source verification/Ready 経路は変更しない。
- **FR-5353-3**: （#5353）mutation 直前の fresh PR snapshot が OPEN・非 Draft・外部 fork・SHA 一致・mergeable・既知で成功した CI・承認済み review・未解決 thread ゼロであることを確かめる。unknown、不一致、CI/review 不足は拒否する。既存 SHA 固定 auto-merge adapter と GitHub native protection を利用し、force/admin merge を提供しない。監査に repo、PR number、SHA、委任根拠と結果を残す。
- **FR-5353-4**: （#5353）`pr.list` は実測 fork 識別と head SHA を取得し、auto-merge 未設定の fork では委任 operation または human merge の必要性と理由を default_action に示す。自動化の対象外であることを未測定で断言しない。通常 PR と既に auto-merge 有効な PR の既存判断を維持する。hook 拒否文と PM guidance/README 両言語を整合させる。
- **FR-B1-001**: （B1）f351、正常 default-branch 固定 asset/profile、before/patch/after/source/lock/inventory だけを受理。任意 source/ref/patch/URL/shell 入力を拒否。
- **FR-B1-002**: （B1）既 registered PM/canonical repo/allowlist/正規権限を再利用。要求・現在値・拒否理由・正規回復を observe に表示。新 grant/自己授権なし。recovery clarification: release-policy writer は診断 workflow を管理できないため、同じ bounded configuration mechanism が `actions.diagnostic.policy.status`（RO、引数なし）、`actions.diagnostic.policy.add`、`actions.diagnostic.policy.rollback` を固定対象 `akiojin/gwt/windows-diagnostic.yml` だけに公開する。mutation の引数は既存の request_id/expected_token/reason と exact instruction_id または native approval_id 契約に従い、rollback は対象自身の successful added_by を追加で名指す。新規 grant 機構、自己承認、旧 release scope の拡大、自動的な権限変更は導入しない。
- **FR-B1-003**: （B1）durable request で POST 一回と同 source 診断 intent の実観測一回を分離。UNKNOWN 再送 0、semantic duplicate/CAS/crash と限定 NoStart 訂正を保護。
- **FR-B1-004**: （B1）専用 dispatch だけ REST 2026-03-10 の HTTP 200 workflow_run_id/run_url/html_url を strict parse し直接 durable bind。全 REST 移行なし。
- **FR-B1-005**: （B1）repo/workflow/source/profile/request/attempt/OS/bin/restore tuple と artifact hash を検査して結果を一度受付。最新 run/名前だけで認定しない。
- **FR-B1-006**: （B1）元 recipe・両 provider 並列・180 秒・retry 0・guards を保持。exact owned cancel/cleanup/原 bytes 復元を記録し、未観測を成功にしない。
- **FR-B1-007**: （B1）credential-free fixture、trusted wrapper と child の権限分離、固定安全結果、raw 秘匿を実装。元 panic/assert を弱めず外側で隔離。
- **FR-B1-008**: （B1）診断・機能配送・現 c21 受入を分離。元 FAIL/親未達/旧 Work-ECR/settlement UNKNOWN/他 owner budget を保全。
- **FR-7501-01**: （#7501）既存 `pr.auto_merge.enable {number, reviewed_head_sha}` を同一リポジトリ PR の canonical 復旧にも利用する。登録済み PM、canonical repository、exact PR/SHA の scoped authority、監査、SHA 固定 adapter を再利用し、新 operation や新承認機構を追加しない。
- **FR-7501-02**: （#7501）mutation 前の fresh snapshot から OPEN・非 Draft・current SHA 一致・既知の repository identity・mergeability・既知で全成功した CI を確認する。同一リポジトリ PR には既存 `PrInventoryItem::completion_blocker()` の Ready gate を適用し、unknown identity または blocker は effects ゼロで拒否する。既存 external fork の APPROVED/thread gate は維持する。
- **FR-7501-03**: （#7501）前後監査には実測した repository identity、PR number、reviewed SHA と既存の委任根拠・結果を残す。PM capability、diagnostic、generated PM guidance と既存 README 両言語の外部 PR 説明を、この復旧経路と整合させる。
- **FR-7501-04**: （#7501）workflow、Actions event policy、secrets、branch protection と必須 CI は変更しない。GitHub native merge protection、通常の source verification/Ready 配信、外部 fork の既存制限を維持し、force/admin merge は提供しない。
- **FR-7311-1**: （#7311）`repository.branch_protection.update {branch, allow_force_pushes?, required_conversation_resolution?, enforce_admins?, strict?}` を PM の範囲付き許可（instruction_id / approval_id）経由の operation として提供する。branch は `develop` / `main` のみで、各フィールドは boolean とし、未知のフィールドは拒否する。GitHub の full-replacement PUT を使うため、現在の保護設定を PUT 形へ忠実に写像して要求フィールドだけを書き換え、応答の全フィールドが期待値と一致することを確認する。写像できない現在値は書き込み前に拒否する。`strict` は既存の必須 status check が無ければ拒否する。保護自体が存在しない branch での新規作成は扱わない。（v3 で変更：PM が実行できる範囲と条件は FR-011〜FR-015 に従う。#8617）
- **FR-7311-2**: （#7311）Monitor の `not_ready` 理由は、検査する 2 条件と、それぞれを解消する operation（`repository.required_checks.update` / `repository.branch_protection.update` の `allow_force_pushes:false`）を名指しする。（v3 で置き換え：管理の変更は FR-011〜FR-015 に従う。理由は、検査する 2 条件と、利用者が GitHub で直す場所を名指しする。#8617）

### リポジトリの管理の変更の範囲（2026-12-24、#8617、オーナー裁定 57〜63）

- **FR-011**: リポジトリの管理の変更とは、GitHub の Administration: write が要る 3 つの操作（`repository.required_checks.update`、`repository.branch_protection.update`、`repository.settings.set`）をいう。PM が行えるのは FR-012 の表で任された変更だけとし、しかも管理権限の隔離（specs/core/github-identity-separation.md の FR-018）が成り立っている場合に限る（裁定 57 と裁定 63 の追記）。AC-018 の段階 1・2 と、承認を待たずに実行してよいという決まり（#8083）は、この 3 つの操作には当てはめない。
- **FR-012**: 任される範囲は次の表のとおりとする。

| 群 | PM に任される変更 | 利用者が行う変更 | 裁定 |
| --- | --- | --- | --- |
| 必須チェック | 追加だけ | 外すこと、発行元を変えること | 58 |
| ブランチ保護 | 強くする方向だけ（force push の禁止、会話の解決の必須化、管理者への適用、最新化の必須化） | 弱くする変更 | 59 |
| 表示の情報 | 説明、ホームページ、topics。いまの値との差分だけ | このためだけに管理権限を新しく付けること | 60 |
| マージの方針 | コミットの題名と本文の既定の形 | マージの方式の許可と禁止、自動マージ、ブランチの自動更新と自動削除 | 61 |
| 運用と公開の範囲 | なし | 既定のブランチ、アーカイブ、Issues・Projects・Wiki・Discussions の有効と無効、テンプレート化、フォークの許可 | 62 |
| セキュリティ | 無償の範囲で有効にすること | 無効にすること、課金が起きる機能（Advanced Security など）を有効にすること | 63 と追記 |

- **FR-013**: 任されていない変更が 1 つでも混じる要求は、全体を断る。任された部分だけを実行しない。指示の ID（`instruction_id`）や承認の ID（`approval_id`）が付いていても同じとする。断るのは GitHub への要求と許可の記録の前とし、何も変えない。断る文には、任されていない項目か隔離が無いこと、利用者が GitHub で直す場所、生の GitHub への書き込みで代えないことを書く。
- **FR-014**: 隔離が成り立つようになるまで、この 3 つの操作はすべて断る。`pm.capabilities` は 3 つを実行できない操作として、利用者が行う手順（`owner_action`）と一緒に出す。PM は、変える項目のいまの値と新しい値、理由、直す場所、直った後の確かめ方を 1 回の依頼にまとめて利用者へ渡す。以前の「残すか戻すか」の判断で「戻す」と答えられた管理の変更も、同じ形で利用者へ渡す。（2026-12-25 追記）PM がいまの値を読めなかったときは、GitHub が示した理由をそのまま返す。
- **FR-015**: 隔離が成り立って入口を開ける変更には、次の確認を同じ変更で入れる。確認が取れない変更は利用者が行う。
  1. 追加するチェックが、対象のブランチで実際に発行されていること（裁定 58）。
  2. ブランチ保護のいまの値を全件読み、強くする項目のほかは変わらないことを前後で照らし合わせること。強くした後も、いまある自動の配信が通ること（裁定 59 と追記）。
  3. topics のいまの全件を読み直してから置き換えること（裁定 60）。
  4. セキュリティの機能が、そのリポジトリでは無償であること（裁定 63 の追記）。
  5. 個人のログインへ切り替えないこと。実行した身元、対象、根拠、前後の値、読み直した結果を記録すること（裁定 57）。

## 受け入れ基準

- **AC-001**: `issue.close` / `issue.reopen` が JSON operation として実装され、plain Issue と `gwt-spec` Issue の両方で state を変更できる。変更が Monitor inbox に次スキャンで反映される（検証方法：原典 AC-1）。
- **AC-002**: `issue.reopen` の直後に `issue.monitor.requeue` を呼ぶと、その Issue がキューへ戻る（readiness を満たす場合）。回帰テストで固定する（検証方法：原典 AC-2）。
- **AC-003**: 稼働中バイナリが既定 branch head より古い場合に、operation の出力から PM が検出できる。2026-09-11 の実測（app: Sep 10 01:29 / develop head: `85a216ee6`、trust fix `5b10bca75` 未反映）をテストケースの元にする（検証方法：原典 AC-3）。
- **AC-004**: `pm.capabilities` が、実行不能な operation について `reason` と `owner_action` を返す。`autonomous_mode` の ON は `permission` + GUI 操作名を返す（検証方法：原典 AC-4）。（一部置き換え、2026-12-27 に明記：登録済みの PM は `autonomous_mode` をオンにできるので、できない操作には数えない。できない操作に、理由と、利用者がする操作を返すことは有効。specs/pm/pm-agent.md FR-008、本仕様 AC-018 の v3 の変更（#8083））
- **AC-005**: `issue.monitor.status` の `stall_reason` が、`enabled=false` / `max_active` 飽和 / quota hold / trust 未登録 / キュー空 を区別して返す（検証方法：原典 AC-5）。
- **AC-006**: `gwt-pm` skill に FR-005 のチェックが記載され、skill parity テストが通る（検証方法：原典 AC-6）。
- **AC-007**: 本仕様着地後、PM の報告に現れる「operation 不足に起因するオーナー操作待ち」が 0 件になる（権限による GUI 専用操作は、必要な操作名が添えられた形で残ってよい）。運用観測で測る基準であり、原典でも未達のまま（検証方法：原典 AC-7）。
- **AC-008**: PM が JSON operation だけで `prepare-release.yml` を dispatch でき、develop → main の Release PR 作成まで到達できる。許可リストに無いワークフローは拒否される。原典の検証境界（2026-10-08 PM 裁定）では実 dispatch は範囲外とされ、原典でも未達のまま（検証方法：原典 AC-8）。
- **AC-009**: `release.status` が実際の Cargo.toml / タグと一致する version を返し、未リリース commit がある場合に `ensure_release_pr` が Release PR を作成する（検証方法：原典 AC-9）。
- **AC-010**: #4685 AC-1 — `version` が実際の最新 remote semver タグと一致する。呼出しごとに取得し、キャッシュは持たない（検証方法：原典 AC-10）。
- **AC-011**: #4685 AC-2 — `state` と `default_action` は `version` と同じ fresh remote 観測から導出し、`pending_version` で #3516 の中断回復を維持する（検証方法：原典 AC-11）。
- **AC-012**: #4685 AC-3 — 取得不能時は明示エラーとなり、古いローカル値や前回値を成功として返さない（検証方法：原典 AC-12）。
- **AC-013**: #4685 AC-4 — タグ進行への追随、pending の解消、取得失敗、および ensure_release_pr の pending 対象回復を回帰テストで固定する（検証方法：原典 AC-13）。
- **AC-014**: （2026-10-15 追加）`discussion.create`（GitHub Discussion の作成）を JSON operation として追加する。PM が題材（タイトル・本文・カテゴリ）を決めて作成でき、作成した番号を返す。Board の GitHub Discussion 同期先（`board.toml` の `github_discussion`）の設定まで、PM が一度の操作の流れで行える。作成はプロジェクトの repo に限定し、監査ログに残す（検証方法：原典 AC-14）。
- **AC-015**: （2026-10-15 追加）develop の必須チェック（branch protection の required status checks）に、context を追加・削除する JSON operation を追加する。対象は `develop` / `main` の required checks だけとし、それ以外の保護設定（レビュー必須、force push 禁止など）は変えられないようにする。変更の前後を監査ログに残す。PM が `Test (Frontend + WebView E2E)` を自分で required に追加できる（検証方法：原典 AC-15）。（v3 で変更：削除は利用者が行い、追加も FR-011 の条件が成り立つまでは利用者が行う。#8617）
- **AC-016**: （2026-10-15 追加）自動更新の適用（`auto_apply_updates`）を PM が変更できるようにする。`update.settings.set` を追加し、Settings > System と同じ値を書く。変更は監査ログに残し、Settings 画面にも反映される（検証方法：原典 AC-16）。
- **AC-017**: （2026-10-15 追加）「GitHub API への直接書き込み禁止」と「PM 不可」の hook・ルールを棚卸しする。PM の仕事に必要なのに正規 operation が無いものを列挙し、`pm.capabilities` に「不可の理由」と「代わりの operation」を出す。正規 operation が無いことだけを理由にユーザーへ作業を回している項目をゼロにする（検証方法：原典 AC-17）。
- **AC-018**: （2026-10-15 追加）PM の禁止事項は「一律禁止」ではなく「許可の段階」で決める。ユーザーの手作業を増やす一律禁止を残さない。段階 1（ユーザー指示）: ユーザーの指示（記録された instruction id）で明示された操作は、PM が監査付きの正規 operation で実行できる。拒否する hook は、指示 id を渡せば通る経路を持つ。段階 2（承認）: 指示が無い操作でも、PM が「何を・なぜ・取り消し方」を示して承認を求め、ユーザーが承認したら実行できる。承認は記録し、同じ種類の操作を次回から承認不要にする選択肢を出す。段階 3（禁止のまま）: ユーザー指示や承認があっても実行しないのは、他人のデータの破壊や秘密情報の外部送信など、取り消せず影響が repo の外に及ぶ操作だけとする。その一覧を本仕様に明記する。hook の拒否文には、どの段階に当たるか、通すには何が要るか（指示 id か承認か）を必ず書く。AC-014〜AC-016 の 3 操作（Discussion 作成、required checks、自動更新）は段階 1 または 2 で実行できることを、実際の操作で確かめる。実運用観測は原典でも未達のまま（検証方法：原典 AC-18）。（v3 で変更：リポジトリの管理の変更（FR-011）は段階 1・2 から外す。required checks は、この基準の「実際の操作で確かめる」対象にも含めない。#8617）（v3 で変更：オーナー方針 2026-11-28（#8083、PR #8094）により、段階 2 の承認の画面は無い。指示の無い操作も、段階 3 と、個別の操作の確認（CI、レビュー、先頭のコミットの一致など）で断られるものを除いて、PM は承認を待たずに実行する。例外は、画面の操作を頼むときの確認付きの操作（specs/core/gui-gwtd-operation-parity.md の FR-009）で、利用者が同じ中身を承認してから 1 回だけ動く。実行は監査記録と Reports に残し、後まで残る変更は、残すか戻すかを Decide の項目で利用者に聞く。登録された PM 以外が実行できないことは変わらない）
- **AC-019**: （2026-10-15 追加）「人間だけが行う」前提で意図的に用意していない、または拒否するように作った PM 向け操作も、AC-018 の段階 1・2 で実行できるように実装する。例: `update.settings.set`（今はテストで「存在しないこと」を固定している: `json_envelope.rs` の `update.settings.set` を `UnknownSubcommand` とするテスト、`issue.monitor.config.set` の `auto_apply_updates` を「Settings > System で設定」と拒否するテスト）。こうした「意図的な不在・拒否」を、コードとテストから全件洗い出して一覧にする（テストの assert、拒否文に「人間が」「Settings で」「GUI で」を含むもの、hook の固定拒否）。一覧の各項目を、実装するか、AC-018 の段階 3（取り消せず repo の外に影響）に当たるかで判定し、段階 3 以外はすべて実装する。「意図的な不在」を固定していたテストは、段階 1・2 で通ることを確かめるテストに置き換える。追補（2026-10-16、原典「AC-19 extension: exact Work close」）: Add workspace.close for the live registered repository PM with an explicit exact work_id and close_kind done or discarded. Reuse the GUI Work lifecycle writer and Host decision: active_agents=0 and manual_close_allowed=true. Unknown, foreign, ambiguous or unavailable target/authority/liveness refuses before effects; caller-supplied safety booleans cannot authorize it. Return explicit correlated success/refusal and exact target identity. Close records lifecycle only and never removes branches/worktrees or completes a different execution. Preserve immutable event semantics（検証方法：原典 AC-19）。
- **AC-020**: （#5353）Issue #5353 AC-1 の複合コマンド書き込みが拒否され、quoted data/read の回帰が通る（検証方法：原典 AC-20）。
- **AC-021**: （#5353）委任・レビュー済み外部 PR に exact SHA 固定の正規 auto-merge 経路と前後監査がある。未承認/unknown/不一致は mutation なしで拒否される（検証方法：原典 AC-21）。（一部置き換え、2026-12-27 に明記：承認が無いことだけを理由には断らず、登録済みの PM は承認を待たずに実行できる。先頭のコミットの一致、CI、レビューの確かめで断ることと、前後の監査の記録は有効。本仕様 AC-018 の v3 の変更（#8083））
- **AC-022**: （#5353）未設定 fork の default_action と拒否文が委任経路・human merge の条件/理由を示す（検証方法：原典 AC-22）。
- **AC-023**: （#5353）上記 source を canonical verify.run、Ready PR、required CI を通して develop に配送する（検証方法：原典 AC-23）。
- **AC-B1-01**: （B1）固定 f351/asset/inventory/source/lock/toolchain と actual binary tuple を検査。原典では未実装（検証方法：原典 AC-B1-01）。
- **AC-B1-02**: （B1）strict 入力/既 PM/repo/allowlist 認可と requirement/current/recovery 可視性を実装。合法 work を誤拒否しない（検証方法：原典 AC-B1-02）。
- **AC-B1-03**: （B1）durable attempt、source budget、UNKNOWN/crash/duplicate/CAS/限定 NoStart 訂正を試験。原典では未達（検証方法：原典 AC-B1-03）。
- **AC-B1-04**: （B1）専用 version 付き正常 run ID 直接 bind と malformed/foreign/返答欠落/保存前 crash を検証。既 REST 互換維持（検証方法：原典 AC-B1-04）。
- **AC-B1-05**: （B1）exact result 一度受付、foreign/stale/名前だけ/改変/ZIP traversal/oversize/矛盾/期限切れを拒否（検証方法：原典 AC-B1-05）。
- **AC-B1-06**: （B1）元 recipe/guards と owned cancel/cleanup/原 bytes 復元を検証。未観測を成功にしない。原典では未達（検証方法：原典 AC-B1-06）。
- **AC-B1-07**: （B1）secret-free 固定結果、credential 分離、元 raw/panic 隔離を試験。原典では未達（検証方法：原典 AC-B1-07）。
- **AC-B1-08**: （B1）実装 exact HEAD の通常全 verify/required CI/coverage/独立 code-security-SPEC review、正常 default branch 配送包含、実 Windows 結果受付を記録。診断ケース自体 FAIL でも正しい診断 receipt は受付可能。原典では未達（検証方法：原典 AC-B1-08）。
- **AC-B1-09**: （B1）f351 を c21/元 host 等価/Ready/親 PASS へ流用せず、既履歴/holder/Work/ECR/UNKNOWN を不変にする（検証方法：原典 AC-B1-09）。
- **AC-7501-01**: （#7501）登録済み PM が既存 exact PR/SHA scoped authority を使い、fresh な同一リポジトリ OPEN/Ready PR の auto-merge を canonical operation で有効化でき、実測 identity と前後監査を残す（検証方法：原典 AC-7501-01）。
- **AC-7501-02**: （#7501）unknown identity、非 Ready、SHA/authority 不一致、CI/Ready gate 不足は mutation なしで拒否され、外部 fork の従来の APPROVED/thread 制限を維持する（検証方法：原典 AC-7501-02）。
- **AC-7501-03**: （#7501）PM capability/diagnostic/generated guidance と README 両言語が限定復旧経路を説明し、workflow/policy/branch protection/必須 CI を変更しない（検証方法：原典 AC-7501-03）。
- **AC-7501-04**: （#7501）この限定 source を fresh canonical verify.run・Ready PR・必須 CI を通して develop へ配信し、GitHub の起動失敗原因と予定/実測の回復時刻を区別して記録する（検証方法：原典 AC-7501-04）。
- **AC-7501-05**: （#7501、2026-11-17 再評価）既 source を承認済みの正規 snapshot PR・必須 CI・auto-merge から main へ配送し、fetch 後の origin/main 包含を確認する。opened-after-brownout の auto-merge 成功は実測を得るまで未観測とする。原典では未達（検証方法：原典 AC-7501-05）。
- **AC-7361**: （#7361）カタログでの公開、登録済み PM の登録成功、権限のない呼び出しの拒否を回帰テストで確認し、Issue #7361 の修正が develop に含まれる。原典では未達（検証方法：原典 AC-7361）。
- **AC-7311**: （#7311）#5975 の拒否を再現する回帰テスト（typed パラメータの受理、未要求フィールドの保持、応答ドリフトの拒否、`strict` の前提拒否）と、Monitor 理由の名指しテストが PASS し、Issue #7311 の修正が develop に含まれる。原典では未達（検証方法：原典 AC-7311）。
- **AC-024**: 3 つの管理の操作は、隔離が無い状態では、任された範囲の中でも外でも断られる。承認の ID を付けても、GitHub への要求は 0 件で、承認は使われないまま残る（検証方法：`cargo test -p gwt --lib pm_settings_operations_reach_loopback_http_through_the_production_env`）。
- **AC-025**: 隔離が成り立っている状態でも、FR-012 の表で利用者が行うとした変更と、それが混じる要求は断られ、断る文にその項目が出る。任された変更は断られない（検証方法：`cargo test -p gwt --lib only_the_decided_part_of_each_group_is_delegated`）。
- **AC-026**: `pm.capabilities` は 3 つの操作だけを新しく実行できないものとして、`owner_action` と一緒に出す。PM の指示文、hook の案内、スケジューラーの理由の文、README の両言語が同じ説明になる（検証方法：各部の既存テスト）。
- **AC-027**: FR-015 の 5 つの確認が、入口を開ける変更に入っている。入口はまだ開いていないので未達（検証方法：その変更の自動テストと、検証用リポジトリでの確認）。
- **AC-028**: 区分の無い操作は組み立てられない。前からフックが読むだけとしていた操作は、すべて読むだけのまま通る。名前が書き込みや削除を表す操作、確認の要る画面の操作、リポジトリの管理の操作は、読むだけに入っていない。必須の引数は、受け付ける側が実際に求めるものと一致する。`pm.capabilities` の各操作に、区分、範囲、必須の引数がある。（検証方法：自動テスト）（FR-016）
- **AC-029**: レビューに合格したコミットのままの PR だけに `pr.auto_merge.enable` が名指しされ、新しいコミットが載った物、予約済みの物、Draft、外部の fork、検査に落ちた物、レビュー中の物には出ない。取り込む者がいないために人の対応待ちになった後も、合格したコミットのままなら出る。その後に新しいコミットが載った物、人が止めたタスクの物、自動の実行を切ったプロジェクトの物には出ない（FR-017。検証方法：自動テスト）
- **AC-030**: 取り込み済みの PR、残すという明示、公開先に無いことがそろうと、同じ名前と先端でブランチができ、監査に前後の値が残る。もう一度呼ぶと、GitHub に何も書かずに「変えなかった」と返る。作成と同時に別の先端のブランチができた時、作成の返事が失われた時は、読み直した先端で結果が決まり、作成は 1 回しか送られない（FR-018。検証方法：自動テスト。GitHub は偽の通信で代える）
- **AC-031**: 未取り込みの PR、外部の fork、元のリポジトリが分からない PR、`work/` 以外と `release/` などの保護対象、後の PR があるブランチ、別の先端で既にあるブランチ、明示が無い・照合できない・取り消された・ほかのブランチの・より新しい指示がある場合、PM 以外の呼び出しは、どれも GitHub へ書かずに理由を返す（FR-018。検証方法：自動テスト）
- **AC-032**: 指示を証拠に戻したブランチは、次の取り込みの後の自動の片付けでも、名指しの無い `branch.prune_merged` でも残る。片付けが一覧を取っている間に戻したブランチも残る。記録が壊れている時は、これらの片付けでは何も消えない。名指しで消した時と、画面で選んでリモートのブランチも消した時は、記録も外れる（FR-019。検証方法：自動テスト）

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

なし。関連する既存 Issue: #3539（`issue.close` / `pr.close` を要求した先行 Issue。未実装のまま CLOSED。本仕様が後継）、#3835（PR ライフサイクル監視。`pr.update_branch` と Ready 自動化の owner）、#3357（Issue Monitor キュー操作 operation の owner。`issue.*` 追加の並べ先）、#3200（Issue Monitor Autonomous Mode。`autonomous_mode` の owner）、#3729 / PR #4246（codex directory trust の自動付与。AC-003 の実測元）、#4685（FR-007a／FR-007b の実装 Issue）、#3516（中断回復契約）、#4373（bump=auto の関連契約）、#5353・#7501・#7361・#7311・#4489・#4800（子 Issue 節の owner）、#4778（resident PM 用 `issue.monitor.config.set` の実装）、#5254 / #4074（Work 記帳の回復経路）。

## 設計

原典の成功基準（基底）: `issue.close {"number":<N>,"reason":"duplicate"}` → ok:true、issue.view が [CLOSED]。`issue.reopen {"number":<N>}` → ok:true、issue.view が [OPEN]、その後 issue.monitor.requeue が通る。release.status → build_commit / build_time / default_branch_head / behind_commits / stale_runtime / owner_action を含む。pm.capabilities → 各 operation に executable / reason / owner_action。issue.monitor.status → stall_reason（null または理由文字列 + 必要なら gui_action）。回帰として `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --all-targets --all-features -- -D warnings`。

段階 3 として残すもの（AC-017／AC-019 の棚卸し、2026-10-16）: 他人のデータや共有履歴の不可逆な消去（例: GitHub workflow run history の delete）、秘密・認証情報の第三者送信、取り消せずこの repo 外へ影響する任意操作。任意 repo / 任意 shell / 任意 API を承認で許す汎用 capability は提供しない。通常の PM 設定・作成・check 更新をこの一覧へ拡大解釈しない。棚卸し追記（同日）: visibility による非公開データ公開、repo transfer/deletion、配信済み asset の差替え/消去は不可逆な外部影響として段階3。棚卸しの判定結果（要約）: Discussion 作成と Board 同期先設定は `discussion.create` / `board.config.set`、required status check contexts は `repository.required_checks.update`、自動更新は `update.settings.set`、PR close は `pm.operation.execute` の exact PR scope、build-cache cleanup は `worktree.gc_build_artifacts` の限定 wrapper、provider approval prompt への PM 入力は `pm.message.send` の限定 wrapper で、それぞれ段階 1/2 の正規経路を実装した。raw GitHub writes の hook は canonical transport 制約として維持し、段階 1/2 と instruction_id / approval_id / `pm.approval.request` の回復を案内する。`pr.merge` は Ready PR + 既存 CI auto-merge で同じ配信目的を実行できるため意図的な不在を維持する。追記で `pr.reopen` / `pr.review.submit` / `release.metadata.set` / `repository.settings.set`（可逆な metadata に限定）も段階 1/2 として追加した。許可の記録: 段階 1 は native provider user message と hook receipt が一致する Q&A capture に exact operation/params を結び、同一 native message の replay は同一 id に収束する。段階 2 は理由・取り消し方を OS-native dialog に提示し、明示承認だけを記録する。one-off と同一 repo / operation kind の継続承認、失効を実装する。caller 提供の `approved:true` や PM-authored UUID は authority にならない。

B1 の成功基準（原典 SC-B1-01〜06）: request 当たり POST 最大 1、UNKNOWN 時は再起動後も再送 0。同 source 診断 intent の実観測は最大一組（元 2 ignored × 2 provider）、各 case retry 0。全固定 payload/hash 一致、元 180/30/45 秒・compile 30 分/provider 60 分・並列を維持。result 一度受付。原 bytes/owned cleanup を観測できなければ Unobserved を保持。secret sentinel/任意 path/env/raw error の console/artifact/audit 漏洩 0 を試験。正常配送と実 Windows 結果を別証跡にし、元 failure/親未達の消去 0。

Issue #7501 の検証境界（原典）: 既存 PM authorization テストで、same-repository Ready PR の成功・exact SHA/authority と監査・unknown identity/CI/Ready blocker の mutation 前拒否を RED→GREEN で確認する。既存 external fork の正負テストを維持する。変更 crate の lint/fmt、generated guidance contract、fresh canonical pre-pr `verify.run`、必須 CI と develop への source 包含を確認する。fixture は実 PM の委任・GitHub の実マージ・brownout の実測回復ではない。

2026-09-24 追記（#4685）の成功基準（原典）: `cargo test -p gwt-git release_status` と `cargo test -p gwt --lib --all-features cli::release::tests::` が PASS。変更対象に適した lint / canonical verification を実行し証跡を #4685 / PR に残す。

Issue #5353 節の成功基準 / 検証境界（原典）: 既存 hook_contracts、PM authorization/envelope unit tests、gwt-git PR inventory/adapter tests の対象回帰で wrapper write 拒否・benign data/read 許可・scope/authority/SHA refusal・audit・fork fallback を検証する。live 外部 PR の実マージや人間の native approval を試験証跡として偽装しない。変更クレート clippy/fmt と canonical pre-pr verify.run、required CI の成功、origin/develop の source 包含を確認する。

B1 FR-005 / FR-B1-002 recovery clarification の第 2 段落（原典）: The two fixed targets share the existing Settings lock/CAS/atomic executor and retain target-separated receipts, audit, replay/UNKNOWN and limited rollback. All other settings/entries are preserved. A valid registered PM with genuine exact target authority must succeed; foreign repository, stale CAS/Host authority, old release approval and cross-target rollback refuse before effects. Permission configuration is separate from submission/Windows observation; all existing unchecked operational ACs, old failures and unknown receipts remain unproven. This clarifies the existing recovery requirement without changing the owner's purpose or claiming human approval.

配送境界の裁定（原典）: Phase 1 の先行配信境界（2026-09-14 PM 裁定）では PR #4294 を FR-001 先行の Draft とし、AC-002 は後続へ分割した（その後 2026-10-13 の配送照合で AC-002 は完了へ同期）。duplicate は 2026-09-17 PM 裁定で #4489 へ分割。AC-008 の検証は 2026-10-08 PM 裁定で isolated HOME の許可設定 fixture と mock HTTP による検証に限定し、実 dispatch は PM が実リリース時に実施する。

## 変更履歴

- v9 r1（2027-01-02、#9979）：意味変更。残すと決めた公開の作業ブランチを、取り込みの後に消えても元の先端へ戻す操作（FR-018）と、戻したブランチを片付けで消さないこと（FR-019）を足した（AC-030〜AC-032）。PR #9970 の取り込みの直後に、利用者が残すと答えたブランチが GitHub の設定で消え、PM が戻せなかったため。明示と認める 2 つの証拠と、後の PR があれば断ることは、設計側の判断である。
- v8 r1（2026-12-27、#8149）：意味変更。レビューに合格したコミットのままの PR は、人の対応待ちになった後も PM が取り込んでよいことにした（オーナー決定。FR-017、AC-029）。
- v7 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 2 件に、廃止または一部置き換えの印を付けた（AC-004、AC-021）。文面は変えていない。
- v6 r1（2026-12-26、#4249）：意味変更。レビューに合格した PR を PM が取り込むこと（FR-017、AC-029）を足した。本物の gwt と代わりの相手で通した時に、取り込む仕組みの無いリポジトリでは、合格した PR が誰にも取り込まれず、タスクが終わらなかったため。
- v7 r1（2026-12-26、#9043）：意味変更。FR-004 に、空の待ち行列の裏にある準備不足の件数と、`spec` の節の無い SPEC の扱いを足した。
- v5 r1（2026-12-25、#9168）：意味変更。操作の一覧を 1 つにし、区分、範囲、必須の引数を持たせる FR-016・AC-028 を足した。
- v4 r1（2026-12-25、#8617）：意味変更。FR-014 に、いまの値を読めなかったときに GitHub の理由を返すことを足した。
- v3 r1（2026-12-24、#8617）：オーナー裁定 57〜63（2026-12-14）と裁定 63 の追記（2026-12-15）を反映し、PM に任せるリポジトリの管理の変更の範囲を狭めた。FR-011〜FR-015、AC-024〜AC-027 を追加し、FR-7311-1・FR-7311-2・AC-015・AC-018 に置き換えの注記を付けた。管理権限を隔離する身元がまだ無いので、いまは 3 つの操作をすべて断り、利用者が GitHub で行う。あわせて、AC-018 の承認の段を、実行して後で確かめるいまの動き（#8083）に合わせた。
- v1 r1（2026-12-04）：初版。Issue #4249 から転記（#8148 第11弾）。2026-11-27 再投稿の統合状態（基底＋#4685・#4800・#5353・B1・#7501・#7361・#7311・#4489 の各節）を転記し、ID のない追補要件 3 件（FR-008〜FR-010）を付番した。
- v2 r1（2026-12-08、#8149）：原典（Issue #4249 のコメント 7219444422／7219444852）と箇条単位で照合し、参照（#4685 AC-N）や例示・後続の文が落ちていた受け入れ基準 5 件（AC-010〜AC-013・AC-019）の文面を原典の全文へ差し替えた。あわせて、振る舞い（AS-B1-04／05・AS-7501-02／03 の禁止条件 4 か所、#4685・Issue #5353 節のシナリオと B1 の Edge cases 3 項目）、対象外（子 Issue 節の 6 項目）、設計（段階 3 の一覧 3 項目、許可の記録の 2 文、#4685・Issue #5353 節・Issue #7501 節の成功基準、B1 recovery clarification の第 2 段落）に原典から落ちていた記述を補った。ID の追加 0 件。
