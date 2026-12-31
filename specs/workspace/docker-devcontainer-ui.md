---
id: docker-devcontainer-ui
title: Docker/DevContainer UI — 検出・進捗・サービス選択・ポート競合解決
area: workspace
version: 8
revision: 1
status: current
depends_on: []
issues:
  - 1936
supersedes_issues:
  - 1936
  - 1307
  - 1927
---

# Docker/DevContainer UI — 検出・進捗・サービス選択・ポート競合解決

> 転記注記：出典は Issue #1936 のコメントに格納された SPEC 本体（2026-04-10 の `artifact:spec`、issuecomment-4223944154）であり、本文には tasks のみがある。本文の tasks と後続の追補（2026-05-10 完了照合、2026-05-20 Compose exec capture timeout follow-up、2026-09-12 の #4236／#3920 追加）を含む形を現行形として転記した。本 SPEC は #1927（SPEC-9）の DOCKER 部分を分割したものである。原典の成功基準 SC-001〜SC-020 は AC-001〜AC-020 へ、AC-4236-1・AC-4236-2 は AC-021・AC-022 へ、AC-3920-1〜AC-3920-3 は AC-023〜AC-025 へ対応づけた。NFR-001・NFR-002 は NF-001・NF-002 へ対応づけた。FR-001〜FR-026 と FR-3920 は原典 ID を保持する。
>
> 差異注記（2026-07-28 の棚卸しコメント）：FR-003 / AC-003（原典 SC-003）/ 受け入れシナリオ 12 および「2026-05-10 完了照合」は完了として記録されているが、Port Select 画面は現行 GUI に存在せず、支えるドメインコード（`crates/gwt-docker/src/port.rs` の `PortMapping` / `check_port_available` / `PortAllocator`）も production から呼ばれていない（develop v9.69.1 で確認）。これは open bug #3032「Docker runtime の複数 worktree 同時起動でホストポート競合（PortAllocator が launch 経路に未配線）」と正面から矛盾し、#3032 の報告が正しいことがコードで確認されている。棚卸しの対応指示は、(1) FR-003 / SC-003 / 受け入れシナリオ 12 のステータスを「設計済み・未配線」へ降格する、(2) 「2026-05-10 完了照合」に訂正注記を付ける、(3) 実装の owner を #3032 に確定し、本 SPEC からは参照のみとする、の3点である。内容は原文どおり転記し、この食い違いを注記するに留める。

## 目的と対象範囲

gwt は Docker / DevContainer を備えたプロジェクトで、コンテナ化された環境にシームレスに踏み込めるようにする必要がある。対象領域は Docker 統合 UI（検出、コンテナライフサイクル、ポートマッピング）であり、旧 TUI（v6.30.3）に存在していた画面を現行の ratatui ベース TUI に復元する。具体的には、Dockerfile / docker-compose.yml / `.devcontainer/devcontainer.json` の検出、ビルドおよび起動の進捗表示、Compose サービスの選択、ポート競合の解決、コンテナの起動・停止・再起動、ならびに Launch Agent Wizard からの runtime target / service / lifecycle 選択、runtime-first version selection、direct-command mode、Docker launch 前処理、Branch Detail の Compose service ベース controls を対象とする。

## 対象外

- timeout 値の変更、公開 API / UI / process cleanup の変更、heal_loop descriptor race、profraw 破損（#4236 追補の範囲外事項）。
- GUI、container lifecycle、process runner 実装、#3845 の PTY 回収、既存runtime-kind fixtureの独立ready flake（#3920 追補の範囲外事項）。

## 用語

- **Docker Progress**：DetectingFiles、BuildingImage、StartingContainer、WaitingForServices、Ready の5状態を表示する進捗画面。
- **DockerLifecycle step**：Launch Agent Wizard の Docker runtime flow で、Compose service の状態ごとに有効な選択肢（Connect / Start / Restart / Recreate / CreateAndStart）を提示するステップ。
- **quick probe timeout**：短い probe（`docker ps` 等）用の短時間 timeout。image build / start や `docker compose exec -T` capture には流用しない。

## 振る舞い

### US-1: Docker/DevContainer を検出してコンテナ内でエージェントを起動する (P1) -- 完了

開発者として、gwt が Docker 環境を検出してコンテナ内でエージェントを起動できるようにしたい。これにより、コンテナ化された環境でシームレスに開発できる。

1. プロジェクトに Dockerfile または docker-compose.yml が存在する前提で、gwt が起動すると、Launch Agent Wizard は Docker CLI / daemon / `docker compose ps` を待たずに Docker runtime を提案し、Host / Docker を選択できる。
2. Docker / DevContainer が検出され、選択中エージェントが npm package を持つ前提で、Launch Agent Wizard は `RuntimeTarget -> DockerServiceSelect -> VersionSelect` の順で進み、単一サービスの場合は `RuntimeTarget -> VersionSelect` の順で進む。
3. VersionSelect が表示される前提で、`Installed` は selected runtime で direct command を実行する mode として常時表示され、npm package を持つ agent は `latest` が既定選択になる。
4. 旧 session 由来の quick start entry に `tool_version` が保存されていない前提で、Launch Agent Wizard は backward compatibility のため `Installed` direct-command mode として復元する。
5. Docker が検出された前提で、Docker ワークフローを選択すると、進行状況画面に DetectingFiles、BuildingImage、StartingContainer、WaitingForServices、Ready が表示される。
6. 複数サービスを含む docker-compose.yml がある前提で、Launch Agent Wizard から起動対象サービスを選択でき、その選択が launch request に反映される。
7. Docker runtime を選択した前提で、`docker` CLI が存在しない、`docker compose` が使えない、または Docker daemon が停止している場合、起動は session/tab を作る前に中断され、Error overlay に actionable なエラーが表示される。
8. Docker runtime を選択した前提で、selected runtime command（`Installed` の direct command または `latest`/pinned version 用の `bunx` / `npx`）が container 内に存在しない、または npm package runner が selected package を実際に起動できない場合、起動は session/tab を作る前に中断され、Error overlay に actionable なエラーが表示される。
9. 選択した Compose service が停止中で、`docker compose up -d <service>` に image build や長い起動待ちが含まれる前提で、Launch Agent Wizard は Docker Progress overlay に `BuildingImage` / `StartingContainer` / `WaitingForServices` を表示し続け、quick probe 用 timeout によって 5000ms 前後で打ち切られない。
10. 選択した Compose service が停止中の前提で、Launch Agent Wizard から起動すると `docker compose up -d <service>` が自動実行され、service が running になってから `docker compose exec` でエージェントが起動する。
11. Compose service の起動や running 検証に失敗した前提で、起動は session/tab を残さず失敗し、Error overlay に失敗 detail が表示され、Docker Progress overlay は閉じる。
12. ポート競合がある前提で、コンテナを起動するとポート選択画面で競合を解決できる。（差異注記参照：「設計済み・未配線」と棚卸しで降格指示が出ている）
13. コンテナが実行中である前提で、コンテナ管理 UI を使用するとコンテナの起動・停止・再起動ができる。
14. .devcontainer/devcontainer.json が存在する前提で、gwt が起動すると DevContainer 検出が代替手段として提案される。
15. `docker compose up -d <service>` が build/start の stdout/stderr を出力する前提で、Launch Agent Wizard 実行中はそれらの行が `~/.gwt/logs/gwt.log.*` と Logs タブへ逐次記録され、ユーザーは `BuildingImage` 中に何が起きているかを追跡できる。
16. Docker runtime が選択され、Compose service が `running` の前提で、Launch Agent Wizard は `RuntimeTarget -> DockerServiceSelect -> DockerLifecycle -> VersionSelect`（単一 service の場合は `RuntimeTarget -> DockerLifecycle -> VersionSelect`）の順で進み、`Connect only` / `Restart then launch` / `Recreate then launch` のみを提示する。
17. Docker runtime が選択され、Compose service が `stopped` または `exited` の前提で、Launch Agent Wizard の Docker lifecycle step は `Start then launch` と `Recreate then launch` のみを提示し、`Restart` は提示しない。
18. Docker runtime が選択され、Compose service が存在しない前提で、Launch Agent Wizard の Docker lifecycle step は `Create and start then launch` のみを提示し、launch は `docker compose up -d <service>` の成功後に `docker compose exec` へ進む。
19. Docker runtime の lifecycle step で `Restart then launch` または `Recreate then launch` を選んだ前提で、その選択は launch 1 回限りで適用され、quick start や session metadata には保存されない。
20. Docker runtime で起動した session を終了した前提で、gwt は selected Compose service を自動停止せず、次回 Launch Agent Wizard では running service に対して `Connect only` を選べる。
21. Branch Detail が Docker Compose project を表示している前提で、Docker controls は raw container ID ではなく Compose service 単位の `Start` / `Stop` / `Restart` / `Recreate` を表示し、selected service の状態に応じて実行できる。
22. Docker runtime で Claude Code を起動し、wizard で effort を `Auto` 以外に設定した前提で、`CLAUDE_CODE_EFFORT_LEVEL` など launch env が `docker compose exec -e KEY=VALUE ...` 経由で container 内へ渡され、container 内 Claude Code が host launch と同じ effort を受け取る。
23. Docker runtime で Claude Code を `skip permissions` 付きで起動し、selected Compose service の実行 user が root である前提で、gwt は `docker compose exec` に `IS_SANDBOX=1` を追加する。service user が non-root なら追加しない。
24. repo root の `docker-compose.yml` を host shell から直接実行する前提で、host config mount は `HOME` を優先し、`HOME` が未設定の Windows では `USERPROFILE` にフォールバックする。`HOME` と `USERPROFILE` の両方が欠落している場合だけ、`HOME or USERPROFILE must be set` の明示エラーで失敗する。
25. Docker / DevContainer ファイルが存在するが Docker Desktop / daemon が遅い、停止している、または未インストールの前提で、Launch Agent Wizard の初期表示と agent/model/version 選択はブロックされず、Docker runtime の実行可否は Launch preparation で検証される。

### US-2: Compose status retry の決定的検証（2026-09-12、Issue #4236）

開発者として、workspace / coverage 検証がホストのスケジューリング遅延で失敗しないことを求める。#3029 由来の status query の timeout 後1回だけ retry する契約を維持する。受け入れシナリオ: timeout→success は2回で成功、timeout→timeout は2回で失敗、non-timeout は1回で失敗する。実行結果を注入して検証し、shell spawn / sleep / 実時間の締切を retry 判断テストの判定要素にしない。

### US-3: Docker detect の無期限待ち解消（Issue #3920）

ユーザーストーリー: Docker CLI / daemon が応答しなくても検出処理と unit suite が無期限に停止しない。受け入れシナリオ: 応答しない fake CLI は期限でエラーとなり、成功・非zero終了・不在は既存bool/診断契約を維持する。検出テストは実daemonに依存せずfakeで完結する。

### エッジケース

- Docker ワークフローが選択されたが Docker デーモンが起動していない。
- Docker runtime を選択したが `docker` CLI が PATH 上に存在しない。
- Docker runtime を選択したが `docker compose` サブコマンドが使えない。
- Docker runtime を選択したが selected runtime command が container 内で見つからない。
- Docker runtime で `bunx` / `npx` は存在するが、selected npm package の起動自体は失敗する。
- 選択した Compose service が存在しない、または `docker compose ps --status running --services` に現れない。
- `docker compose up -d <service>` が image build を伴い、quick probe 用 timeout を超える。
- `docker compose up -d <service>` が長時間動作するが stdout/stderr が sparse で、進捗は stage 表示しか更新されない。
- `docker compose up -d <service>` が成功したように見えても service が running に到達しない。
- Compose service が `running` のままで、ユーザーが `Connect` ではなく `Restart` / `Recreate` を明示的に選ぶ。
- Compose service が `stopped` / `exited` で、`Restart` は無効だが `Start` / `Recreate` は必要になる。
- Compose service がまだ作成されておらず `not found` だが、Launch では初回 `Create and start` が必要になる。
- Docker runtime の launch env は host `docker` process env ではなく `docker compose exec -e ...` で container 内へ forward しないと、Claude effort や sandbox env が agent process に届かない。
- Claude Code の `skip permissions` が有効でも、selected Compose service の user が non-root なら `IS_SANDBOX=1` は不要であり、root container のときだけ付与すべきである。
- repo root の `docker-compose.yml` を Windows shell から実行すると `HOME` が未設定だが `USERPROFILE` は存在する。
- repo root の `docker-compose.yml` を起動するプロセスが `HOME` と `USERPROFILE` の両方を失っており、host config mount を解決できない。
- docker-compose.yml がローカルに存在しないイメージを参照している。
- 特権ポート（1024 未満）でのポート競合。

## 機能要件

### Docker UI（旧 TUI からの復元）

- **FR-001**: 5 状態（DetectingFiles、BuildingImage、StartingContainer、WaitingForServices、Ready）を持つ Docker Progress 画面。
- **FR-002**: Service Select 画面: docker-compose.yml から Docker Compose サービスを一覧表示し、選択を許可する。
- **FR-003**: Port Select 画面: ポート競合を検出し、ユーザーが競合ポートを再マッピングできるようにする。（差異注記参照：棚卸しで「設計済み・未配線」への降格指示あり）（置き換え、2026-12-25 に明記：ポートを選ぶ画面は作らない。同じ端末で別のものが使っているポートは、起動のときに gwt が空いているポートへ自動で割り当て直し、利用者が決めた値は変えない。後継は FR-029・AC-030。削除せず明記して残す）
- **FR-004**: コンテナライフサイクル管理: TUI からコンテナの起動・停止・再起動を行い、状態フィードバックを返す。（読み替え、2026-12-25：「TUI」は、いまの画面（GUI）と gwtd の操作と読む。旧い端末画面は製品に無い）
- **FR-005**: DevContainer 検出: .devcontainer/devcontainer.json を解析し、DevContainer 起動ワークフローを提供する。
- **FR-006**: Launch Agent Wizard は Compose / DevContainer ファイルを検出したとき runtime target (`host` | `docker`) を表示し、選択した service を launch config・session metadata・実行コマンドへ引き渡す。Wizard 初期表示の検出はファイル存在確認と設定ファイル読み取りに限定し、Docker CLI / daemon / service status probe を実行しない。
- **FR-007**: Docker runtime を選択した launch は session/tab 作成前に `docker` CLI、`docker compose`、Docker daemon、compose file、selected service を preflight し、失敗時は Error overlay に actionable なエラーを表示する。
- **FR-008**: Docker runtime を選択した launch は selected service が stopped の場合に `docker compose up -d <service>` を実行し、running を確認してから `docker compose exec` へ進む。シェルの起動は、running の service を作り直さず、gwt の上書きファイル（`docker-compose.gwt.override.yml`）も書かない。上書きファイルを書いてコンテナを作り直すのは、次のエージェントの起動とする（作り直しを明示した起動と、running でない service の起動では、シェルも上書きファイルを書く）。
- **FR-009**: Docker / DevContainer が検出された agent launch flow は `RuntimeTarget` を `VersionSelect` より前に配置し、複数 Compose service がある場合は `DockerServiceSelect` を `VersionSelect` より前に配置する。
- **FR-010**: VersionSelect は `Installed` を direct-command mode として常時表示し、npm package を持つ agent は `latest` を既定選択にしつつ cached versions を選択できる。Wizard は installed detection の有無に依存して option を出し分けない。
- **FR-011**: Launch Agent Wizard / quick start restore は `tool_version` が欠落した既存 session を backward compatibility のため `Installed` direct-command mode として復元する。
- **FR-012**: Docker runtime launch は package-runner executable の host absolute path を container で解決可能な command 名へ正規化し、npm package agent では selected runtime 内で `bunx` -> `npx --yes` の順に package launchability を probe してから session/tab を作成する。`Installed` direct-command mode は従来どおり selected runtime command の存在を `docker compose exec -T` で preflight する。
- **FR-013**: Docker runtime launch は `docker compose up -d <service>` に quick probe 用 timeout を流用せず、image build / start 用の専用 timeout を使う。
- **FR-014**: Docker runtime launch の Docker preflight / auto-start / running verify は background worker で進め、`BuildingImage` / `StartingContainer` / `WaitingForServices` を progress overlay に反映しながら UI event loop をブロックしない。
- **FR-015**: Docker runtime launch が失敗した場合、Docker Progress overlay は自動で閉じ、Error overlay のみを primary error surface とする。
- **FR-016**: Docker runtime launch の `docker compose up -d <service>` は stdout/stderr を行単位で capture し、build/start 中に `~/.gwt/logs/gwt.log.*` と Logs タブへ逐次出力する。各行は toast / error overlay へ昇格させない。
- **FR-017**: Launch Agent Wizard は Docker runtime を選択したとき、Docker status が未解決なら `Connect or start then launch` を提示し、Launch preparation で service state を解決して `Connect` / `Start` を正規化する。明示 refresh 等で Compose service の current state (`running` / `stopped-exited` / `not-found`) が既知の場合のみ、`DockerLifecycle` step は state ごとに有効な選択肢だけを提示する。
- **FR-018**: Docker lifecycle intent は launch 1 回分の一時状態として扱い、`Connect` / `Start` / `Restart` / `Recreate` / `CreateAndStart` を launch 前処理へ渡すが、quick start と session metadata には保存しない。（v6 で明記、2026-12-27：残さないのは、その 1 回だけの `Restart` と `Recreate` である。会話の続き、元に戻す起動、手で始める画面の初期値では `Connect` として扱い、動いている service にはそのままつなぎ、止まっている service は始める。同じコンテナで動くほかの担当を、知らせずに止めないためである。前の gwt が `Restart` / `Recreate` を書いた session も、読むときに同じに扱う。プロジェクトの設定で人が決めた、いつもの始め方（#4777）は、1 回だけの指示ではないので対象外とする）
- **FR-019**: `Recreate then launch` は `docker compose up -d --force-recreate <service>` を意味し、named volume を削除せず、`down` や `--build` を暗黙実行しない。
- **FR-020**: Docker runtime session の終了時に gwt は Compose service を自動停止しない。running service は project/service scoped に再利用され、次回 launch で `Connect only` を選べる。
- **FR-021**: Branch Detail の Docker controls は raw container ID ではなく Compose service を操作対象とし、state-aware な `Start` / `Stop` / `Restart` / `Recreate` を実行できる。（読み替え、2026-12-25：「Branch Detail」は旧い端末画面の名前である。操作の対象を Compose service とする定めは、いまの画面にも当てはまる）
- **FR-022**: Docker runtime launch は `LaunchConfig.env_vars` のうち Docker env key として妥当なものを `docker compose exec -e KEY=VALUE ...` に forward し、selected runtime 内の agent process へ届ける。host 側 `docker` process の環境変数だけで container launch env を満たしたことにしてはならない。
- **FR-023**: Docker runtime で Claude Code を launch し、`skip_permissions=true` かつ selected Compose service の exec user が root、かつ非 Windows の場合に限り、gwt は `IS_SANDBOX=1` を `docker compose exec -e` で container 内へ渡す。root 判定に失敗した場合は launch を曖昧に継続せず、session/tab 作成前に失敗させる。
- **FR-024**: repo root の `docker-compose.yml` にある `/root/.claude-host` と `/root/.codex-host` の host bind mount は `HOME` を優先し、`HOME` が未設定なら `USERPROFILE` にフォールバックする。`HOME` と `USERPROFILE` の両方が未設定の場合だけ `HOME or USERPROFILE must be set` で明示的に失敗する。
- **FR-025**: Docker runtime launch の `docker compose exec -T` capture 系（package runner probe、root user 判定、container-local hook trust registration など）は quick probe 用 timeout を流用せず、Compose exec 専用 timeout を使う。`docker ps` / `docker compose ps` / `command -v` のような短い probe は従来の quick timeout のまま維持する。
- **FR-026**: status query の初回 timeout の場合だけ同じ設定で1回 retry し、2回目の結果を返す。timeout 以外の失敗と非ゼロ終了は retry しない（2026-09-12、Issue #4236）。
- **FR-3920**: 共通 probe に5秒の絶対期限を適用する。呼出側の短い期限を延長せず、再試行も同じ期限を共有する。既存 runner に終了・回収を委ねる（Issue #3920）。

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

\#7007 の実行場所の項目（197）を統合する。実行場所は実行環境とは別軸の「どこで実行するか」の選択であり、現行の検出ベースの形を踏襲する。起動候補側の指定は launch-profile-candidate-pool と相互参照する。

- **FR-027**: Docker 文脈（Dockerfile／compose／.devcontainer の発見と、Docker が使えることの確認）がある場合だけ、Docker を実行場所の選択肢に出す。文脈が無い場合は Host のみとし、Docker は出さない（無効表示にもしない）。前回の指定が Docker でも、文脈が無ければ Host にフォールバックする（#7007 項目197）
- **FR-028**: 実行場所の既定はリポジトリ（プロジェクト）単位で前回の値を保持し、起動時にその場の上書きができる（上書きは項目189の設定の優先順位に乗る）。候補側の指定（継承／Host／Docker）と Docker のサービス（自動＝既定のサービス／サービス名）、ライフサイクルの指定も、起動時の指定として残す（#7007 項目197）（一部置き換え、2026-12-25 に明記：候補（担当）ごとの指定（継承／Host／Docker）は廃止済み。担当が持つのは名前・アイコン・速さ・性格だけ、というオーナー決定（2026-12-24・25）による。リポジトリ（プロジェクト）単位の既定と、起動のときのその場の上書きは有効。削除せず明記して残す）
- **FR-029**: 選んだ Compose service が `${変数:-ポート}` の形で公開するポートを、同じ端末の別のものがすでに使っているときは、gwt が空いているポートを選び、その変数に入れて起動する。プロセスの環境変数や `.env` で利用者が決めた値は上書きしない。（Issue #3032。現行の実装の動作。`crates/gwt-docker/src/container.rs`）
- **FR-030**（FR-004・FR-021 の中身、v5）: プロジェクトの作業の場所にあるコンテナを、作業の場所（とブランチ）と Compose の service で並べる。1件ごとに、動いているか止まっているか、gwt が今変えている最中か、中で動いている担当を出す。まだ作られていない service と、このプロジェクトの作業の場所のものでないコンテナは出さない。読むのは求められた時だけで、`docker ps` を1回だけ使う。Compose を使わないプロジェクトでは Docker を呼ばない。画面では、プロジェクトの設定の「This project」に「Containers」として出し、Compose を使わないプロジェクトには出さない。
- **FR-031**（v5）: 並んだコンテナを、始める、止める、起動し直す、作り直すことができる。対象は、このプロジェクトの作業の場所と、その場所の Compose ファイルに名前のある service に限る。同じコンテナを変えている間は、次の操作を断って理由を言う。止まるのを待つ時間は、Docker が中のプログラムに与える猶予（ふつう10秒）より長くとる。
- **FR-032**（v5）: 作り直すことは、必ず先に利用者へ確かめる。止めることと起動し直すことは、中で担当が動いている時に確かめる。確かめる時は、止まる作業を、ツールの名前で返す。確かめた後に担当が増えていたら、もう一度確かめる。作り直すことは FR-019 と同じで、名前の付いた volume を消さず、`down` も `--build` も使わない。担当の動いているコンテナを止めても、タスクは止まらない。タスクの続きが始まる時に、gwt がコンテナをまた始める（FR-008）。
- **FR-033**（v5）: PM は `container.list` で読み、`container.change` で頼める。`container.change` は、4つの操作のどれも、利用者がその1回を画面で承認した後にだけ動く。
- **FR-034**（v7）: Docker の確認、イメージ、service の用意のどこかで始められなかったタスクには、理由と「Try again」の隣に「Start without Docker」を出す。押せるのは人だけで、効くのはその 1 回だけとし、プロジェクトの設定（specs/core/runtime-environment-model.md FR-042）は変えない。ツールは gwt が選び、「Start by hand」（specs/gui/launch-wizard.md FR-192）と同じ起動を使う。始められない理由も同じ 1 枚の中に出す。gwt が自分から Docker をやめて始めることはしない。

## 受け入れ基準

- **AC-001**: Docker Progress 画面が 5 つの状態すべてを正しい遷移でレンダリングする（原典 SC-001）。（廃止、2026-12-27 に明記：5 つの状態を出す専用の画面は無く、始めている窓に、Docker の確認、イメージの用意、サービスの起動などの段階を 1 つずつ出す。specs/core/launch-flow-responsiveness.md の FR-106〜FR-108）
- **AC-002**: Service Select 画面がテスト用 docker-compose.yml からサービスを一覧表示する（原典 SC-002）。
- **AC-003**: Port Select 画面がシミュレートされたポート競合を検出して解決する（原典 SC-003。差異注記参照）。（置き換え、2026-12-25 に明記：ポートを選ぶ画面は作らない。同じ端末で別のものが使っているポートは、起動のときに gwt が空いているポートへ自動で割り当て直し、利用者が決めた値は変えない。後継は FR-029・AC-030。削除せず明記して残す）
- **AC-004**: コンテナの起動/停止/再起動コマンドが実行され、状態を報告する（原典 SC-004）。
- **AC-005**: Docker runtime launch で Docker / compose / daemon が利用不可な場合、session/tab を作らず Error overlay に原因が表示される（原典 SC-005）。（一部置き換え、2026-12-27 に明記：原因は別の重ね表示ではなく、始められなかった窓に、止まった段階と理由を付けて残し、使えない原因が利用者に分かることは変わらない。specs/core/launch-flow-responsiveness.md の FR-109）
- **AC-006**: stopped な Compose service への Docker runtime launch は service を自動起動し、running 確認後にのみ `docker compose exec` を実行する（原典 SC-006）。
- **AC-007**: Docker / DevContainer 対応 agent の Launch Agent Wizard は runtime-first version flow を採用し、npm package agent の既定 version は `latest`、`Installed` は direct-command mode として表示される（原典 SC-007）。（廃止、2026-12-27 に明記：版を選ぶ段は無く、入っている実行ファイルをそのまま動かす。specs/core/agent-management.md の FR-1921-L1、specs/core/agent-distribution-routes-and-setup.md の FR-021）
- **AC-008**: Docker runtime launch は selected runtime command が container 内に存在しない、または npm package runner が selected package を起動できない場合、session/tab を作らず Error overlay に原因が表示される（原典 SC-008）。（一部置き換え、2026-12-27 に明記：npm の配布物を経由する起動は無くし、原因は別の重ね表示ではなく、始められなかった窓に止まった段階と理由を付けて残し、コンテナの中に命令が無い時に起動せず原因を示すことは変わらない。specs/core/agent-management.md の FR-1921-L2、specs/core/launch-flow-responsiveness.md の FR-109）
- **AC-009**: stopped な Compose service への Docker runtime launch で image build / long startup が発生しても、Docker Progress overlay が `BuildingImage` を表示したまま待機し、quick probe timeout では失敗しない（原典 SC-009）。
- **AC-010**: Docker runtime launch failure 後は Docker Progress overlay が閉じ、`Docker Status: Failed` が残り続けない（原典 SC-010）。（廃止、2026-12-27 に明記：進み具合の重ね表示は無く、始められなかった窓は、もう一度始めるか閉じるまで、止まった段階と理由を付けて残す。specs/core/launch-flow-responsiveness.md の FR-109）
- **AC-011**: stopped な Compose service への Docker runtime launch 中に `docker compose up -d <service>` が build/start 出力を返した場合、その行が Logs タブと `~/.gwt/logs/gwt.log.*` に逐次現れ、`BuildingImage` 停止中でも実際の進行内容を確認できる（原典 SC-011）。
- **AC-012**: Docker runtime の Launch Agent Wizard は初期表示で Docker CLI / daemon / `docker compose ps` を待たず、service state が unknown の場合は `Connect or start then launch` を提示する。service state が既知の場合は `running` では `Connect/Restart/Recreate`、`stopped-exited` では `Start/Recreate`、`not-found` では `Create and start` のみを提示する（原典 SC-012）。
- **AC-013**: Docker lifecycle choice は quick start / session metadata に残らず、resume 後に危険な `Restart` / `Recreate` が自動再適用されない（原典 SC-013）。（v6 で確かめ方を明記：`Restart` と `Recreate` で始めた session と、それを書いた前の gwt の記録の両方から続けて、`Connect` になり、Docker と service の選びは残ることを自動テストで見る）
- **AC-014**: running な Compose service への Docker runtime launch で `Restart` / `Recreate` を選ぶと、それぞれ restart / force-recreate の後に `docker compose exec` が実行される（原典 SC-014）。
- **AC-015**: Docker runtime session を閉じても Compose service は継続稼働し、次回 launch で `Connect only` を選べる（原典 SC-015）。
- **AC-016**: Branch Detail の Docker controls は Compose service 単位で `Start` / `Stop` / `Restart` / `Recreate` を実行し、状態表示と選択ヒントが service model に揃っている（原典 SC-016）。
- **AC-017**: Docker runtime で Claude Code に effort を設定して launch すると、最終 `docker compose exec` に `-e CLAUDE_CODE_EFFORT_LEVEL=<value>` が入り、container 内 Claude Code が host launch と同じ effort を受け取る（原典 SC-017）。
- **AC-018**: Docker runtime で Claude Code を `skip permissions` 付きで launch したとき、selected Compose service が root なら `-e IS_SANDBOX=1` が付与され、non-root なら付与されない（原典 SC-018）。
- **AC-019**: repo root の `docker-compose.yml` は `HOME` 未設定・`USERPROFILE` 設定済みの Windows shell でも `docker compose config` が成功し、`HOME` と `USERPROFILE` の両方が設定されている場合は `HOME` 側を使い、両方未設定のときだけ `HOME or USERPROFILE must be set` で失敗する（原典 SC-019）。
- **AC-020**: Docker runtime launch 前の `docker compose exec -T` capture が package download / container startup / container-local setup で 5 秒を超えても、quick probe timeout では失敗せず、Compose exec 専用 timeout まで待機する（原典 SC-020）。
- **AC-021**: timeout→success / timeout→timeout / non-timeout の決定的テストが成功する（原典 AC-4236-1）。
- **AC-022**: 既存 process timeout integration を保持し、検証除外・隔離なしで workspace / coverage が成功する（原典 AC-4236-2）。
- **AC-023**: 共通probeが数秒で失敗し、既存子孫回収テストがPASSする（原典 AC-3920-1）。
- **AC-024**: CLI不在とfake CLIで検出テストが決定的に完了する（原典 AC-3920-2）。
- **AC-025**: ビルド後、daemon到達不能環境で `cargo test -p gwt-docker` が30秒以内に完走する（原典 AC-3920-3）。
- **AC-028**: `cargo test -p gwt-docker --lib` と workspace / coverage / fmt / clippy が成功する。既存 process timeout integration を保持し、load average 10以上で retry テスト10回連続成功を記録する（Issue #4236 差し替え AC）（原典 Issue #4236 節の成功基準。元は ID なし、転記時に付番）。
- **AC-029**: gwt-docker suite、既存process deadline回収テスト、fmt/clippyがPASS（原典 Issue #3920 節の成功基準。元は ID なし、転記時に付番）。
- **AC-030**: 2 つの worktree で同じ Compose の service を同時に起動すると、2 つ目は空いているポートで起動し、利用者が `.env` で決めたポートは変わらない（検証方法：自動テスト。FR-029）。

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

- **AC-026**: Docker 文脈があるプロジェクトでは実行場所の選択肢に Docker が出て、文脈が無いプロジェクトでは Host のみで Docker が（無効表示でも）出ない。前回の指定が Docker のプロジェクトで文脈が無くなると Host にフォールバックする。（検証方法：表示確認）（#7007 項目197）
- **AC-027**: 実行場所の既定がリポジトリ単位で前回値として保持され、起動時にその場で上書きできる。候補側の指定（継承／Host／Docker）、Docker のサービス（自動／サービス名）、ライフサイクルの指定が起動時の指定として残る。（検証方法：表示確認）（#7007 項目197）（一部置き換え、2026-12-25 に明記：候補（担当）ごとの指定（継承／Host／Docker）は廃止済み。担当が持つのは名前・アイコン・速さ・性格だけ、というオーナー決定（2026-12-24・25）による。リポジトリ（プロジェクト）単位の既定と、起動のときのその場の上書きは有効。削除せず明記して残す）
- **AC-031**（v5、FR-030）: 2つの作業の場所でコンテナが動いている時、このプロジェクトの分だけが service の名前で並び、止まっているものも、中で動いている担当も分かる。Compose の無いプロジェクトでは `docker` が呼ばれない。（検証方法：自動テスト）
- **AC-032**（v5、FR-032）: 担当の動いているコンテナを止めようとすると、ツールの名前が返り、何も止まらない。同意した後は止まる。同意の後に担当が増えていれば、もう一度聞かれる。ほかの service で動く担当のためには聞かれない。（検証方法：自動テスト）
- **AC-033**（v5、FR-032）: 作り直しは、担当がいなくても必ず聞かれ、同意の後に `up -d --force-recreate <service>` だけが動く。（検証方法：自動テスト）
- **AC-035**（v7、FR-034）: コンテナの用意で止まったタスクの画面に「Start without Docker」が出て、1 回押すと、そのタスクの起動が、このパソコンで動かす形で 1 つだけ頼まれる。作業フォルダーなど、Docker より前か後の所で止まった時は出ない。同時に動かせる数がいっぱいの時は、始めずに理由を出す。（検証方法：自動テスト）
- **AC-034**（v5、FR-031）: Docker が失敗した時は理由が返り、一覧は実際の様子のまま。一覧に無い場所や service を渡しても、何も動かない。（検証方法：自動テスト）

## 非機能要件

- **NF-001**: Wizard 初期表示の Docker 検出は 2 秒以内に完了する（プロジェクトファイルと DevContainer / Compose 設定の読み取りのみ）。Docker CLI / daemon / service status の確認は Launch preparation で行う（原典 NFR-001）。
- **NF-002**: Docker Progress 画面はリアルタイム（ビルド中に少なくとも毎秒 1 回）で更新される（原典 NFR-002）。

## 依存仕様

- なし（Launch Agent Wizard 本体と Branch Detail は他仕様の所有であり、本仕様は Docker 統合の契約を持つ）。

## 設計

- 2026-05-20 Compose exec capture timeout follow-up：Docker runtime launch で `Docker error: docker compose exec timed out after 5000ms` が発生した。`compose up` は専用 long timeout に分離済みだが、package runner probe、root user 判定、container-local hook trust registration が使う `compose_service_exec_capture` は quick probe 用 timeout を流用していた。修正では `docker compose exec -T` capture 系に Compose exec 専用 timeout を導入し、短い probe は従来の quick timeout に残す（FR-025 として要件化）。
- 2026-05-10 完了照合（原典の記録）：全タスクのチェックボックスは完了済みであり、`cargo test -p gwt-agent -p gwt-docker -p gwt`、`cargo clippy --all-targets --all-features -- -D warnings`、`cargo fmt -- --check`、`cargo build -p gwt`、`git diff --check` で検証した。ただし Port Select については冒頭の差異注記（2026-07-28）がこの照合に優先する。

## 変更履歴

- v5 r1（2026-12-26、#1936）：意味変更。FR-004・FR-021 で求めていて作られていなかったコンテナの操作を、いまの画面と gwtd の操作の形で FR-030〜FR-033、AC-031〜AC-034 として決めた。画面はプロジェクトの設定に置いた。止めることと起動し直すことの待ち時間が5秒で、Docker の猶予より短かったのを直した（起動の時の起動し直しも同じ）。
- v1（2026-12-04、#8148）：Issue #1936 から転記。原典はコメント格納型。2026-07-28 の棚卸しによる FR-003 等の食い違いを差異注記として記録し、内容は原文どおりとした。
- 束ね記録（2026-12-04、#8148 第29弾）: Issue #1927（SPEC-9: インフラ — ビルド配信・Docker UI・組込スキル・フック）の US-2（Docker/DevContainer を検出してコンテナ内でエージェントを起動する、DOCKER ドメイン）を本仕様へ束ねた。根拠は #1927 自身のドメイン分割コメントで、本仕様の転記注記にも「#1927（SPEC-9）の DOCKER 部分を分割したもの」と明記されている。#1927 の残りの US も全て後継が確定している（US-1 は release-flow、US-3〜US-7 は skill-system-and-hooks、US-8 は semantic-search-infrastructure へ束ね）。#1927 は COMPLETED クローズされたもので、不採用ではない。
- 束ね記録（2026-12-04、#8148 第16弾）: Issue #1307（Windows Docker Launch で `service "dev" is not running` を防止するバグ修正仕様）を本仕様へ束ねた。照合結果: #1307 の FR-001（選択済みサービス名がある場合は `docker compose up` の末尾にサービス名を追加する）は、本仕様 FR-008（selected service が stopped の場合に `docker compose up -d <service>` を実行し、running を確認してから `docker compose exec` へ進む）と FR-019（`Recreate then launch` = `docker compose up -d --force-recreate <service>`）に引き継がれている。FR-002（DevContainer compose 起動時も同じルール）は、本仕様が DevContainer 検出と同一の Docker runtime launch flow を対象とし（FR-006・FR-008）、同じく引き継がれている。FR-003（サービス名が空の場合はサービス未指定の `up` 引数を生成する）は、現行モデルでは Docker runtime launch が常に選択済み service を前提とする（DockerServiceSelect／単一 service の場合は step 省略）ため「サービス名が空」という入力自体が存在せず、前提の消滅により引き継がない。#1307 は 2026-03-09 に「Superseded by Unity migration #1552」で閉じられたが、Unity 移行系列（#1539〜#1557）は不採用のため束ね先とはならず、現行仕様である本仕様を束ね先とする（目視判定）。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B17 として、項目197 を統合し、FR-027・FR-028・AC-026・AC-027 を追記した。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-08、#8149）：原典（Issue #1936 のコメント 4223944154）と箇条単位で照合し、仕様に無かった Issue #4236 節・Issue #3920 節の成功基準 2 件を AC-028・AC-029 として足し、対象外から落ちていた 3 項目（heal_loop descriptor race、profraw 破損、既存 runtime-kind fixture の独立 ready flake）を補った。差し替え 0 件。
- v3 r1（2026-12-25、#8149）：意味変更。ポートの付け替えを、画面での選択から起動のときの自動の割り当てへ改めた（FR-029・AC-030。冒頭の差異注記の「production から呼ばれていない」は当時の記録で、いまは Issue #3032 の修正で使われている）。FR-004・FR-021 に旧い端末画面の読み替えを、FR-028・AC-027 に担当ごとの指定の廃止を明記した。
- v4 r1（2026-12-25、#1936）：意味変更。シェルの起動が、running のコンテナに届かない上書きファイルを書かないことを FR-008 に加えた。以前は、先にシェルを開くと上書きファイルだけができ、次のエージェントの起動が「変わっていない」と見て、gwtd の無いコンテナで始まっていた。
- v6 r1（2026-12-27、#1936）：意味変更。FR-018・AC-013 に、`Restart` と `Recreate` を次の起動へ残さないことと、前の gwt の記録の扱いを明記した。実装は選びを session に保存し、続きの起動でそのまま繰り返していた。
- v6 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 5 件に、置き換えの印を付けた（AC-001、AC-005、AC-007、AC-008、AC-010）。
- v7 r1（2026-12-27、#7007、全体のモックとの比べ直し）：意味変更。コンテナの用意で止まったタスクを、その 1 回だけ Docker を使わずに始められるようにした（FR-034、AC-035）。
- v8 r1（2026-12-31、#7007、オーナー決定）：意味変更。止まる相手を、担当の名前ではなくツールの名前で知らせることにした（FR-032、AC-032）。登録をなくしたエージェントの名前を画面に出さないため。
