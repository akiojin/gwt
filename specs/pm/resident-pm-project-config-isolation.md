---
id: resident-pm-project-config-isolation
title: 常駐 PM をプロジェクト設定から隔離する — PM の起動と挙動はプロジェクトの形状に結合しない
area: pm
version: 2
revision: 1
status: current
depends_on:
  - pm-agent
issues:
  - 4486
supersedes_issues:
  - 4486
---

# 常駐 PM をプロジェクト設定から隔離する — PM の起動と挙動はプロジェクトの形状に結合しない

> 転記注記: 原典は Issue #4486 の本文格納型 SPEC（spec=本文、plan=コメント ID 5707388046）。FR は原典 ID を保持する（原典の記載順は FR-007・FR-008 が FR-006 より前にあるが、本転記では番号順に並べた）。原典 AC-1〜AC-13 と AC-5a を、出現順に AC-001〜AC-014 へ対応づけた（AC-5a→AC-006。以後の AC は 1 つずつずれる。原典のチェック欄は持ち越さない）。原典の成功基準は設計節へ要約転記した。原典に独立した非機能要件の節はないため「なし」と明記する。状態注記: Issue は完了クローズし、Phase 1〜5 は PR #4490／#4491／#4492／#4495／#4757／#4759／#4760／#4763 で develop へ配信済み。

## 目的と対象範囲

常駐 PM は、gwt が各プロジェクトに 1 つ用意する PM worktree（`~/.gwt/projects/<hash>/pm/worktree`、ブランチ `pm/resident`）の中で動く。現状この worktree は対象リポジトリの完全なチェックアウトであり、`CLAUDE.md` / `AGENTS.md` / `.claude/skills` / `.claude/agents` / `.claude/commands` / hooks / plugin など、プロジェクトが所有する設定一式を PM のセッションに持ち込んでいる。

オーナー裁定（2026-09-17）: 「PM はプロジェクトのことを把握する必要があるが、プロジェクトの設定に影響を受けるのは誤りである。」

つまり境界は「読めるか」ではなく「権威を持つか」にある。PM は project 内容を *data* として読む。project 設定は PM に対する *instructions* として作用してはならず、PM の起動を塞いでもならない。この 2 つを混同して「PM から project を見えなくする」方向に倒さないこと。本仕様は、PM の起動経路と agent configuration の供給をプロジェクトの形状・規約・設定から切り離す。

## 対象外

- 実装 agent worktree の設定読み込み（実装 agent はプロジェクト設定を読むべきであり、本仕様の対象外）
- `.claude-plugin/` レイアウトそのものへの対応
- PM の起動順序・スケジューリング性能（#4375 が担当）
- PM worktree の HEAD 管理（#4448 が担当）

## 用語

- **PM worktree**: gwt が各プロジェクトに 1 つ用意する常駐 PM 用 worktree（`~/.gwt/projects/<hash>/pm/worktree`、ブランチ `pm/resident`）。
- **PM 契約**: `gwt-pm` skill が定める PM の責務。PM は実装せず、Issue 分解・優先度・起動指示・報告・エスカレーション経路のみを担う。
- **gwt managed asset**: gwt が生成・所有する worktree 内の成果物（generated skills、hooks、settings）。
- **project 内容 (data)**: リポジトリのソース・ドキュメント・Issue・履歴。PM はこれを読んで把握する必要がある。本仕様はこれを制限しない。
- **project 設定 (agent configuration)**: `.claude/skills` / `.claude/agents` / `.claude/commands` / hooks / MCP / `CLAUDE.md` / `AGENTS.md` など、agent の挙動を規定する入力。PM に対してはこれが権威を持ってはならない。

## 振る舞い

- シナリオ 1（plugin 構成のプロジェクトで PM が起動しない、実測）: `.claude/` 配下に git 管理 symlink を含むプロジェクトで、symlink 1 本に遭遇しただけで managed asset 再生成が中断し、PM が登録されない。ユーザーが GUI から Restart しても、判定が worktree の中身から毎回導出されるため同一地点で再失敗する。受け入れ: プロジェクトが `.claude/` に何を置いていても PM は起動し、`registration` が非 null になる。
- シナリオ 2（プロジェクトの agent 指示が PM の挙動に混入する）: PM セッションは対象リポジトリの `CLAUDE.md` / `AGENTS.md` と `.claude/skills` を読み込む。受け入れ: PM のセッションに読み込まれる agent 設定が、gwt が所有するものに限定される。
- シナリオ 3（同一クラスの障害が症状ごとに個別修正されている）: PM worktree がプロジェクトのファイル面を共有することに起因する既存 Issue（#3846 / #4448 / #3965）が個別対処されている。受け入れ: PM 起動経路が project 設定に依存しないことを、プロジェクト非依存の回帰テストで保証する。
- シナリオ 4（`develop` を持たないプロジェクトでは PM worktree がそもそも作れない、実測）: PM worktree の base ref が `origin/develop` にハードコードされているため、`main` のみのリポジトリでは base 取得が fetch 段階で失敗し、worktree が fresh にならない。受け入れ: 既定ブランチ名や `.claude/` の中身にかかわらず PM が起動する。満たせない前提がある場合は、恒久失敗として理由と必要な操作を提示する。

## 機能要件

- **FR-001**: PM の起動経路は、対象リポジトリが `.claude/` 配下に置いた任意のファイル（symlink・ディレクトリ・実行属性・未知の拡張子を含む）によって失敗してはならない。
- **FR-002**: gwt managed asset のトランザクションは、gwt が所有するパス集合のみを対象とする。project 所有のノードは走査・バックアップ・削除の対象にしない。
- **FR-002a**: gwt-skills の通常配布経路（`crates/gwt-skills/src/distribute.rs` の `fs::write` と `prune_dir_against_source` 再帰）は、書き込み対象とその祖先が symlink である場合に拒否しなければならない。現状これらは symlink を辿るため、managed skill ディレクトリが symlink であれば **worktree 外の実体を改変できる**。#4484 担当 agent が一時 repo の probe で実証済み（`.claude/skills/gwt-agent` を外部 sentinel への symlink にして `distribute_to_worktree` を呼ぶと Ok を返し、外部の SKILL.md が改変された）。`pm_repoint_existing_file` の guard は collision 経路のみを守り、通常再生成を守らない。
- **FR-002b**: FR-002a の検査は既存 managed namespace の書き込み対象と祖先に限定する。一般の project 所有 symlink と `.gwt/hermes` の資格情報 symlink は検査対象外とし、保持する。gwt-skills の各 writer への横断 guard は本仕様の範囲外とする。
- **FR-003**: PM セッションに agent configuration として供給されるもの（skills / agents / commands / hooks / MCP / instruction ファイル）は、gwt が生成・所有するものに限定する。project 所有の同種ファイルを PM の agent configuration として読み込ませない。
- **FR-003a**: FR-003 は PM の読み取りを制限しない。PM は project のソース・ドキュメント・`AGENTS.md` を含む任意のファイルを *data* として読めなければならない。PM が project を把握できなくなる実装は FR-003 の充足とみなさない。
- **FR-004**: project 固有の運用規約を PM の挙動に反映させたい場合は、gwt が管理する明示的な経路（gwt 所有の生成 skill など）を通す。リポジトリの設定ファイルが暗黙に PM を規定する経路は残さない。
- **FR-005**: managed asset の再生成が失敗した場合、`worktree_freshness` は失敗したパスと失敗した経路（読み取り / バックアップ / 書き込み / 削除）を区別して報告する。
- **FR-006**: PM 起動失敗が恒久的（リトライで解消しない）と判定できる場合、その旨と必要な人手の操作を GUI と `pm.status` に出す。ユーザーが Restart を繰り返す導線にしない。
- **FR-007**: PM worktree の base ref は、対象リポジトリの既定ブランチ（または明示設定）から導出する。`develop` をはじめとする特定ブランチ名をハードコードしない。
- **FR-008**: PM の起動は、対象プロジェクトが gwt の想定する規約（ブランチ命名、ディレクトリ構成、agent 設定の有無）を満たすことを前提にしてはならない。前提を満たさない構成でも PM は起動し、責務を果たせること。

## 受け入れ基準

- **AC-001**: `.claude/` 配下に worktree 内を指す git 管理 symlink を含むリポジトリで、PM managed asset の再生成が成功し `worktree_freshness.state` が `fresh` になる（検証方法：原典 AC-1）。
- **AC-002**: 同リポジトリで `auto_start: true` のとき `pm.status` の `registration` が非 null になる（検証方法：原典 AC-2）。
- **AC-003**: managed asset のトランザクションが走査・変更するパスが gwt 所有集合のみであることを検証するテストが存在する（検証方法：原典 AC-3）。
- **AC-004**: project 所有の symlink のリンク先実体が、PM 起動経路によって複製・改変・削除されない（検証方法：原典 AC-4）。
- **AC-005**: PM セッションの agent configuration が gwt 所有のものに限定され、project の `.claude/skills` / `.claude/agents` / `.claude/commands` が PM の agent configuration として読み込まれないことを検証するテストが存在する（検証方法：原典 AC-5）。
- **AC-006**: 同じ PM セッションから project のソース・ドキュメント・`AGENTS.md` を *data* として読めることを検証するテストが存在する（把握能力の非回帰）（検証方法：原典 AC-5a）。
- **AC-007**: managed asset 再生成の失敗理由が、失敗パスと失敗経路（読み取り / バックアップ / 書き込み / 削除）を区別して `worktree_freshness.failure_reason` に現れる（検証方法：原典 AC-6）。
- **AC-008**: 恒久的な PM 起動失敗が `pm.status` で恒久であると判別でき、Restart で解消しない旨と必要な操作が示される（検証方法：原典 AC-7）。
- **AC-009**: 既存の `.gwt/hermes/.env` / `.gwt/hermes/auth.json` の symlink 扱いが回帰しない（検証方法：原典 AC-8）。
- **AC-010**: 既定ブランチが `main` のみで `develop` が存在しないリポジトリで PM worktree が作成され、`pm.status` が `registration` 非 null を返す（検証方法：原典 AC-9）。
- **AC-011**: PM worktree の base ref がリポジトリから導出されることを検証するテストが存在し、`develop` という文字列リテラルに依存しない（検証方法：原典 AC-10）。
- **AC-012**: `.claude/` が存在しないリポジトリ、および `AGENTS.md` / `CLAUDE.md` を持たないリポジトリで PM が起動する（検証方法：原典 AC-11）。
- **AC-013**: managed skill ディレクトリが worktree 外を指す symlink である状態で PM managed asset の再生成を呼ぶと、事前検査で拒否され、リンク先の実体が改変されないことを検証するテストが存在する（`distribute_to_worktree` を含む gwt-skills 各 writer への横断テストは #4487 の範囲であり、本基準は要求しない）（検証方法：原典 AC-12）。
- **AC-014**: 一般の project 所有 symlink と `.gwt/hermes` の資格情報 symlink が AC-013 の検査によって拒否されないことを検証するテストが存在する（検証方法：原典 AC-13）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- pm-agent（#3431。PM 常駐契約）

関連する既存 Issue: #4484（本仕様配下の即時 robustness 修正）、#4487（gwt-skills 各 writer への横断 guard）、同型症状の既存 Issue #3846 / #4448 / #3965。

## 設計

原典の成功基準: `cargo test -p gwt --all-features managed_assets`、`cargo test -p gwt --all-features pm_registry`、`cargo clippy --all-targets --all-features -- -D warnings` が全 PASS。加えて、`.claude/` に symlink・未知ファイルを含む fixture リポジトリで PM worktree を作成したとき、`pm.status` が `worktree_freshness.state: fresh` と非 null の `registration` を返すこと。unity-cli（project store `6d3f87980037ddf1`）で実機確認できること。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4486 から転記（#8148 第11弾）。
- v2 r1（2026-12-08、#8149）：機能要件 1 行・受け入れ基準 0 行（計 1 行）の文面を、原典（Issue #4486 の 本文の spec）の同じ ID の定義の全文に差し替えた。v1 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・行末の注記・ほかの節は変更なし。
