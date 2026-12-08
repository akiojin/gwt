---
id: agent-tier-auto-selection
title: エージェントと推論レベルの自動選択（段の自動昇降）
area: monitor
version: 2
revision: 1
status: current
depends_on:
  - launch-profile-candidate-pool
issues:
  - 4774
supersedes_issues:
  - 4774
---

# エージェントと推論レベルの自動選択（段の自動昇降）

> 転記注記: 原典は Issue #4774 のコメント格納型 SPEC（コメント ID 5890585198、2026-09-29）。本文は tasks のみで仕様実体はコメント側にある。FR-001〜FR-011 は原典 ID を保持し、原典 AC-1〜AC-15 を AC-001〜AC-015 へ対応づけた（原典のチェック欄は持ち越さない。原典では AC-1〜AC-15 はすべてチェック済み）。原典の成功基準は設計節へ転記した。状態注記: Issue は完了クローズし、2026-10-14 に PR #5454 で develop へ配送された。

## 目的と対象範囲

どのエージェントを使うか、ユーザーが毎回考える手間をなくす（ユーザー、2026-09-29）。要件は 2 軸あり、推論レベル（effort / model）とエージェント（provider）の両方を自動で選ぶこと。provider の候補選択は launch-profile-candidate-pool（#3914）で済んでおり、足りないのは「どの段で走るか」が固定であること（pool の各要素は model と reasoning が固定で、簡単な作業にも重い段が割り当たる）。設計の中心は「難易度を当てにいかない」こと。着手前に難易度を当てるのは当たらない（2026-09-29 の実測で反例 2 件）し、ラベルもタイトルも難易度を表さない。当てにいくのをやめ、測る。auto では最下段から始め、失敗して requeue されたら 1 段上げ、最上段で失敗したら通常の needs_human 経路へ渡す。下げることはしない。

## 対象外

- 難易度の事前推定（分類器・LLM による見積もり）。推定の当たり外れが観測できず、外したときに直す手段がなく、推定自体に毎回コストがかかるため採らない
- ラベル固定ルール（bug=軽い / spec=重い）。実測の反例で反証済み
- `prefer_for` の意味変更。横軸としてそのまま残す
- provider 自体の追加や削除。既存の候補プール（#3914）の枠組みを使う
- 段ごとのコスト表示や課金の可視化。FR-010 の着地率までを範囲とする
- #4499 の Kanban カード上での段の表示・変更（issue-kanban-queue-surface の AC-022 で扱う）

## 用語

- **段（tier）**: `(provider, model, effort)` の組。1 つの段を選ぶと 3 つが同時に決まる
- **段の列**: 最下段から最上段までの順序付き集合。プロジェクトに 1 つ
- **縦（難易度）**: 段を上げる／下げる方向。本仕様が自動化する軸
- **横（得意分野）**: 既存の `prefer_for`。同じ段の中で provider を選び分ける軸。本仕様は壊さない
- **auto**: 段をユーザーが指定せず、gwt が決めるモード

## 振る舞い

- auto を選ぶと 1 回目は最下段で走る。失敗して requeue されたら 1 段上げる。また失敗したらもう 1 段上げる。最上段で失敗したらそれ以上は上げず、通常の needs_human 経路へ渡る。下げることはしない。
- 初回から上げる例外は 2 つだけ。gwt-spec の Issue は初回から 2 段目。前回 N 段目で終端した Issue は次も N 段目から。それ以外は必ず最下段からであり、「簡単なのに最上段を引く」が構造的に起こらなくなる。
- 段（縦）と prefer_for（横）は独立させる。同じ段に複数の provider を置け、その段の中で prefer_for と hold と usage が選ぶ。段の中の全 provider が hold / 上限なら、次の段へ落ちる（待たない）。

## 機能要件

- **FR-001**: 段（tier）を `(provider, model, effort)` の組として定義できる。1 つの段に複数の provider を置ける。
- **FR-002**: 段の列（最下段→最上段）をプロジェクト単位で持つ。gwt が既定の列を配るので、ユーザーは何も設定しなくても auto が使える。
- **FR-003**: 起動プロファイルに `auto` を選べる。auto のとき、段は `attempts` から決まる（`attempts=0` → 最下段）。
- **FR-004**: `gwt-spec` の Issue は初回から 2 段目（0 始まりで index 1）を使う。
- **FR-005**: 前回 N 段目で終端した Issue は、次回も N 段目から始める。段は下げない。
- **FR-006**: 段の中の provider 選択は既存 `select_launch_profile` の規則（hold / usage / `prefer_for` / `avoid_provider`）をそのまま使う。既存の挙動を変えない。
- **FR-007**: 段の中の全 provider が hold または上限のとき、待たずに次の段へ落ちる。最上段まで落ちて候補ゼロなら、既存の hold 経路に従う。
- **FR-008**: 最上段に達した後は段を上げない。再試行予算（`max_attempts`）は変えない — 最上段のまま試行は続き、`needs_human` へ行くのは既存の「attempts を使い切った」経路そのままである。本仕様は `max_attempts` の意味にも `needs_human` への遷移条件にも触れない。
- **FR-009**: どの段で起動し、どの段で着地したかを記録する。`issue.monitor.status` の inbox row と Issue の Work 記録の両方から読める。
- **FR-010**: 最下段での着地率を集計して出せる。段の切り方が妥当かを判断する唯一の材料になる。
- **FR-011**: ユーザーは Issue 単位で段を上書きできる（auto を切って特定の段を指定する）。上書きは次回の起動にも残る。

## 受け入れ基準

- **AC-001**: 段を `(provider, model, effort)` の組として定義でき、1 つの段に複数の provider を置ける（検証方法：原典 AC-1）。
- **AC-002**: gwt が既定の段の列を配る。ユーザーが何も設定していない状態で auto が動くことをテストで固定する（検証方法：原典 AC-2）。
- **AC-003**: `auto` を選んだ Issue が、`attempts=0` のとき最下段で起動する（検証方法：原典 AC-3）。
- **AC-004**: 失敗して requeue された Issue が、次の起動で 1 段上がる。段が上がることを回帰テストで固定する（検証方法：原典 AC-4）。
- **AC-005**: `gwt-spec` の Issue が初回から 2 段目で起動する（検証方法：原典 AC-5）。
- **AC-006**: 前回 N 段目で終端した Issue が次回も N 段目から始まり、段が下がらないことを回帰テストで固定する（検証方法：原典 AC-6）。
- **AC-007**: 段の中の provider 選択が既存 `select_launch_profile` の規則（hold / usage / `prefer_for` / `avoid_provider`）で行われる。既存テストが変更なしで通ることを確認する（検証方法：原典 AC-7）。
- **AC-008**: 段の中の全 provider が hold または上限のとき、待たずに次の段へ落ちることをテストで固定する（検証方法：原典 AC-8）。
- **AC-009**: 最上段で失敗した Issue が、それ以上段を上げず `needs_human` へ渡ることをテストで固定する（検証方法：原典 AC-9）。
- **AC-010**: 起動時の段と着地時の段が `issue.monitor.status` の inbox row から読める（検証方法：原典 AC-10）。
- **AC-011**: 最下段での着地率が集計できる。集計手段（operation でも CLI でも可）を用意し、実データで 1 回出す。2026-09-29 裁定 — 着地とは exact Work done（owner / session の一致を確認したもの）であり、その時点の段を保存する。`closed` 単独・`cancelled`・owner / session が一致しない Work done は計上しない。PR merged の照合は必須にしない。知りたいのは「その段で仕事を終えられたか」であって配信が成立したかではなく、merge は CI / auto-merge / base 競合 / PM の操作に依存して濁るためである。実装面でも、merged 照合を必須にすると計測のために `CompleteLiveAbsence` の候補削除を遅らせることになる。`CompleteLiveAbsence` には手を入れない。但し書き（本文にも残すこと）: Work done は「PR が通った」を意味しないので、着地率は楽観側へ偏る。実態と合わないと判断したときの次の手は merged PR との突き合わせだが、それは scan 候補からではなく GitHub 側から事後に取る。いまは配線しない（検証方法：原典 AC-11）。
- **AC-012**: Issue 単位の段の上書きができ、次回の起動にも残ることをテストで固定する（検証方法：原典 AC-12）。
- **AC-013**: `cargo test -p gwt --all-features` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が PASS する（検証方法：原典 AC-13）。
- **AC-014**: 2 回目の起動が実際に起きることを実 Monitor で示す。失敗した launch の binding が失効し、死んだ window が再採用されないこと。段の実装が正しくても 2 回目が来なければ段は永久に上がらないため、これは本 SPEC の中身である。（2026-09-29 の T-402 実測で `record_autonomous_failure` が `launch_bindings` を失効させず、`reconcile_own_claim_binding` が dead window を再採用する欠陥を検出した）（検証方法：原典 AC-14）。
- **AC-015**: インフラ起因の終了で段を上げない。2026-09-29 の裁定で境界を確定した（検証方法：原典 AC-15）。
  - `tier_for` は純関数のまま。入力だけ成果由来 attempts に補正する。retry 予算（backoff / `max_attempts`）は total attempts のままにする。
  - `issue.monitor.status` に 3 つとも出す: `attempts`（総試行）、`non_agent_attempts`（段に数えなかった分）、`tier_input`（`tier_for` へ渡した値）。結果だけでは誤分類が観測できないため、内訳を必ず見せる。
  - 分類は同一 launch の終了証跡だけで決める。画面末尾の文字列から推定しない。
    - exit receipt あり + 同 launch の bridge 診断なし   成果由来。段を上げる
    - exit receipt あり + 同 launch の bridge 診断あり   infra。上げない
    - exit receipt が無い（窓が消えた等）   判定不能。上げない
  - 証拠が無いときは安い側へ倒す。上げると理由を名指しできないまま高い provider を使うが、上げなければ安い段でもう 1 回試すだけである。
  - 判定不能の発生数を FR-010 の集計に出す。既定が誤っていたらそこにしか現れない。
  - 診断の持ち方は既存 runtime sidecar の隣に 1 launch 分だけ。identity / incarnation 付きで atomic 記録し、同 bridge の成功で clear、exit / close 時に同一 launch のものだけ読む。全 hook writer の排他改修・汎用の障害管理サブシステム・ECR / Work 権限の迂回はしない。
  - 配線がこの範囲を超えるなら、そこで止めて本 AC を別 Issue へ切り出す（PM が行う）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- launch-profile-candidate-pool（#3914。候補プール化と `select_launch_profile`。本仕様はこの上に段を足す。置き換えない）

関連する既存 Issue: #4499（Issue Kanban。カードでの段表示・上書きは issue-kanban-queue-surface の AC-022）。

## 設計

段の計算式（2026-09-29 PM 裁定）: 段は 0 始まりで `tier_count` で頭打ちにする。`tier_for(attempts, is_spec, floor, tier_count)` は `attempts` と `floor`（前回終端した段）と `spec_floor`（gwt-spec なら 1）の最大値を取り、`tier_count - 1` で頭打ちにする。`floor` は `Option<u8>` ではなく `u8` で 0 を既定とする。段と再試行予算は独立であり、最上段に達したあとも `max_attempts` が尽きるまで試行は続く（段だけが頭打ちになる）。

原典の成功基準: `cargo test -p gwt --all-features` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が全 PASS し、auto で起動した Issue が最下段から始まり、失敗して requeue された次の起動で 1 段上がることを実測で確認できること。

T-402 実測で発見した再試行前提の修復（2026-09-29 PM 裁定）: 実 PTY 終了後に旧 binding を再採用する既存欠陥（`record_autonomous_failure` が `launch_bindings` を失効させず、`reconcile_own_claim_binding` が dead window を再採用する）を、本仕様の 2 回目の起動に不可欠な修正として扱う。AC-015 の実装契約は原典の PM decision（d4b644c3、2026-09-29）に定めるとおりで、配線が launch sidecar の writer/reader 境界を超える場合は止めて PM が AC-15 を別 Issue へ切り出す。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4774 から転記（#8148 第12弾）。
- v2 r1（2026-12-08、#8149）：原典（Issue #4774 のコメント 5890585198）と箇条単位で照合し、切り詰められていた受け入れ基準 3 件（AC-011・AC-014・AC-015）の文面を原典の全文へ差し替えた（AC-011 は merged 照合を必須にしない理由・`CompleteLiveAbsence` に手を入れない旨・但し書きの後半、AC-014 は本仕様の中身である理由と T-402 実測の欠陥、AC-015 は「画面末尾の文字列から推定しない」・診断の持ち方・範囲超過時の切り出しなどが落ちていた）。追加 0 件。
