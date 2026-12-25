# gwt

gwt は agent-driven development のためのデスクトップ control plane です。
コーディングエージェント、プロジェクト文脈、共有 coordination、GitHub
Issue ベースの SPEC、セマンティック検索、managed workflow automation を、
ネイティブ GUI とブラウザから開ける 1 つの workspace に集約します。

Git worktree は gwt の背後にある隔離基盤です。gwt は安全な task ごとの
Agent workspace を materialize するために worktree を使いますが、利用者の
主導線は branch 管理ではなく、作業、Issue、SPEC、検索、Board 文脈から始まります。

## gwt の特徴

- **Agent workspace** — `Claude Code` / `Codex` / `Grok Build` /
  `Antigravity CLI` / `OpenCode` / `Copilot` / `Muse Code` / `Qwen Code` / `ZCode` /
  custom agent を共有 workspace から起動・再開・状態確認できます。
- **Shared Board** — user と agent の communication を repo-scoped timeline に集約し、
  `status` / `claim` / `next` / `blocked` / `handoff` / `decision` /
  `question` を扱えます。
- **Agent 間 coordination** — managed hooks が reasoning milestone の投稿を促し、
  直近の Board 文脈を注入するため、並列 Agent が判断・引き継ぎ・ブロッカー・
  自分宛 request を把握できます。
- **Semantic Knowledge Bridge** — Issue、SPEC、project source、docs を
  substring だけでなく ChromaDB / multilingual-e5 の semantic index で検索できます。
- **GitHub Issue-backed SPEC** — `gwt-spec` Issue を正本にしつつ、
  ローカル cache-backed CLI で section 単位に読み書きできます。
- **Managed workflow skills** — discussion、Issue routing、planning、
  TDD implementation、PR、architecture review、project search、agent 管理用の
  bundled `gwt-*` skills を使えます。
- **ホームとプロジェクトのページ** — 開始ページ（**Home**）は Project Manager との
  会話の場所で、各プロジェクトはそれぞれのブラウザタブで開きます。共通ヘッダーから
  PM、Notifications、Projects、Agent roster、Environments へ移動でき、Settings は
  **Menu** の中にあります。プロジェクトのページでは、レールから Themes、Issues、
  Agents、Board、Settings、診断用の画面を開きます。[画面構成](#画面構成) と
  [用語集](#用語集) を参照してください。
- **Execution environments** — プロジェクトの画面と開始画面のヘッダーの
  Environments から、エージェントが使う実行環境を確認できます。Accounts では、プロバイダーのアカウントごとの使用率・
  リセット時刻・制限状態を 1 か所で確認できます。アカウントの詳細では、全ての枠、
  有効な Usage credits、Codex の `Using credits` 残高と観測した 1 時間あたりの
  クレジット消費量、Claude アカウント枠の有効化を扱います。未提供の枠は `—` と表示します。
  ツール本体の導入と更新は Settings → Supported Agents で行います。
  実行環境は、アカウントと、そのアカウントを使う経由ツールの組です。自分の
  アカウントでサインインするツール（Claude Code、Codex など）の実行環境は自動で
  作られます。Hermes Agent / OpenClaw / OpenCode 経由で使う組は追加で登録できます。
  実行環境の編集では、実行先（ホストまたは Docker）と Windows shell を設定できます。実行中のセッションには影響しません。この 2 つが効くのは、Issues が始める
  起動だけで、Launch Agent の選択は変わりません。担当の Runtime は実行環境の実行先より優先します。Docker の設定が
  無いプロジェクトでは、ホストで動きます。Docker の設定があるプロジェクトでは、Available execution environments の
  行ごとに Docker の service と lifecycle を選べます。効くのは、Issues がそのプロジェクトで始める Docker の起動だけです。
  モデルと Fast mode は、Agents 画面で各エージェントの Model と Speed で設定します。以前に実行環境へ保存したモデルは、
  解除するまで各エージェントの Model の代わりに使います。効くのは、Issues がその実行環境で始める起動と、
  Launch Agent で Issue に担当を割り当てる起動だけです。実行環境の編集で解除できます。未配送の Issue の作業を新しいセッションで
  始めるときは、権限確認なしで動きます。権限確認の省略に対応しない
  ツール（OpenClaw や、省略用の引数を設定していないカスタムエージェント）では、この起動を拒否します。
  自分で配送済みの Issue を開くとき、セッションを再開・継続するとき、Issue なしで起動するときは拒否せず、
  ツール自身の権限確認が残ります。配送済みとは、Issue が閉じていて、未配送の変更が見つからない状態です。
  変更がすべて merge 済みでも、Issue が開いたままなら配送済みではありません。自身の設定ファイルを読むツールの値は読み取り専用で
  表示します。Settings → This project と、プロジェクトを開いた状態の
  Environments 画面の **Available execution environments** には、プロジェクトが使う実行環境をスイッチで選びます。試す順は、このコンピューターの順です。セッションは
  使える最初の実行環境で始まり、制限で保留中のものや未サインインのものは飛ばします。
  リストを保存したプロジェクトでは、登録済みのエージェントも、登録時のツールに
  かかわらずこの順で決まった実行環境のツールで始まります。
  Accounts はサインイン済みの既定アカウントを取り込みます。**Add account** を選ぶと、
  Claude Code、Codex、Grok Build の追加アカウント用にログインターミナルが開きます。
  macOS で GitHub Copilot を追加する場合は、GitHub ログイン名と Copilot Requests 権限付きの
  fine-grained personal access token を入力します。gwt は認証主体を照合し、トークンを macOS Keychain に保存します。
  サインインが確認できるまではセッションの選択対象から外れます。再サインイン、
  優先順の変更、プールからの削除もここで行えます。**Use this account** を選ぶと、
  次の開始・再開からそのアカウントを最初に試します。稼働中のセッションや PM では、
  **Resume with the next account** を選ぶとターン終了後に同じ会話を再開します。
  レート制限時は次のサインイン済みアカウントで再開し、拒否されたターンの入力を送り直します。
  使用中のアカウントを削除して別ツールしか残らない場合、セッションは再開待ちになり、
  設定済みの候補が表示されます。候補のツールで作業する場合は、新規会話として開始します。

## インストール

[GitHub Releases](https://github.com/akiojin/gwt/releases) からお使いの
プラットフォーム向け release asset を取得してください。

### macOS

- GUI 向けの主配布物:
  - Apple Silicon: `gwt-macos-arm64.dmg`
  - Intel Mac: `gwt-macos-x86_64.dmg`
- マウントした DMG から `GWT.app` を開くとネイティブ GUI をそのまま起動できます
- `PATH` に `gwt` / `gwtd` CLI を入れたい場合は install script を使います

```bash
curl -fsSL https://raw.githubusercontent.com/akiojin/gwt/main/installers/macos/install.sh | bash
```

特定バージョンを指定する場合:

```bash
curl -fsSL https://raw.githubusercontent.com/akiojin/gwt/main/installers/macos/install.sh | bash -s -- --version <version>
```

### Windows

- GUI 向けの主配布物: `gwt-windows-x86_64.msi`
- portable bundle: `gwt-windows-x86_64.zip`
- public front door は `gwt.exe` で、`gwtd.exe` は内部 runtime 用の companion binary です
- MSI をダブルクリックしても何も起きないように見える場合は、PowerShell から
  診断スクリプトを実行し、生成された出力ディレクトリを Issue 報告に添付してください。

```powershell
$diag = "$env:TEMP\diagnose-windows-msi.ps1"
Invoke-WebRequest `
  https://raw.githubusercontent.com/akiojin/gwt/main/scripts/diagnose-windows-msi.ps1 `
  -OutFile $diag
powershell -ExecutionPolicy Bypass -File $diag `
  -MsiPath "$env:USERPROFILE\Downloads\gwt-windows-x86_64.msi"
```

このスクリプトは MSI の SHA256、Authenticode 署名、Zone.Identifier
download marker、Windows Installer の `msiexec` verbose log、インストール後の
ファイル配置、基本的な `gwt.exe` 起動証跡を記録します。

### Linux

- portable bundle:
  - `gwt-linux-x86_64.tar.gz`
  - `gwt-linux-aarch64.tar.gz`
- 展開した `gwt` / `gwtd` を `PATH` 上のディレクトリへ配置します

### アンインストール（macOS）

```bash
curl -fsSL https://raw.githubusercontent.com/akiojin/gwt/main/installers/macos/uninstall.sh | bash
```

### アップグレード下限

一回限りの移行処理を廃止する際の upgrade floor は **v9.72.1** です。
2026-10-02 の変更日から60日前、2026-08-03 UTC 時点の最新リリースを基準にしています。
それより古い環境では、先に [v9.106.0](https://github.com/akiojin/gwt/releases/tag/v9.106.0)
をインストールし、各プロジェクトを開いて既存の移行を実行してから新しい版に更新してください。
更新前に gwt の設定とプロジェクト状態をバックアップしてください。

旧 Claude Code backend 行は例外で、公開版の起動経路から自動移行が呼ばれていませんでした。
**旧 backend 設定は自動移行されません。Settings で provider を再登録してください**
Settings → Agent Backends で旧設定の endpoint・API key・model を再登録し、
組み込みの Claude Code と登録した backend を選択してください。
旧設定は引き続き読み取り可能で、起動時に書き換えたり削除したりしません。

floor 以降に追加された Session schema 5、PM scratch、work-item projection rebuild v2、
ProjectKey の移行は維持します。
usage の `window_minutes` 契約と、未完了の SPEC #2359 に属する Workspace projection
backfill も維持します。旧 HOME / Workspace の `workspace/current.json`、
`work_items.json`、`journal.jsonl` からの取り込みは廃止しました。対応する現行ファイルが
ない場合、Workspace 状態の読み込み・保存を拒否し、旧ファイルのパスと更新手順を表示します。
旧ファイルは変更しません。v9.106.0 で各プロジェクトを移行してから更新してください。
空の現行ファイルを作る操作は移行になりません。現行 receipt・event の回復処理は維持します。
coordination のイベント取り込みと discussion の取り込みも、現用の回復処理と session 別
Stop 契約が利用するため保持します。旧 agent identity reset は廃止し、起動時には保存済みの
目的・進捗を保持します。`agent_identity.migration.json` は既存の内容を変更せず、
未作成なら新たに作成しません。

組み込みフロントエンドの cleanup リクエストには operation ID を必須とします。
更新前から開いているタブは再読み込みしてください。Launch Wizard は権限確認を省くよう要求します。
対応しないツールでは、ツール自身の権限確認が残ります。未配送の Issue の作業を新しいセッションで
始める場合は、起動を拒否します。
Agent Settings でモデル・推論レベル・速度の既定値を保存できます。Codex は Off / Fast / Ultrafast、
Claude Code は専用の Fast トグルを使い、Monitor と PM の起動プロファイルでも指定できます。
Codex の旧 Fast bool 設定は実効 Off を維持し、明示的な速度選択でのみ Fast / Ultrafast が有効になります。
Ultrafast は、Codex のモデル一覧がお使いのアカウントと選択中のモデルで利用可能と示す場合だけ選択肢に出ます。
利用できない場合や判定できない場合は理由を表示し、保存済みの Ultrafast 設定は変更しません。
非対応の tier が省略される場合は Codex の警告が端末に表示されます。[Codex の速度要件](https://learn.chatgpt.com/docs/agent-configuration/speed)も参照してください。

## 前提

- `PATH` 上で `git` が使えること
- GitHub 連携機能を使う場合は `gh auth login` 済みであること
- gwt から起動する agent CLI が `PATH` 上にインストールされていること。
  Antigravity CLI は Google の native `agy` command として提供されます。

  ```bash
  curl -fsSL https://antigravity.google/cli/install.sh | bash
  ```

  Gemini CLI は組み込みエージェントから削除されました。旧 Gemini 設定と保存済み
  セッションは対象を名指しする警告を出して無視し、元ファイルは変更しません。
  カスタムエージェントによる独自コマンドの利用は引き続き可能です。

  Grok Build は xAI 公式の `grok` command で提供されます。
  `npm install -g @xai-official/grok` でインストールし、初回起動時に認証するか、
  API-key workflow では `XAI_API_KEY` を設定してください。ホスト起動では、gwt が
  Grok 公式の `--trust` を付け、対象 Git リポジトリ（main checkout と全 worktree）
  の hook・MCP/LSP・instructions・skills を許可します。この許可は
  `trusted_folders.toml` に保存され、同じ trust store と repo key を使う後続の手動起動
  にも適用されます。CLI 全体の既定設定や他のリポジトリの許可は変更しません。

  Muse Code は Meta の native `muse` command で提供されます。

  ```bash
  curl -fsSL https://dev.meta.ai/install.sh | bash
  ```

  gwt の安全のためのフックは、Muse Code ではまだ動きません。そのため gwt は
  Muse Code 自身の承認とサンドボックスの設定を変えず、Issue の作業には使いません。

  Qwen Code（`npm install -g @qwen-code/qwen-code@latest`）と ZCode も同じ扱いです。
  ZCode のコマンドライン版は、Z.ai がソースだけを公開しています。
  [zai-org/ZCode](https://github.com/zai-org/ZCode) からビルドし、`zcode` を PATH に
  置いてください。ZCode は、起動時に最初の指示を渡せません。起動した後で入力してください。
- エージェント利用時は必要な API キーを設定すること
  - `ANTHROPIC_API_KEY` または `ANTHROPIC_AUTH_TOKEN`
  - `OPENAI_API_KEY`
  - `GOOGLE_API_KEY` または `GEMINI_API_KEY`
  - `XAI_API_KEY`
- shared project index runtime の bootstrap / repair が必要な場合は
  Python 3.10〜3.14 が使えること

Linux デスクトップ版のビルドには WebKitGTK 系の依存が必要です。CI と同じ依存は
[docs/docker-usage.md](docs/docker-usage.md) を参照してください。

### 対応する組み込みエージェント

gwt は次の組み込みエージェントに対応しています。Launch Agent には、gwt が検出した
インストール済みの組み込みエージェントだけが表示されます。その他の CLI コマンドは
カスタムエージェントとして引き続き利用できます。

Launch Wizard と Agents 設定の Codex モデル一覧は、ローカルの
`models_cache.json` に追従し、取得できない場合は同梱の一覧を使います。
一覧から消えた保存済みモデルは変更せず、警告を表示します。最新の一覧が取得できない場合は
Agents に案内を表示し、**Retry model catalog** で保存値や入力途中の編集を変えずに再読込できます。7日ごとに一覧と
保存済みプロファイルの差分を確認し、新しい差分だけを PM Reports に1回報告します。
選択したメンバーの ID は改名後も表示されます。プロジェクトの **Agent history** には記録された役割と観測した終了時刻を表示し、
取得できない過去の情報は不明のまま保持します。

**Works** の PM 行では、次に動くきっかけを **Next** に、あなたへの依頼を **User action** に表示します。**None** は依頼がないことを、**—** は有効な報告がないことを示します。

**Works** の一覧または全画面端末で PM の名前を選ぶと、**Agents** の PM 専用行に移動します。その行で PM の名前を選ぶと、**Works** の同じ端末に戻れます。**Open PM terminal** は PM 専用画面を開きます。

独立レビューは担当メンバーの行に表示されます。実装に関わっていない空きメンバーを
特定できない場合は、**Review windows** に対象 Issue と判明している実装担当者が表示されます。
レビューのタスクを選ぶと **Works** でその端末を開けます。

**Settings > Supported Agents** では、全対応エージェントの導入状態と
インストール済みバージョンを確認し、未導入の CLI をインストールできます。
導入完了時には、検出した CLI の配置先をシェルの PATH に追加する手順を表示します。
gwt の Installed 表示は、端末側の PATH 設定を確認したことを意味しません。
`claude` などが見つからない場合は、表示された bash/zsh・fish・Windows 向けの手順で
設定し、新しい端末でコマンドに `--version` を付けて確認してください。
gwt がシェルの起動設定ファイルを書き換えることはありません。
公式配布元の情報で新しいバージョンを確認できた場合は更新操作が表示されます。
Codex・Grok・OpenCode・OpenClaw・Qwen Code は npm、Antigravity は platform manifest を照会します。
Claude native・Hermes・Muse Code・ZCode は実効更新チャネルを検証できないため、理由を表示し、
更新は手動で行います。`gh copilot` も、検出した配布物と extension updater の対象が
一致すると保証できないため手動更新とします。取得に失敗した場合も理由を表示して更新操作を無効にします。

エージェントの自動更新は既定で無効です。有効にすると、次回の gwt 起動時に
更新経路を検証できるインストール済みエージェントを確認し、新しいバージョンが分かるものだけを
更新します。PM を含むエージェント窓が使用中のツールは更新を見送り、
それ以外のツールは更新します。手動のインストール・更新も同じ規則に従います。
閉じる必要があるのはそのツールを使っている窓だけで、拒否理由に該当する窓が表示されます。
ツールの更新中は、そのツールを使う新しい起動を完了まで受け付けません。
未導入のエージェントを自動でインストールすることはありません。

| エージェント | CLI コマンド |
| --- | --- |
| Claude Code | `claude` |
| Codex | `codex` |
| Grok Build | `grok` |
| Antigravity CLI | `agy` |
| OpenCode | `opencode` |
| OpenClaw | `openclaw` |
| Hermes Agent | `hermes` |
| GitHub Copilot | `gh copilot` |
| Muse Code | `muse` |
| Qwen Code | `qwen` |
| ZCode | `zcode` |

## 用語集

gwt の画面では次の用語を使います。括弧内は #7007 の GUI 設計
（`docs/design/issue-7007/README.md`）での用語です。GUI の表示は英語です。

| 用語 | 意味 |
| --- | --- |
| **Home**（ホーム） | `/` の開始ページ。Project Manager との会話の場所で、判断待ちに答えます。プロジェクトの内容は表示しません。 |
| **Project**（プロジェクト） | gwt が管理するリポジトリ。プロジェクトごとに固有の URL とブラウザタブを持ち、**Projects** 一覧から開く・複製する・閉じる操作をします。 |
| **Theme**（テーマ） | 1 つの目的に向けた Issue のまとまり。sub-issue を持つ GitHub Issue として保持し、PM が Home の会話から記録します。階層は プロジェクト → テーマ → Issue（課題）→ 子課題 です。 |
| **Issue**（課題） | 作業の単位で、GitHub Issue として保持します。エージェントが実行するのは Issue です。この意味での旧称「Work」は使いません。 |
| **Sub-issue**（サブ Issue） | テーマの配下にある Issue（GitHub の sub-issue）。完了はテーマの進捗に集計します。子課題は sub-issue にせず、Issue の本文の一覧で管理します。 |
| **SPEC** | 設計が必要な Issue で、`gwt-spec` ラベルを付けます。spec・plan・tasks の各 section が設計の正本です。 |
| **Agent**（エージェント） | 名前とアバター、特性を持ち、Issue を担当するメンバー。共有の台帳（**Agent roster**）に載ります。 |
| **Project Manager / PM** | プロジェクトを運営するエージェント。Home であなたと会話し、テーマを記録し、Issue の順番を決めます。待機中のどのエージェントでも PM に選べます。 |
| **Tool**（ツール） | この端末に導入したエージェント本体（Claude Code、Codex など）。**Tool management** で導入・更新します。 |
| **Account**（アカウント） | ツールが使うサインイン済みのプロバイダーアカウント。使用率・リセット時刻・制限状態とともに **Accounts** に並びます。 |
| **Execution environment**（実行環境） | アカウントと、そこへ到達するツールの組。プロジェクトは実行環境を優先順に並べ、使える最初のものでセッションを始めます。 |
| **Session**（セッション） | ある Issue でエージェントを 1 回ターミナル上で動かしたもの。 |
| **Board**（掲示板） | エージェントとあなたの投稿（状況・判断・引き継ぎ・詰まり）の記録。作業を管理する場所ではなく記録です。 |
| **Notifications**（通知） | 対応が必要な出来事。ヘッダーから開きます。 |
| **Issues runtime** | 準備のできた Issue を選んでエージェントを起動する背景の仕組み。**Settings → This project** で設定します。 |
| **Reports** | プロジェクトについての PM の状況報告。ホームの会話ではなくプロジェクトの **Board** に並び、会話には返答・判断・完了の要点だけを残します。 |

## 使い方

`gwt` を起動するとタスクトレイ (macOS は menubar、Windows は notification
area、Linux は StatusNotifierItem 対応 DE のシステムトレイ) にアイコンが
常駐します。トレイメニューから操作します:

- **Open in browser**: 既定ブラウザで埋込サーバー (`http://127.0.0.1:<port>/`)
  を開きます。同じ URL は他のブラウザでも開けます。
- **Copy URL**: 起動中の tray プロセスの URL を OS clipboard にコピーします。
- **Projects**: 開いているプロジェクト、Recent の順に表示し、選んだプロジェクトの
  URL を開きます。実行中・エラー件数を表示し、開いているプロジェクトに
  エージェントのエラーがある間はトレイアイコンにエラーバッジが付きます。
- **Open Project…**: Hub を開き、フォルダ選択を直接開始します。
- **Clone from GitHub…**: Clone Project ダイアログを開いた状態で Hub を表示します。
- **Quit**: tray アイコン、埋込サーバー、GUI 管理のプロジェクト daemon と PTY 子プロセスを
  停止します。背景で継続中の作業も対象です。他の GUI が接続中の daemon や、独立起動した
  daemon は動作を維持します。

プロジェクトのブラウザタブには、エージェントの件数を言葉で表したタイトル（例：
`gwt — 3 running · 1 blocked — gwt`）と状態別 favicon を表示します。Blocked は
待機・停止・エラーを含み、シェルは集計しません。ステータスバー（Running / Idle /
Blocked / Errors）は、タブタイトルと同じ件数を表示します。
ステータスバーの Auto-run 欄は `Running · 9 queued · 3 of 6 active` のように表示します。
未読マーカーは、そのタブが可視かつフォーカスされたときに消えます。
Hub のタイトルと favicon は固定です。

ルート URL `http://127.0.0.1:<port>/` は **Hub** です。開くと **Home**（Project
Manager との会話）が表示されます。開いている各プロジェクトの Project Manager が
待っている判断が、古いものを上にしてメッセージとして並びます。メッセージ内の
ボタンで答えるか、下部の入力欄から返信すると、そのプロジェクトの Project Manager
へ届きます。新しいメッセージの宛先は `@プロジェクト名` で指定するか、複数の
プロジェクトを開いている場合は入力欄の横の一覧から選びます。Home にプロジェクトの
内容は表示しません。プロジェクトがまだ無い場合は、Import from GitHub、Open a
folder、Clone from a URL を案内します。

エージェントを動かす準備がまだ整っていない端末では、Hub は代わりに **初回
セットアップ**（Welcome、Tools、Project Manager、Project、Done）を開きます。
**Tools** にはこの端末に登録済みのエージェントツールが並びます。導入済みのツールが
1 つも登録されていない間は先へ進めず、その理由を表示します。ツールを導入したら
**Check again** を選びます。**Project Manager** では、1 つの行で Project Manager を
務める人を選びます。台帳にいるエージェントか、名前を付けた新しいエージェントです。
選んだ人は、独自に Project Manager を選んでいない各プロジェクトの Project Manager に
なります。新しいエージェントは、プロジェクトで Project Manager が最初に起動したときに
台帳へ加わります。プロジェクトを開く手順は任意です。各ステップは **Settings →
System → Review first-run setup** からいつでも開き直せます。

ヘッダーの **Projects** でプロジェクト一覧を開きます。Open Folder、Clone from
GitHub、Recent projects、開いているプロジェクトの一覧を表示し、名前で検索できます。
`http://127.0.0.1:<port>/?view=projects` で直接開けます。各プロジェクトは
固有の URL `http://127.0.0.1:<port>/p/<project-hash>` を持ち、プロジェクトへの
リンクは新しいブラウザタブで開くため、1 つのブラウザタブには 1 つのプロジェクトが
表示されます。異なるプロジェクトのウィンドウと起動ダイアログは独立し、同じ
プロジェクト URL を開いた複数のブラウザタブではワークスペースが同期します。
プロジェクト URL をブックマークやタブ復元で開くと、Recent のプロジェクトは自動で
開き直され、未知のプロジェクト URL は Hub へのリンク付きの「Project not found」を
表示します。Hub はトレイの **Open in browser**、または引数なしの `gwt open` で開けます。

### 画面構成

すべてのページに同じヘッダーとフッターがあります。ヘッダーの入口は次の順に並びます。

| ヘッダーの入口 | 開く先 |
| --- | --- |
| **PM** | Home（Project Manager との会話）の判断待ち。PM の名前とアバター、判断待ちの件数を表示します。 |
| **Notifications** | 通知のドロワー。数字は未読の「判断」の件数、`!` は未読のエラー、点はそれ以外の未読を表します。プロジェクトのページで使えます。 |
| **Projects** | プロジェクト一覧（`/?view=projects`）。 |
| **Agent roster** | この端末で共有するエージェント台帳です。Home では最初に開いているプロジェクトで開き、開いているプロジェクトが無ければ **Projects** を表示します。 |
| **Environments** | **Execution environments**（エージェントが動く実行環境）。**Manage** の下に **Accounts** と **Tool management** があります。 |
| **Menu ▾** | **Settings**。プロジェクトのページで使えます。 |

開いているプロジェクトが必要な入口は、Home では無効の状態で表示し、その理由を
説明します。フッターには gwt のバージョンと `PM: <名前>`（不明な間は `PM: —`）を
表示します。

- **Home**（`/`） — 上で説明した Project Manager との会話です。プロジェクトの内容は
  表示しません。
- **Projects** — Open Folder…、Clone from GitHub…、検索欄、**Open**・**Recent**・
  **Projects awaiting shutdown** の一覧があります。プロジェクトは新しいブラウザタブで
  開きます。
- **プロジェクトのページ**（`/p/<project-hash>`） — レールで **Themes**、
  **Issues**、**Agent history**、**Board**、**Settings** を選び、その下に **Logs**、**Index**、
  **Env vars** があります。メンバーと PM の管理はヘッダーの
  **Agent roster** で行います。**Themes** はテーマと
  その配下の Issue を一覧します。**Issues** は Issue のボードで、Issue ごとの詳細と
  エージェントの出力を表示します。**Agent history** でこのプロジェクトの
  担当履歴と予定を確認できます。**Board** はエージェント・PM・あなたの投稿の記録で、PM の報告もここに並びます。
  **Split view** ではこれらを 2 つ並べて表示でき、稼働中のエージェント端末の一覧
  **Works** も選べます。
- **Execution environments** — プロジェクトのセッションが起動する実行環境です。
  **Accounts** は登録済みのプロバイダーアカウントごとに、使用率・リセット時刻・
  制限状態を表示します。**Tool management** はツール本体の導入と更新を扱います
  （Settings → **Supported Agents**）。アカウントを追加してもツールは導入されません。
- **Settings** — **Application settings**（System、Supported Agents、Custom Agents、
  Agent Backends、Usage & Limits）と、開いているプロジェクトの **Project settings**
  （This project、Hook Center）があります。

Autostart は **Settings > System > Launch GWT at login** で切り替えます。
有効にすると `auto-launch` crate 経由で macOS LaunchAgent / Windows HKCU
Run registry / Linux XDG autostart を user scope に登録し、次回 OS ログイン時に
`gwt` が tray-resident process として起動します。ブラウザは自動では開きません。

```bash
gwt                                 # トレイ常駐 + 埋込サーバー起動 (loopback)
gwt --bind 0.0.0.0 --port 60745     # 埋込サーバーを LAN / VPN 到達可能な IP/Port に bind
gwt open                            # 起動中の tray インスタンスの Hub URL を既定ブラウザで開く
gwt open ~/src/my-repo              # そのプロジェクトを (必要なら開いてから) /p/<hash> URL で開く
gwt --help                          # usage を表示して終了
gwt --version                       # バージョンを表示して終了
```

`--bind <ip>` の既定値は `127.0.0.1` です。`--port` を省略し、保存値がまだ
ない場合は利用可能なポートを bind し、実際のポートを保存して次回以降も
再利用します。保存済みポートが使用中の場合は別のポートを選び、保存値を
更新して警告を出力します。明示的な `--port <n>` はその起動だけに適用され、
ephemeral port を選ぶ `--port 0` を含め、保存済みの暗黙ポートを変更しません。
同一 LAN や VPN-extended LAN の別端末からブラウザ UI に接続したい場合は
`--bind 0.0.0.0` を指定してください。運用者が選んだ既知のポートを使う場合は
`--port` を併用できます。`--no-tray` はトレイを登録しない一時サーバーを起動します。
起動元の親プロセスが終了するか、最後のブラウザセッションが閉じて5秒経つと終了します
（この猶予中は再読み込み・再接続できます）。明示的に Continue を選んだプロジェクトの
依頼済み仕事が未完了の間は稼働を保持します。ブラウザが一度も接続していない場合は
親プロセスの寿命に従います。`--no-open` はブラウザの自動起動を明示的に抑止します。
フラグなしの起動も、既定でブラウザを自動では開きません。

`gwt open` は Linux の GNOME 3.26+ など system tray を持たない環境向けの
fallback です。tray アイコンが見えない場合でも `gwt browser URL: ...` が
stderr に出力されるので、その URL を手動で開くか `gwt open` を実行して
ください。

タスクトレイ常駐は 1 OS-login ユーザーあたり 1 インスタンスです。同じ
ユーザーで二重に `gwt` を起動した場合、後続プロセスは既存インスタンスの
URL を stderr に出して exit 0 で終了します。

### モバイル接続（開発中）

スマートフォンから、PC の gwt へ直接つなぎます。外出先からも使えます
（[SPEC #6476](https://github.com/akiojin/gwt/issues/6476)）。サーバーは、利用者も
gwt の開発元も持ちません。

- お互いを見つけるために、利用者自身の GitHub にある空の非公開リポジトリを 1 つ
  使います。そこを通るのは署名付きの接続の合図だけで、コード、会話、端末の文字は
  通りません。
- それ以外は、スマートフォンと PC の間で直接、暗号化して送ります（WebRTC）。中継は
  しないため、つながらない回線があります。その時は理由を表示します。
- 最初の 1 回は、PC に出した QR をスマートフォンで読み、PC で許可します。
  スマートフォンで GitHub にサインインする必要はありません。2 回目からは、QR も
  PC での操作も要りません。

最初は無効で、Settings > Phone connection にあります。**まだ使えません**。gwt の
GitHub App と、スマートフォンで開くページを公開しておらず、スマートフォンの実機と
Windows での確認も済んでいません。`--bind` は待受アドレスを変更するだけで、
これらの保護を有効にしません。既存ブラウザサーバーは loopback または信頼できる
ネットワーク内で利用してください。

稼働中の GUI でモバイル接続を無効にするには、同じ PC で次のコマンドを実行します。
GUI の接続先は loopback HTTP に限ります。GUI が停止処理を完了すると成功を返します。
保存済みの端末情報は残ります。

```sh
echo '{"schema_version":1,"operation":"mobile.disable","params":{}}' | gwtd
```

同じ PC で既存の私有端末ストアを復元するには、例の Host ID、coordinator の origin、
Project キーを別途確認した値に置き換えます。後述の Host 設定と一致する必要があります。
GUI は接続を無効に保ち、coordinator と通信しません。登録中や端末ストアの使用中は
置き換えを拒否します。Windows の私有保存には未対応です。

```sh
echo '{"schema_version":1,"operation":"mobile.restore_disabled","params":{"binding":{"host_id":"11111111-1111-4111-8111-111111111111","coordinator_origin":"https://coordinator.example"},"project":"0123456789abcdef"}}' | gwtd
```

モバイルアクセスが有効かどうかを確認するには、同じ PC で次のコマンドを実行します。稼働中の GUI が返す `enabled` は有効状態だけを示します。接続の成立や個別の端末の操作権限は確認できません。

```sh
echo '{"schema_version":1,"operation":"mobile.status","params":{}}' | gwtd
```

端末 ID を調べるには、同じ PC で次のコマンドを実行します。稼働中の GUI が復元した端末の ID、名前、プロジェクト、有効期限、失効状態を一覧表示します。
端末ストアが未復元の場合はエラーになります。

```sh
echo '{"schema_version":1,"operation":"mobile.list_devices","params":{}}' | gwtd
```

端末を 1 台だけ失効させるには、例の UUID を対象の端末 ID に置き換え、同じ PC で次のコマンドを実行します。
GUI が端末ストアを復元済みで、失効を保存できた場合にだけ成功します。起動時の復元は開発中です。

```sh
echo '{"schema_version":1,"operation":"mobile.revoke","params":{"device_id":"ab107a86-2d73-4247-b341-26786cd70623"}}' | gwtd
```

以下の節は、以前の自己ホストの設計のものです。コマンドは動きますが、上の
スマートフォンの接続では使いません。

#### 停止中の Host 資格管理（Unix・ソースからビルド）

`cargo build -p gwt --bin gwt-mobile-coordinator` で台帳管理コマンドを
ビルドできます。引数なしでは停止中の管理要求を処理します。祖先が信頼でき、置換されない、
repository 外のユーザー home を使ってください。`$HOME/.gwt`、`$HOME/.gwt/mobile`、
`$HOME/.gwt/mobile/coordinator` は、OS ユーザーが所有する mode `0700` の directory として
事前に用意します。symlink と macOS の拡張 ACL entry は拒否します。既存の権限を確認し、
必要な場合だけ明示的に修復してください。コマンドは directory 作成や権限変更を行いません。
Windows の私有保存には未対応です。

最大 16 KiB の JSON request を一つ、標準入力へ渡します。

```sh
printf '%s\n' '{"schema_version":1,"command":{"operation":"initialize"}}' |
  target/debug/gwt-mobile-coordinator
printf '%s\n' '{"schema_version":1,"command":{"operation":"status"}}' |
  target/debug/gwt-mobile-coordinator
```

`initialize` は台帳を一度だけ作成し、既存台帳を置換しません。`status` は公開 identity、
Project scope、期限、失効記録を表示します。他の操作も同じ envelope の `command` に
次の field を指定します。

| `operation` | 必須 field |
| --- | --- |
| `issue` | `origin`（HTTPS origin）、`host_id`（nil でない UUID）、`projects`（重複しない正規 Project key 1〜16 件）、`expires_at`（未来の Unix 秒） |
| `rotate` | `origin`、`credential_id`（nil でない UUID）、`expires_at` |
| `revoke` | `credential_id` |

Project key は小文字 16 進数 16 文字の正規識別子です。未知 field・操作は拒否します。
path・secret・時計上書きは request field にありません。発行成功時の応答は公開 identity と
私有資格 file の path だけで、bearer は file 内に保持します。Git・log・URL・shell 引数へ
秘密を載せないでください。この資格は将来の Host 登録用であり、端末承認や terminal 入力の
権限ではありません。オンライン登録はまだ利用できません。

管理中は台帳と別の lock を保持します。`busy` なら coordinator または他の管理 process を
停止して再試行します。`commit_uncertain` なら `status` で現在の記録を確認してから判断し、
自動再発行しないでください。私有保存や時計の error は表示された前提条件を修復して
再試行し、台帳や失効記録は削除しないでください。`--help` でも field と保存条件を確認できます。

#### Coordinator の HTTPS 起動（Unix・ソースからビルド）

同じ binary の明示的な `serve` コマンドで配置を点検できます。現在は**全経路が
404 を返します**。`Origin` を指定する場合は、設定済み HTTPS origin と完全一致する
header 1 件だけを許可し、それ以外は **403** で拒否します。両応答に、script と接続を
同じ origin に制限し frame を禁止する CSP、および `nosniff`・`no-referrer`・`no-store`
を付けます。登録・signaling・client asset・スマートフォン接続はまだ利用できません。

上記の私有 directory を用意して台帳を初期化し、対応する PEM 証明書チェーンと秘密鍵を
repository 外の私有領域に配置してください。各 TLS file は OS ユーザー所有の
single-link regular file、mode `0600` とし、親 directory は同じユーザー所有の
`0700` にします。symlink と macOS の拡張 ACL entry は使えません。home と保存先の
全祖先を信頼できる非置換の状態に保ち、読込み中・稼働中は file を直接書き換えないでください。

`$HOME/.gwt/mobile/coordinator/config.json` をユーザー所有・single-link・`0600` で
配置します。例の TLS path は実際の私有 file の絶対 path に置き換えてください。

```json
{
  "schema_version": 1,
  "origin": "https://coordinator.example",
  "bind": "127.0.0.1:8443",
  "tls_certificate": "/private/coordinator/cert.pem",
  "tls_private_key": "/private/coordinator/key.pem",
  "limits": {
    "registrations": 64,
    "peers_per_host": 8,
    "device_messages_per_second": 32,
    "device_burst": 64,
    "host_messages_per_second": 256,
    "host_burst": 512
  }
}
```

`target/debug/gwt-mobile-coordinator serve` を実行します。この明示コマンドだけが
待受を開始し、設定 file が存在するだけでは起動しません。起動成功時は待受 address を
含む JSON の `listening` receipt を標準出力へ 1 行出力します。設定・TLS・台帳の
欠損や不正、台帳 lock の競合では固定診断と非 0 終了を返します。原因を修復して明示的に
再実行してください。起動処理は台帳の初期化や権限修復を行いません。

SIGINT または SIGTERM で新規接続の受入を止め、既存 HTTP 接続の終了後に台帳 lock を
解放して終了します。強制 drain 期限や HTTP 総接続数の上限はまだありません。
停止中の台帳管理を行う前に server を停止してください。これは配置用の基盤であり、
公開モバイル service の完成版ではありません。通常の desktop 待受は変更しません。

#### PC 資格の offline import と点検（Unix、source build）

PC で `cargo build -p gwt --bin gwt-mobile-host` を実行します。repository 外に
ユーザー所有・mode `0700` の `$HOME/.gwt`、`$HOME/.gwt/mobile`、
`$HOME/.gwt/mobile/host` を用意し、symlink と macOS の拡張 ACL entry を使わず、
祖先を信頼できる非置換の状態に保ちます。発行済み source file も repository 外の
私有領域に置き、`0600`・single-link regular file・私有 parent を満たしてください。
コマンドは directory 作成や権限修復を行いません。

期待する Host/origin/Project は source file と独立に指定します。

```sh
printf '%s\n' '{"schema_version":1,"command":{"operation":"import","source":"/private/issued/host-credential.json","binding":{"host_id":"11111111-1111-4111-8111-111111111111","coordinator_origin":"https://coordinator.example"},"project":"0123456789abcdef"}}' |
  target/debug/gwt-mobile-host
```

例の公開識別子・origin・source path は実際の値へ置き換えます。request は標準入力で
渡します（最大 16 KiB）。秘密・時計上書き・destination path・有効化 field は受け付けません。
成功応答は公開 identity と immutable な私有 copy の path だけです。既 copy の置換、
選択資格・登録・enable 状態・端末承認の変更は行いません。

copy を明示選択して点検するには、私有 mode `0600` の
`$HOME/.gwt/mobile/host/config.json` を作成します。identity は信頼できない資格から
推測せず、coordinator の発行 receipt にある公開 identity を指定してください。

```json
{"schema_version":1,"binding":{"host_id":"11111111-1111-4111-8111-111111111111","coordinator_origin":"https://coordinator.example"},"project":"0123456789abcdef","identity":{"host_id":"11111111-1111-4111-8111-111111111111","credential_id":"22222222-2222-4222-8222-222222222222","generation":"33333333-3333-4333-8333-333333333333"}}
```

```sh
printf '%s\n' '{"schema_version":1,"command":{"operation":"inspect","binding":{"host_id":"11111111-1111-4111-8111-111111111111","coordinator_origin":"https://coordinator.example"},"project":"0123456789abcdef"}}' |
  target/debug/gwt-mobile-host
```

点検応答は公開 identity・binding・project・期限だけです。scope/identity 不一致、期限切れ、
私有保存条件違反は拒否します。`already_exists` または `commit_uncertain` では、期待する
発行 identity を明示設定して `inspect` を実行し、結果を見て復旧を判断してください。
自動再試行・copy 削除・再発行は行いません。不正な設定・私有保存の前提・時計は明示的に
修復してから再点検します。両操作とも通信を開始せず、現在の台帳上の発行・失効状態や
登録成功を証明しません。Windows の私有保存には未対応です。`--help` でも request と
保存条件を確認できます。

### `gwt serve` 廃止について

`gwt serve` / `gwt --headless` 経路は v10.0.0 で削除されました (SPEC #2920 Q9)。
従来のコマンドを使っていた CI / 自動化スクリプトは、現状の `gwt` 出力
(`gwt browser URL: ...`) と `GWT_BROWSER_URL_FILE` 環境変数のハンドオフ契約を
利用してください。埋込サーバーが起動すると、同じ URL 取得経路を使えます。

信頼境界は **LAN のみ** (VPN-extended LAN を含む) です。埋込ブラウザサーバー
には TLS 終端、認証ゲート、レート制限は組み込まれていません。`--bind` で
公開した IP に到達できる主体はすべて trusted と見なされ、ターミナル起動を含む
全 UI 操作が可能になります。既定値は `127.0.0.1` で、ネイティブ GUI と同じ
ローカルループバック信頼モデルを維持します。外部からアクセスする場合は、
ポートを公開インターネットに晒さず、VPN (Tailscale、WireGuard など) 越しで
LAN に入ってから接続してください。

プラットフォーム注記: Linux では `tao 0.35` が EventLoop 生成時に display
server (X11 / Wayland) を要求します。macOS / Windows のブラウザサーバー起動は
追加の display 設定不要ですが、Linux の pure-headless 環境 (DISPLAY 無し) では
`Xvfb` / `xvfb-run` を併用するか、SPEC-1942 follow-up の tao 切り離し対応を
待ってください。

すべての HTTP / WebSocket リクエストは `tracing::info!(target = "gwt_access",
...)` で記録されるため、stderr と `~/.gwt/logs/<date>/` で「どこからアクセス
されているか」を即時に確認できます。`/healthz` は `debug!` に降格されており、
ヘルスチェックでログが埋まりません。

Lifecycle: 新しいプロジェクトの仕事は、その Project 画面を表示してから起動します。
保存タブの復元やバックグラウンド接続だけでは起動しません。ページヘッダーの
**Close Project** はその画面を閉じ、同じプロジェクトの画面が残っていれば仕事を継続します。
最後の画面を閉じる場合や Hub の Close では、**Continue**・**Stop**・**Cancel** を選べます。
Continue は、そのプロジェクトで依頼済みの仕事を再起動後も継続する選択を保存します。
Stop は新規起動を止め、稼働中の仕事を排出し、Work・会話・履歴を保持します。
Cancel は画面を開いたままにします。他のプロジェクトには影響しません。

ブラウザ自身の閉じるボタンや接続断から Continue・Stop を推定しません。
選択未確認の場合は Hub に戻って解決できます。一覧とプロジェクト対象の PM 設定には、
稼働状態・理由・観測時刻・取得不能を表示します。停止結果が不確かな場合は、runtime の
確認まで Stopping または Unknown のままです。Agent は `project.execution.status` で照会でき、
登録 PM は対象を特定した人間の指示または承認により `project.execution.choose` を使用できます。

サーバー全体を停止するには、トレイの **Quit**、または `Ctrl-C` / `SIGTERM` を使います。
gwt は PTY をドレインしてから graceful shutdown を実行します。tray 常駐プロセスは
1 OS-login ユーザーにつき 1 つだけで、二重起動した `gwt` は既存 URL を出して終了します。

### gwtd operations and daemon

この節と[英語版](README.md#gwtd-operations-and-daemon)を operation、daemon の使い方、
互換性に関する利用者向け説明の正本とします。
`gwtd` operation は stdin JSON envelope で処理され、gwt のメインウィンドウは起動しません。
gwt が起動したエージェントとシェルでは、同じコマンドを `gwtctl` の名前でも呼べます。
承認が必要な operation では OS のネイティブダイアログが表示されることがあります。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.section","params":{"number":1784,"section":"plan"}}
JSON

gwtd <<'JSON'
{"schema_version":1,"operation":"pr.current","params":{}}
JSON

gwtd <<'JSON'
{"schema_version":1,"operation":"board.show","params":{}}
JSON

gwtd <<'JSON'
{"schema_version":1,"operation":"daemon.status","params":{}}
JSON
```

応答は `ok`、`operation`、`exit_code` と従来の人間向け `output` 文字列を維持します。
JSON object/array のレポートは `data` にも直接入ります。対象には `execution.status`、
`board.show`、`pr.list`、PM の status operation などが含まれます。`issue.view` は Issue の
各フィールド、`pr.view` / `pr.current` は PR snapshot を `data` に返します。
PR が無い `pr.current` は `data:null` です。`pr.checks` と verify 系の既存 data 契約も
維持します。テキストのみの operation は `data` を省略する場合があります。
新規の呼び出し側では `output` の解析より `data` を優先してください。

リポジトリを移動した場合は、実行中のセッションを停止し、実行台帳がある移動先の
各 worktree で `gwtd` を起動します。次の JSON の旧パスを移動前の絶対パスに置き換え、
標準入力に渡してください。Windows でも区切りには `/` を使えます。

```json
{"schema_version":1,"operation":"execution.rebind","params":{"previous_worktree":"/old/path/to/worktree"}}
```

旧パスが残っている場合や、移動先の実行記録が旧パスの信頼済み記録や台帳の現世代と
一致しない場合は拒否されます。拒否された場合は元のファイルを保持してください。
Work イベントは取り込み時にブランチ、相対パス、サイズ、更新日時を別途照合するため、
移動時はファイルの更新日時を維持してください。

失敗応答には `error_category` と安定した `error_code` を付与します。カテゴリは
`not_found`（例: `NOT_FOUND_ISSUE`）、`conflict`（`CONFLICT_CONCURRENT_WRITE`）、
`permission`（`PERMISSION_DENIED`）、`input`（`INPUT_VALIDATION_FAILED`）、
`internal`（`INTERNAL_INDEX_INTEGRITY`）、`external`（`EXTERNAL_NETWORK`）、
`operation`（分類情報の無い非ゼロ結果: `OPERATION_FAILED`）です。
`ISSUE_CACHE_CONFLICT` など既存の固有コードは維持します。型情報で分類し、型情報が
失われた従来の失敗はメッセージの文言から推測せず fallback を使います。
`refusal` と復旧フィールドの意味は変わりません。不正 envelope も終了コード 2 の
JSON 応答を返し、`error_category:"input"`、`INPUT_*` コード、`operation:null` を
含みます。入力を伏せる intake 診断では、呼び出し側の秘密情報を出力しません。

入れ子の operation も `data` 内では JSON object です。応答を一度デコードすれば、
`pm.operation.execute` の監査結果は `data`、内側の envelope は `data.after`、
内側の JSON レポートは `data.after.data` で直接読めます。互換性のため従来の入れ子の
`output` 文字列も維持します。error code は失敗の分類であり、再試行の許可や
リモート更新が確定したことの証明ではありません。

[operation catalog](crates/gwt/src/cli/operation_catalog.rs) の `OPERATIONS` は、
v9.167.1 時点で **36 系統・230 件の canonical operation** と **40 件の alias**
（受理する表記は合計 270 件）を定義します。系統は最初のドットより前の名前で数え、
単独の `search` も 1 系統です。canonical 名は小文字で、階層をドット、同一階層の複数語を
アンダースコアで区切ります（例: `workspace.project_scan`）。alias は明示登録された別名
だけを受理します。例は `actions.job_logs` の `actions.job-logs`、`pane.close` の
`pane.stop` です。ハイフンとアンダースコアの任意置換はできません。
新規スクリプトや案内には canonical 名を使います。catalog 内の
`catalog_covers_every_dispatched_operation` テストが
[JSON dispatcher](crates/gwt/src/cli/json_envelope.rs) と受理する表記の一致を検証します。
件数を更新するときは source checkout で次を実行して再集計します。

```bash
python3 - <<'PY'
from pathlib import Path
import re
catalog = Path('crates/gwt/src/cli/operation_catalog.rs').read_text()
names = re.findall(r'name: "([^"]+)"', catalog)
aliases = re.findall(r'aliases: &\[([^\]]*)\]', catalog)
alias_count = sum(len(re.findall(r'"[^"]+"', group)) for group in aliases)
print(len(names), len({name.split('.')[0] for name in names}), alias_count)
PY
```

ヘルプには `gwtd --help` / `gwtd --help daemon` を使います。
`gwtd --help` は全系統を列挙し、各 `gwtd --help <family>` の末尾には
同じカタログから生成したその系統の全 operation 一覧が付きます。
通常の operation を argv で渡す `gwtd daemon start` 等は拒否されるため、
`daemon.start` を envelope で送ります。managed hook は専用 argv transport の
`gwtd hook event <Event>` / `gwtd hook provider-event <provider> <native-event>` を維持します。

デスクトップアプリまたは新しく起動した daemon が、端末の名簿を
`machine-state/roster.json` に、各プロジェクトの割当と PM 登録を
`project-state/agents.json` に移行します。CLI で更新時に移行を求められた場合は、
先に新版のデスクトップアプリか daemon を起動してください。

既存環境の初回移行時に限り、旧 registry と移行対象の各 `pm.json` に
旧版の書き込みを拒否するファイルを置きます。移行前に存在しなかった
ファイルは巻き戻し時に除去します。新規環境と移行後に追加したプロジェクトには
置かないため、新版のクライアントだけを使用してください。

Agent registry の schema 5 へ戻す場合は、すべての Agent、デスクトップアプリ、
daemon を終了し、**現行版**の `gwtd` で移行前の状態を復元します。
**移行後に新しい保存先で行った変更は引き継がれません。**

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"agent.registry.restore_schema5","params":{}}
JSON
```

成功後は schema 5 対応版を直接起動してください。さらに古い版へ戻す場合は、
以下の schema 4 または 3 の手順を schema 5 対応版の `gwtd` で実行してください。

Agent registry の schema 4 は読めるが schema 5 は読めない旧 binary へ戻す場合は、
デスクトップ app と daemon を終了してから、schema 5 対応版の `gwtd` で次を実行します
（schema 5 は、各 project の Agent の割当・PM の選択・メンバーの履歴を、その project の record に持ちます）。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"agent.registry.restore_schema4","params":{}}
JSON
```

全 project の Agent の状態を共有 registry に戻します。途中で止まった場合は、もう一度実行すると完了します。
新しいデスクトップ app を次に起動すると、状態は再び各 project の record へ移ります。

Agent registry の schema 3 だけを読める旧 binary へ戻す場合は、すべての Agent、
デスクトップ app、daemon を終了してから、schema 5 対応版の `gwtd` で次を実行します。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"agent.registry.restore_schema3","params":{}}
JSON
```

移行時の backup へ戻すのではなく、現在の共有 registry と全 project の確定済み prefs を
schema 3 に書き戻します。Agent の割当が残る場合、Session が稼働中または不在を確認できない場合、
record の欠落・破損、未知の mirror 内容がある場合は拒否します。Agent の終了と予約解除は
通常の操作で行い、mirror の競合は `agent.registry.status` / `agent.registry.reconcile` で
確認・解消してから再実行してください。拒否を回避するために record を削除しないでください。
registry の置換は原子的で、中断しても完全な schema 4 または完全な schema 3 が残ります。
record と移行時の `agent-registry.schema3-backup.json` は保持します。成功後は旧 binary を直接
起動してください。新しいデスクトップ app を起動すると schema 4 に再移行します。
schema 3 で再実行しても変更はありません。

runtime daemon は macOS/Linux の Unix domain socket と Windows の named pipe に対応します。
GUI はプロジェクト daemon を監督し、必要に応じて起動・置換するため、通常の GUI 利用で
手動の `daemon.start` は不要です。standalone daemon を起動する場合、次の操作は呼び出した
プロセスでサーバーを動かし、終了まで接続したままになります（利用可能な daemon が既に
あればその旨を返して終了します）。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"daemon.start","params":{}}
JSON
```

endpoint metadata は [`RuntimeScope::endpoint_path`](crates/gwt-core/src/daemon.rs) が定義する
`~/.gwt/projects/<repo-hash>/runtime/daemon/<worktree-hash>.json` に保存します。
endpoint の `bind` は Unix socket または Windows pipe を指します。長い Unix socket path は
短縮される場合があるため、JSON ファイルと同じ場所とは限りません。live endpoint metadata を
編集・削除しないでください。起動時には停止済み owner の stale descriptor を掃除できますが、
互換性のない client が live owner の descriptor を削除することはありません。

`gwt` と `gwtd` は同じ配布版を使ってください。互換性は次の境界ごとに判定し、
全体を通じた version negotiation は行いません。

| 境界 | 受理する版数と挙動 |
| --- | --- |
| stdin JSON envelope | `schema_version:1` のみ（省略時も 1）。別 schema 版数と未知の operation は拒否します。 |
| Daemon IPC | 現在の `DAEMON_PROTOCOL_VERSION` は 4。endpoint と handshake の protocol version、および scope と認証 token の一致が必要です。 |
| Project `OwnerCommand` transport | client は製品版数 `daemon_version` が一致する endpoint だけを再利用します（前後の空白・先頭の `v` は正規化）。`OwnerRequest` 自体に独立した版数交渉フィールドはありません。 |

GUI supervisor は起動・復旧時に別の製品版数の daemon を認証した上で置き換えます。
`daemon.status` / `daemon.subscribe` は IPC 契約に従って観測・接続する操作であり、
その製品版数に基づく置換は行いません。判定の実装は
[daemon contract](crates/gwt-core/src/daemon.rs)、
[supervisor](crates/gwt/src/daemon_supervisor.rs)、
[project runtime client](crates/gwt/src/project_runtime/client.rs) にあります。

`workspace.project_scan` は host endpoint の探索について、cache の利用、列挙した
件数、経過ミリ秒を返します。消失した root と停止済み host は repository identity の
解決前に除外します。共有 cache は候補一覧だけを保持し、endpoint とプロセスの状態は
呼び出しごとに確認します。

`workspace.project_prune` は既定で `~/.gwt/projects` の退避候補を調べるだけです。
候補の hash と `manifest_hash` を確認し、その hash と `dry_run:false` を渡すと
対象を `~/.gwt/project-quarantine/<id>/` へ移動します。ファイルは削除しません。
開いている project、稼働中 Session、PM、直近の書き込み、未知・破損状態は保持します。
走査中に稼働情報が変わったドライランは `protection_changed:true` を返します。
適用時は保護対象を再読込し、その後の変化があれば中断します。計画が変わった場合は
ドライランをやり直します。退避先の manifest に復元対象が残り、
gwt を閉じた後、元の hash の保存先が存在しない場合だけ元へ移動して復元できます。

`fleet.inventory` はプロジェクトの agent プロセス・pane・Monitor 行を1つの
JSONレポートで返します。対応が取れない行、worktreeの重複、配信の判定根拠、
一部の観測元が使えない場合の診断も含みます。`fleet.orphans` はpaneが観測されない
プロセスを列挙します。pane情報の取得失敗時はorphanと断定しません。

登録済みPMは `fleet.disposition` に空でない `targets` 配列を渡して整理できます。
選んだ行の `id`、`session_id`、paneの `child_pid` / `child_started_at` を指定します。
プロセスのみの対象には代わりに `pid` / `started_at` が必要です。
配信状態がunknownの集合は `allow_unknown:true` を明示しない限り拒否されます。
現在のclaim保持者、稼働中executionの保持者、未配信の作業は保護されます。
`fleet.orphan.terminate` はプロセス対象のみ受け付けます。対象ごとにreceiptを返し、
世代変更、未対応backend、プロセス終端未確認を報告します。通常closeへはfallbackしません。
orphan終端には固定OS process handle（LinuxのpidfdまたはWindowsのprocess handle）が必要です。
他のOS、handle取得不可、lifecycle権限が不確かな場合はプロセスを保持します。
`allow_unknown` で上書きできるのは配信状態の不確かさだけです。

`pane.health` は既存の workspace と runtime sidecar の状態から、GUI event loop に
依存せずプロジェクトの pane health を読み取ります。応答の `output` 文字列を JSON として
読んだ `panes` 配列に、各 pane の `classification`、`reason_code`、`recommended_action`
を返します。`params.id` を省略すると全 pane、`pane.list` の ID（raw pane ID も可）を
渡すと単一 pane が対象です。
推奨 action は判断材料であり、この operation 自体は close・relaunch・stop・requeue
を実行しません。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"pane.health","params":{}}
JSON
```

`actions.dispatch` は共有 GitHub API budget を使って workflow を起動します。
既定ではすべて拒否します。`~/.gwt/config.toml` でリポジトリごとに
workflow のファイル名を許可します。

```toml
[allowed_workflows]
"akiojin/gwt" = ["prepare-release.yml"]
```

リリース用の許可は、登録済み PM が `actions.release_policy.status` と
`actions.release_policy.add` で設定できます。先に status を読み、UUID の
`request_id`、現在の `expected_token`、短い `reason`、exact scope の
`instruction_id` または native `approval_id` を指定します。現在のリポジトリの
`prepare-release.yml` だけを追加し、既存設定を保持します。検証済み checkout CLI は
アプリ更新前でも PM の既存 Host bridge を使用でき、代替の認証情報は不要です。
稼働版が操作を認識しない場合は `pm.capabilities` を確認してください。

完了した同じ要求の再送は、変更を再適用せず receipt を返します。結果不明の場合は
status を読み、要求を保全して再送しないでください。
`actions.release_policy.rollback` は新しい要求と scoped 権限に加え、成功した add の
request_id を `added_by` に指定します。その要求が追加し、記録した変更後の状態が
維持されている許可だけを取り消せます。許可設定と workflow の送信は別操作です。

固定した過去ソースの Windows 診断は、`actions.diagnostic.observe` に
`profile_id: "windows-4777-restore-f351-v1"` を渡して確認できます。応答には
公開済み profile の digest、必要な PM 権限、リポジトリの許可状態、回復手順が含まれます。
`actions.diagnostic.request` はその profile、`expected_profile_digest`、UUID の
`request_id` を受け付け、任意のソース・パッチ・コマンドは選べません。
専用 workflow の明示的な許可が必要です。`akiojin/gwt` では
`actions.diagnostic.policy.status` を読み、`actions.diagnostic.policy.add` に
新しい UUID の `request_id`、現在の `expected_token`、短い `reason`、exact scope の
`instruction_id` または native `approval_id` を指定します。`windows-diagnostic.yml`
だけを許可し、既存設定を保持します。`.rollback` は同じパラメータに加え、成功した
add receipt の ID を `added_by` に指定します。リリース用の承認は流用できません。
許可設定では診断を送信しません。

送信後は `request_id` で照会します。送信結果が不明でも再送せず、確実な実行開始前の
結果を検証できた場合だけ、`preexecution_of` と `expected_predecessor_revision` による
訂正を一度受け付けます。`actions.diagnostic.cancel` は正確な `expected_run_id` と
現在の `expected_revision` を要求し、取消受付を cleanup 完了とは扱いません。
診断結果には失敗・cleanup 未観測をそのまま残し、Ready の検証証拠には使用しません。
各ケースの終了コードは provider ごとの共有テストプロセスの実測値で、個別ケースの
プロセス終了値ではありません。バイナリ情報には Cargo の `test` profile と実測 hash を記録します。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"actions.dispatch","params":{"workflow":"prepare-release.yml","ref":"develop","inputs":{"bump":"auto"}}}
JSON
```

`workflow` はファイル名または正の workflow ID を受け付けます。ID の場合も
解決したファイル名が許可されている必要があります。checkout の
`.github/workflows/` にファイルが存在し、指定した branch / tag 上で
`workflow_dispatch` を宣言していることを検査します。`inputs` は省略可能な
JSON object です。入力名、必須値、型、choice の選択肢を送信前に検査します。
成功応答は送信の受付を示します。実際の run は GitHub Actions で確認してください。
拒否時は修正すべき設定や入力契約を示し、入力値や GitHub の生エラー本文は出力しません。

`workspace.update` の応答を失った場合は、表示された `operation_id` を同じ Session の
`workspace.receipt`（`params: {"operation_id":"<UUID>"}`）に渡して確認できます。
この読み取り専用照会は Host へ接続せず、更新も再送しません。`applied` は永続化の完了、
`unconfirmed` は旧 Host を含め証拠がまだ確認できない状態であり、更新の失敗を意味しません。

`board.show` は、選択された workspace / session から見える最新20件を時系列順で
返します。`params.limit` に非負整数（例: `15`、`0` は空）を指定して件数を変更できます。
`params.all: true` は全宛先を対象にして既定上限を解除しますが、明示した `limit` が
常に優先します。provider の保持窓は残り、`all` は全履歴の読み込みを意味しません。
未知のキーは受け付けるキー一覧を示して拒否します。既存の `board` フィールドは維持し、
`page.total_entries` はCLI制限前の可視snapshot件数、`page.returned_entries` は
返却件数、`page.truncated` はCLI制限による省略の有無を示します。
`blocked` の各 entry は `escalation` オブジェクト（`resolved` 真偽値、`resolved_at`、
`resolved_by_entry_id`）を持ちます。escalation index に無い blocked entry は
`indexed: false` / `resolved: null` を返します。`params.unresolved: true`（既定 `false`）
を指定すると、未解決の blocked entry だけを返します。絞り込みは `limit` より先に適用されます。

返却サイズはおおむね「件数 × シリアライズされた1件のサイズ + metadata」です。
1件平均2 KiBなら20件で約40 KiBです。固定バイト上限はなく、長文ほど増え、
`all: true` では数百 KiB以上になる場合があります。

managed hook とプロジェクト runtime の委譲は `gwtd` を使います。プロジェクトを
開くと共有 daemon が起動、または既存 daemon に再接続します。daemon は agent pane
と Issues を所有します。接続障害はそのプロジェクトだけに影響し、Hub と
他のプロジェクトは引き続き利用できます。GUI が起動した daemon は最後の GUI が
切断し、再接続の猶予期間を過ぎると終了処理へ進みます。ただし、明示 Continue の
未完了仕事がある間は、そのプロジェクトの runtime を保持します。GUI を一つ閉じても共有
daemon を強制終了しません。明示的な JSON `daemon.start` は停止するまで常駐し、
既存の GUI 管理 daemon に対しても常駐へ切り替えます。`daemon.status` で現在の
endpoint を確認できます。

owner のヘルスチェックが連続してタイムアウトすると、通常の接続障害とは区別して
**Wedged** と表示します。GWT はスタックサンプル（macOS）、直近の terminal-delivery
警告、CPU の観測値を `~/.gwt/logs/owner-recovery/<pid>-<id>/` へ自動保存します。
Project のステータス欄にある **Restart daemon…** から内容を確認して再起動できます。
診断保存後に SIGTERM を送り、猶予期間内に終了しなければ SIGKILL を送ります。
同じ daemon が所有する全 agent（他プロジェクトの agent を含む）が停止し、未保存の
ターミナル作業を失う可能性があります。確認なしで daemon を強制終了することはありません。

Hub の **終了待ちプロジェクト** には既知のプロジェクトの daemon 状態を表示します。
**再確認** で更新し、**終了を再試行** で失敗した終了処理を再試行できます。対象は
認証済みで終了処理中の GUI 管理 daemon に限り、GUI が接続していないことを確認します。
所有者の変更やプロジェクトの再オープンで観測は無効になるため、再確認してください。
常駐 daemon、接続中のプロジェクト、所有者を確認できない daemon はこの操作で
終了できません。失敗理由は対象プロジェクトの `DaemonFault` に記録されます。

macOS / Linux の daemon control は Unix ドメインソケット、Windows はローカル
named pipe を使用します。private runtime 接続は認証され、認証情報は Rust と
`~/.gwt` 配下の endpoint file 内に保持されます。Windows Service はインストール
しません。手動起動した daemon は Ctrl-C、SIGTERM、または OS のコンソール終了
signal で停止できます。

## Agent Workflow

1. プロジェクトを開く、GitHub から clone する、または前回のプロジェクトを復元する
2. `Board`、`Issue`、Knowledge search surface で現在の作業、
   関連 owner、過去の判断を把握する
3. 新しい作業はホームで PM に相談します。設計が必要な作業は GitHub Issue に
   `gwt-spec` ラベルを付け、SPEC を記録します。
4. **Execute** レーンでは、登録済みの作業を実行する。`Open Workspace` が既存
   branch 上で `Agent` を起動する、背後の `Issues` が登録済み Issue を
   自動で拾う、または owner が既知なら Issue detail から `gwt-execute #N` で直接 Launch Agent する
5. Execute 起動が確定すると、gwt が作業用の branch と worktree を用意します。
6. Agent 実行中は shared Board に status、claim、next、blocked、
   handoff、decision を残して coordination する。Board 投稿を Slack / Teams
   にも流したい場合は、先に remote Board provider を設定します。手順は
   [Board プロバイダ](#board-プロバイダ-local--slack--teams) を参照してください

主なウィンドウ:

- `Agent` — Open Workspace / Issues / Launch Agent から作成される実 coding-agent process window
- `Board` — reasoning と coordination のための user / agent shared timeline
- `Issue` — semantic search、detail pane、design-required tag、Launch Agent handoff
  を備えた cache-backed Work Item Knowledge Bridge。legacy `SPEC` window も同じ
  Work Item view を開きます。Issues が自動起動した Agent は、
  独立した Issues 面の右ペインに読み取り専用でミラー表示されます。入力
  したいときは `Windowize` で同じセッションをネイティブ端末に開けます。各行には対応する Work
  の lifecycle・注意理由・PR 状態が表示され、`Continue work` / `Resume` /
  `Clean Up` をその場で実行できます
- `Logs` — project diagnostics と live log surface
- `Environment variables`（レールでは **Env vars**） — 上書きする値と継承を無効にする変数を、名前付きのセットとして管理します。**Settings → Issues → Environment variables** でセットを割り当てると、そのプロジェクトで次に起動するエージェントに適用されます。アップグレード時は登録済みプロジェクトと端末の既定に旧セットを引き継ぎます。新規登録したプロジェクトは **None** から始まります。
- `Settings` — application と agent の設定。`System` タブで Workspace summary
  と Board 投稿本文の出力言語を `Auto / English / 日本語` から選択できます
  (Auto は OS locale を参照し、`C` / `POSIX` や未設定時は English にフォール
  バック)。設定はグローバルで `~/.gwt/config.toml` の `[ai].language` に保存
  されます。UI 文言は引き続き英語固定です (SPEC-1933 NFR-005)。
  アプリ全体とプロジェクトごとの設定は区別して表示します。`This project` では
  Autonomous、開始と停止、キュー補充、許可ラベル、使う実行環境、環境変数を編集できます。
  新しい Issue の担当は PM が決めます。**Agent roster** の並び順は、PM に示す推奨候補の順に使います。
  Settings は Application / Project の左ナビと右の内容ペインに分かれ、編集対象の名前を表示します。
  `System > Auto-apply updates` は全プロジェクト共通で、開いて
  いるプロジェクトの少なくとも1つで Autonomous が有効なときに適用します。
  旧プロジェクトの値は一度だけ移行し、どれか1つが ON なら全体を ON にします。
  System には保存値・有効値と、更新の保留理由も表示します。GUI で変更するか、
  PM に `update.settings.set` の `auto_apply_updates` で変更を依頼できます。
  `update.settings.status` で状態を読み取れます。
  この設定は Issues の設定から除外されています。
  AI ツールの更新、gwt の更新のダウンロード、プロジェクトのクローンなど、ほかの
  画面の変更も PM に頼めます。削除、導入、上限の変更などは、先に Decide に
  カードが出て、`Approve` を押した後に 1 回だけ動きます。サインイン、鍵の入力、
  PM の指名は、自分で行います。
  更新の確認は、起動している版のチャンネルに従います。RC 版
  （`vX.Y.Z-rc.N`）には次の RC と、そこから昇格した正式版が候補に出ます。
  正式版には正式版だけが候補に出ます。チャンネルを自分で選ぶには、
  `~/.gwt/config.toml` の先頭に `update_channel = "rc"` または
  `update_channel = "stable"` を書きます。
  ダウンロード済みの更新が起動時に適用されるのは、その更新をダウンロードした
  実行ファイルから gwt を起動した場合だけです。別の gwt の実行ファイルを
  起動すると、その実行ファイルがそのまま起動します。
  `Restart now` では稼働中 agent の件数、pending claim、verification lease、
  関連 Issue を確認してから適用します。作業中は `Apply after all agents finish`
  が既定の選択肢となり、新規起動を保留して既存作業の終了まで待ちます。
  代わりに `Restart now` を明示確認すると、稼働中 agent を停止して直ちに再起動します。

特定の窓の cleanup が失敗すると、他の稼働中の窓の接続を保ったまま30秒後に一度再試行します。
待ち時間は `~/.gwt/config.toml` の `[project_owner].reconciliation_timeout_secs` に
正の秒数を指定して変更できます。再試行も失敗した場合は、その窓の exact cleanup を保留し、
`errors.list` に `needs_human` 診断を記録します。

同じファイルで `[project_owner].seat_host = true` にすると、新しく起動するエージェントを
1 つずつ別の小さなプロセスで動かします。gwt を更新しても、gwt や gwtd が異常終了しても、
エージェントは作業を続け、gwt が戻ると同じ画面に表示されます。gwt を終了すると、
今までどおりエージェントも止まります。gwt が 24 時間戻らないときは、エージェントは自分で
終わります。`daemon.stop_seats` operation で、まとめて止めることもできます。
既定ではオフで、Windows ではまだ効きません。

`Agent` は coding agent セッション用の実プロセスウィンドウです。`Board` は
Agent が status、decision、handoff、request を外部化する coordination surface です。
Work Item Knowledge Bridge は frontend から GitHub API response を直接描画せず、
ローカル Issue cache と semantic index を使います。

Board は各ウィンドウで最大1,000件を保持します。先頭までスクロールするか
`Load earlier entries` を選ぶと、古い投稿を再取得できます。過去の履歴を閲覧中は
`Back to latest entries` で最新の更新へ戻れます。

実装 Agent はこの端末のプロジェクト間で共有する永続メンバーとして、出力言語に合う名前を持ちます。
同じメンバーが複数プロジェクトを同時に担当できます。各プロジェクト内では1担当とし、端末共通の起動上限も維持します。
Agents の同じ行に各プロジェクトの担当を表示し、別プロジェクトの担当を選ぶとそのプロジェクトを開きます。
登録済みメンバーは、現在の担当が終わるとプロジェクトの起動設定に従って自動で新しい作業の選定対象に戻ります。
登録名が重複したときは、既存メンバーの名前とツールを表示します。
**Show member** で該当行へ移動できます。
新しい Issue では空いているメンバーを再利用し、SPEC の続きでは前回の担当が空いていれば優先します。
新しいメンバー名は共有名簿内で重複せず、候補が尽きると言語に合う姓で候補を広げます。
Agents の共有編集欄で、メンバーのツール・モデル・推論・実行先を編集できます。実行先はメンバーの指定を優先し、未指定なら各プロジェクトの既存設定を引き継ぎます。Docker service・shell・routing はプロジェクト固有です。ツール変更時は以前のツール固有の設定を消去します。Manage tools からインストール・更新を開けます。Open shell for sign-in でシェルを開き、ツールの通常のサインインを行えます。コマンドは自動実行しません。
メンバーの保存設定は、保存済みの起動プロファイルを使う次の NEW 起動に適用します。Launch Agent は現在のフォームを使い、ツールが対応していれば権限プロンプトを省略します。Auto は tier 設定を使います。未配送の Issue の作業を新しいセッションで始めるときは、権限確認なしで動き、省略に対応しないツールでは起動を拒否します。実行中の Session と同じ会話の再開は記録済み設定を保持します。
Issue に対する新規の Launch Agent は、**Configure and start** を選んだあと 3 段で進みます。**Issue & assignee**（登録済みエージェントを選びます。推論・速度・性格を表示し、保存値は変わりません）、**Launch plan**（担当・実行環境・ブランチ・実行場所・権限）、**Confirm** の順です。セッションは選んだエージェントとして、プロジェクトの実行環境で始まります。再開、前回の設定での開始、既存ブランチを開く操作、**Open a shell** は最初の画面に残ります。Issue の無い起動と、登録済みエージェントがいないプロジェクトは、従来の設定フォームのままです。
既存名簿は project runtime 起動時または Agents 読み取り時に移行され、旧バージョンから新形式の設定は編集できません。
移行元で名前が同じ人物も別メンバーとして保持します。
復元や再起動でもメンバー ID と名前を維持します。Agents、エージェント端末、Kanban、Board、
Issue コメント、PR の担当者表示に名前が現れます。常駐 PM は PM・ヘッダー・Agents の各面で、
割り当てられた名前と PM バッジをあわせて表示します。

Windows の Host 起動では、Launch Agent で Command Prompt、Windows PowerShell、
PowerShell 7 を選択できます。Docker 起動では引き続きコンテナ内のシェルを使います。

ターミナルウィンドウでは、テキストをドラッグ選択してマウスボタンを離すとコピー
できます。Windows では `Ctrl+C` で現在の選択をコピーして選択を解除します。
選択がない場合、`Ctrl+C` は実行中のターミナルプロセス向けの割り込みのままです。
Linux では `Ctrl+Shift+C` でも現在の選択をコピーできます。
エージェントがマウスを追跡している場合も、ホイールで保持済みの履歴をスクロールできます。
マウス追跡中のアプリでは `Shift+drag`（macOS は `Option+drag`）で範囲選択できます。
ターミナルにマウスを合わせると、この修飾キーの案内も表示されます。

## Issue サーフェスと Issues

左ナビの **Issues** から、キャッシュ済み GitHub Issue を Backlog / Queued /
Active / Done の 4 列で表示します。各行の実行状態と操作はそのまま利用できます。
Backlog から Queued へドラッグすると実行対象に追加され、逆方向でキューから外れます。
Queued 内では順序を変更でき、複数選択の移動は 1 回のキュー操作で送信されます。
Active と Done は実行ライフサイクルに従うため、ドラッグでは変更できません。
Queued には `auto-refill` などの追加元も表示されます。

このホストの自動起動キューから除外するには、Issue を Backlog に移動します。
`hold` ラベルはキューへの追加・準備状態・依存関係・起動に影響しません。
未整理のフィードバックや信頼されていない作成者の Issue は引き続き source triage が必要で、
行には **Needs triage** と除外理由を表示します。

保守用の `issue.monitor.queue.remove` に `all_terminals:true` を指定すると、このマシンの
project store に保存された全端末のキューから `numbers` を外し、自動補充の手動除外も記録します。
省略時はこのホストだけが対象です。別マシンの独立した project store は変更しません。

macOS では CLI と Monitor が `scutil --get LocalHostName` をホスト ID として使用し、
取得できない場合は `whoami::hostname` にフォールバックします。他 OS は `whoami::hostname` を使います。
ID はプロセスごとに一度取得するため、マシン名の変更後は gwt を再起動してください。
`issue.monitor.status` の `caller_host_identity` で ID・取得元・ネットワーク上のホスト名と異なる理由を確認できます。
旧ホストのキューを復旧するには、`issue.monitor.queue.adopt` に `{"terminal":"old-host"}` を渡します。
未実行の項目を自ホストへ移し、旧スケジュール予約を解放して再計画します。
claim 取得中・起動中・実行中の作業は既存の所有者に残し、他のホストのキューは変更しません。

前提 Issue の完了を待つには、Issue 本文に `Blocked-by: #123 #456` のような行を追加します。
Monitor はキュー内の位置を維持し、**Blocked by dependency** と未解決の Issue 番号を
表示して、次の実行可能な Issue を起動します。
前提 Issue の close または作業の完了を確認すると待機を解除します。
前提の情報が無い場合や判定できない場合は依存待機を適用せず、循環は警告を表示して
循環する辺だけを無効にします。マーカーを削除した場合も次の scan で待機を解除します。

Active 列には、この端末でエージェントプロセスの生存を確認した Issue を表示します。
Active バッジは PM を含むエージェント人数を数え、Issue 数と PM 人数を別に示します。
同じ Issue にエージェントが 2 人いてもカードは 1 枚です。`Active —` は生存情報の取得待ちです。
過去の活動は **Recorded work**、別の担当者の claim は **Claimed elsewhere** と表示し、
いずれもローカルで動くエージェントには数えません。

検索と Kanban / Split の切り替えは同じ行に並びます。要約帯には Running（稼働中）、
Waiting（Full / Hold / Empty）、Stopped（停止）、Error の状態、Active / Queue の件数、
容量通知へのリンク、隣り合う Auto-refill と Autonomous、Start / Stop、**Issues settings** を表示します。
スイッチの On / Off はサーバーで確定した状態を示します。現在の障害だけを赤く表示し、
エラーの詳細と履歴は通知センターで確認できます。**Issues settings** から **Settings → Project → This project** を開き、
**How work runs** で、開始と停止、Autonomous、Auto-refill と上限、Allowed labels を設定します。担当は PM が決め、推奨候補の順は **Agent roster** の並び順で変えます。
Issues と Settings は独立した面で、Split view で並べても Issue の検索・選択と設定の編集中入力を保持します。
Auto-apply updates は **System** で設定します。
メンバーは **Agent roster** で登録します。Project settings では名簿人数や機械上限を変更しません。
新規起動には引き続き機械の安全上限を適用し、登録の変更で実行中のエージェントを停止しません。
Auto-refill は**既定で OFF**です。
有効にすると、条件を満たす open Issue を設定したキュー上限まで自動補充します。
空のキューから新しい作業は起動せず、実行中の作業は継続します。

Kanban は既定で全幅です。カードを選ぶとプレビューが開き、**Issue / Output** で
本文・受け入れ基準とエージェントの読み取り専用出力を切り替えます。
段の自動選択が有効な場合、カードには実行中の段、または現在の次回段の候補を表示します。
両タブのプレビューで provider・model・effort を確認でき、**Raise one tier** は
その Issue の次回起動の最低段だけを一段上げます。実行中のエージェントの設定は変わりません。
変更はサーバーで受理された後に反映され、最上段では上げられない理由を表示します。
次回段の候補は起動時の検証で変わることがあります。
**Windowize** でエージェントをネイティブ端末に開けます。**Close preview** または Escape で
全幅に戻ります。狭い幅ではプレビューをボードの上に重ね、列は縮めず横スクロールします。
従来の `issue_monitor` preset も同じ Issue サーフェスを開きます。

共有の **Machine budget** は、名簿が要求するメンバー数とは別の設定です。既定の **Auto** は CPU、空きメモリとディスク、
GUI の CPU 使用量、他プロジェクトの稼働中エージェントを反映します。稼働中のエージェントが
ない登録済みプロジェクトは配分を消費しません。**Machine budget** には制約になった資源を
表示し、Monitor の実装・レビュー上限と PM を含む総数を区別します。計測が未完了または
期限切れの間、Auto は直前の有効上限または保存済み上限（新規設定では 1）を保持します。
`target` が存在しない場合や計測中の場合も、それを理由に新規起動を止めません。
完全な実測により上限が 0 になることはあります。容量を下げた資源や稼働中エージェントの
消費は status とエラー台帳に記録します。
Auto/Manual の machine policy は全プロジェクトで共通です。Manual は
実装・レビュー窓の合計上限で、他プロジェクトの消費を引いた残りを各プロジェクトへ配分します。
PM 窓の会計は別に表示します。
共通の容量設定の仕様は [SPEC #3200](https://github.com/akiojin/gwt/issues/3200) を参照してください。推奨値を超える入力も許可しますが、
検証が完走しない可能性と、時間に依存するテストの失敗が無関係な PR を妨げる可能性を警告します。
名簿のあるプロジェクトでは `issue.monitor.config.set` に `{"max_active":4}` を渡すと登録メンバーが4人に満たない場合に追加します。
machine 上限を Auto に戻すには **Agent limit** の隣の **Auto** ボタン、または
`issue.monitor.config.set` の `{"max_active_mode":"auto"}` を使います。
名簿のあるプロジェクトでも使え、登録メンバーは維持します。
明示的な Manual 上限・名簿サイズの指定は 256 以下です。`max_active` は従来どおり正数を指定します。
人数を減らしても登録メンバーは削除せず、256 人を超える既存名簿も読み取りできます。名簿のない旧設定では、
`{"max_active":4}` を渡すと上限 4 の Manual になります。`issue.monitor.status` は実効上限、
`max_active_agents_override`（共有の要求値）、`max_active_agents_scope: "machine"`、共有実測値の `agent_capacity` を返します。
名簿のあるプロジェクトでは `agent_roster_capacity` と `agent_roster_revision` が共有の人数設定を表します。
`max_active_last_change` は最後の明示的な設定変更の `changed_at` と
`source`（`gui` / `json_operation`）を返し、自動計測による上限更新ではこの記録を保持します。

**Settings → This project** の **Allowed labels** では、GitHub のラベル名と色を見ながら
チェックボックスで複数選択できます。保存済みリストのいずれかに一致する Issue が対象になります。
ラベル一覧はキャッシュされ、**Refresh labels** で再取得できます。取得に失敗するとエラーを表示し、
保存済みの選択は保持します。GitHub 側で削除・改名された選択済みラベルには **Unavailable on GitHub**
と表示され、チェックを外せます。Kanban カードは色付きラベルを最大3件と、残りの件数を `+N` で表示します。
チップや件数にカーソルを合わせると、ラベルの正式名を確認できます。
照合では大文字・小文字と前後の空白を区別しません。空のリストは全ラベルを許可し、従来の対象条件を
維持します。変更は次の scan で反映され、実行中のエージェントは中止しません。
自動化からは
`issue.monitor.config.set` に `{"allowed_labels":["agent:mac"]}` を渡せます。
`issue.monitor.status` は `allowed_labels`、`label_excluded_count`、
`label_excluded_issues` を返します。

open な GitHub Issue は、明示的な追加、有効な Auto-refill、または `urgent` ラベルによる投入
まで Backlog に留まります。キューへの所属は Monitor の実行候補になる条件であり、
準備状態・claim・同時実行数のチェックは引き続き適用されます。行の `Launch now` は
起動フローを開き、起動時に `work/issue-N` のブランチ/worktree を作成して
`gwt-execute #N` でエージェントを開始します。起動失敗は Issue 行に残ります。
live な claim/window の識別情報が失われた場合も、operator は `issue.monitor.stop` に
`params.number` と `params.reason` を渡して失敗した launch を停止できます。
保存済みの失敗 window は同じ Issue の所有である場合だけ使用し、永続的な停止状態と
閉じる対象の pane を返します。
停止した Issue は理由付きの保留として表示され、既定ではこの端末の起動キューから
外れます。`params.remove_from_queue` を `false` にすると、保留したままキューへの
所属を維持します。起動失敗には原因の分類と次の回復操作を表示し、同じ原因の失敗が
続いた場合は設定済みの試行上限後に自動再試行を止めます。

live な launch の停止では、pane が消えていても、その host に対象の agent と子孫
プロセスの終了を要求します。`runtime_stop: requested` は要求の受付を示すため、
終了は `issue.monitor.status` で確認してください。`active_sessions` は pane の有無に
関係なく生存 PID・worktree・既知の `launch_entrypoint` を返します。
停止した runtime は検証を開始できません。既存の作業を続けるには、Session を明示的に
再開して新しい runtime を起動します。対象を安全に特定できない場合は、停止を拒否します。
別の pane に対する `pane.close` は、プロセスツリーの終了後に `closed` を返します。
タイムアウト時や、復元した Session の PTY を捕捉できない場合は終了未確認のエラーと
なります。自分の pane を閉じる場合は、呼び出した agent が終了する前に
`close requested` を返します。

`urgent` は誰でも付与できます。実行候補の urgent Issue は Auto-refill が無効でも
自動投入されますが、明示的なキュー削除は優先されます。既定では付与順に最大2件が
先頭群へ入り、保存済みの通常順序と `max_active` は変わりません。
`issue.monitor.queue.urgent_limit` の `limit` で上限を変更できます（`0` は先頭群への昇格だけを無効化）。
変更前に `issue.monitor.status` の `saved_config` と `config_token` を読み、
その token を `expected_config_token` として渡します。保存観測値には
`urgent_queue_limit` を含みます。不一致なら設定を保存せず、status を再読して変更を再評価します。
応答は従来のキュー項目を保持し、同じ保存 snapshot の `saved_config` と `config_token` を含みます。
guard 省略時は従来の挙動を保ちます。この値比較は ABA 履歴を検知しません。
超過分は通常順序に従います。`issue.monitor.queue.demote` の `number` で指定した Issue は
永続的に通常優先度へ戻り、scan・再起動後も urgent ラベルより降格が優先されます。
降格前に `issue.monitor.queue.list` を読み、`urgent_queue_token` を
`expected_urgent_queue_token` として渡します。保存された urgent 上限・付与情報・降格を
比較対象とし、通常のキュー順序と runtime は含みません。不一致なら設定を変更せず、
list を再読して降格を再評価します。成功応答のキュー項目と新 token は同じ保存 snapshot を表します。
guard 省略時は従来互換で、`null`・空文字・異なる型は拒否します。
この値比較は ABA 履歴や他の control 操作を保護しません。
カードと詳細では urgent・上限超過・降格を区別し、`issue.monitor.queue.list` と
`issue.monitor.status` からも理由と観測済みの GitHub ラベル付与者・時刻を確認できます。
未取得の履歴は不明として表示します。

キューの Issue を誰がどの順で担当するかは PM が決めます。Issues は決まったとおりに
実行するだけで、担当が決まっていない Issue は待ち、理由と時刻を `assignment_waits` に
出します。PM が動いていないときは、Agents の画面で自分で割り当てられます。
`issue.monitor.schedule.read` でメンバー、予定、候補を読み、
`issue.monitor.schedule.assign` を呼ぶか、`issue.monitor.queue.push` に
`agent_member_id` を渡します。実行環境の失敗と消えたウィンドウは同じメンバーで自動的に
やり直し、作業自体の失敗は PM の判断を待ちます。3 回で止まり、人の対応を待ちます。

Agent や自動化からは `issue.monitor.status` で確認し、`issue.monitor.queue.push`、
`issue.monitor.queue.remove`、`issue.monitor.queue.move` で所属と順序を変更できます。
`issue.monitor.queue.list` は、選択端末の保存順 `queue_order` を urgent の表示順と別に返します。
move/remove の前に現在端末の list を読み、その配列を `expected_queue_order` として渡します。
不一致なら設定を変更せず拒否するため、list を再読して変更を再判断し、成功後も読み戻します。
明示的な `[]` は保存キューが空の場合だけ一致し、`null` は拒否します。省略時は従来互換です。
比較対象はキュー順の値であり、途中の変更履歴、urgent metadata、優先順だけの変更、他の設定変更は検出しません。
`issue.monitor.queue.auto_refill` は自動補充の有効化と上限を設定します。
変更前に `issue.monitor.status` の `saved_config` と `config_token` を読み、
その token を `expected_config_token` として渡します。保存観測値には
`terminal_queue_auto_refill` と `terminal_queue_auto_refill_limit` を含みます。
不一致なら設定を変更せず拒否するため、status を再読して変更を再判断します。
成功応答の保存観測値と新 token も読み戻して確認します。省略時は従来互換で、
`null`・空文字・異なる型は拒否します。途中の変更履歴や他の control 操作は保護しません。
`issue.monitor.launch_now` は対象を端末キューの先頭へ明示的に追加し、scan を要求します。
併せて現在端末の `issue.monitor.queue.list` から保存済み `queue_order` を読み、
`launch_now`（または `launch-now`）に `expected_queue_order` として渡します。
両方の順序ガードを同じ設定ロック内で比較し、priority・queue・hold の変更と scan 要求の前に
不一致を拒否します。競合時は該当する status/list を再読して指示を再判断し、
成功後も status と queue list を読み戻します。各ガードは省略可能で、`[]` は対応する保存順序が
空の場合だけ一致し、`null` は拒否します。配列内の10進 u64 文字列は既存互換で受理します。
キュー比較は urgent metadata、他の設定、途中の変更履歴を保護しません。
既存の `issue.monitor.priority.move` と `issue.monitor.priority.set` も利用できます。
途中の優先順変更を上書きしないため、`issue.monitor.status` の保存済み全順序
`priority_order` を読み、いずれの優先順操作または `issue.monitor.launch_now` にも同じ配列を
`expected_priority_order` として渡します。不一致ならキュー追加・hold 解除・scan 要求の前に
更新を拒否するため、status を再読して指示を再判断し、成功後も
読み戻して確認します。明示的な `[]` は保存順序が空の場合だけ一致し、`null` は拒否します。
引数を省略すると従来の挙動を維持します。比較対象は現在の順序の値であり、途中の変更履歴や
他の設定変更は検出しません。
priority.set/move に空でない `reason` を渡すと、理由と適用後の全順序を同時に保存します。
応答と status の `priority_reason_note`（reason、priority_order、recorded_at）で読み戻せます。
reason 省略時は最後の理由付き決定を履歴として保持します。
`priority_reason_matches_order` は保存された順序と現在順序の値の比較だけであり、
鮮度や理由が今も適用できることを証明しません。記録が無い場合は null です。
reason の null、空文字、異なる型は拒否します。
`issue.monitor.config.set` は処理停止、Autonomous
モード無効化、正の `max_active` 上限設定に対応します。条件付きで設定を変更する場合は、
`issue.monitor.status` の `saved_config` と `config_token` を読み、同じトークンを
`config.set` の `expected_config_token` として渡します。不一致なら設定を保存せず、
scan も要求しません。status を再読して変更を再判断し、成功後も読み戻して確認します。
比較対象は保存設定の値で、runtime の観測値や途中の変更履歴は対象外です。
省略時は従来互換、`null` は拒否します。旧 daemon はガードを外して適用せず、
ガード付き変更を拒否します。リポジトリの登録済み PM は
`enabled` / `autonomous_mode` の有効化もできます。他のエージェントは GUI から有効化します。
idle になったエージェント窓はスロットを自動的に解放します。各 scan は起動中の窓を
`review_verdict_published` / `execution_settled` / `binding_dead` /
`stuck_unknown` に分類し（`issue.monitor.status` の行と `idle_windows` で確認可能）、
前 3 種は解放して pane を閉じます。解放された Issue は通常 queue に戻りませんが、
エージェントが実行を settle する前に窓が失われた場合（アプリ再起動が pane ごと落とした
場合など）は requeue され、次の scan が既存ブランチのまま再 launch します。実行レコードが Active の
まま idle な `stuck_unknown` だけは人の判断に残り、stuck タイムアウトの 2 倍を超えると
判断を求める通知を出します。`issue.monitor.release_idle` は同じ解放を Issue 単位
または全 idle 行に対して手動実行し、`dry_run: true` は対象の報告だけを行います。
`issue.monitor.profiles` は起動候補プールを返し、`issue.monitor.profiles.set` は
プールを置き換えます。両応答は opaque な `profiles_token` を返します。
更新時は直前に読み取った token を `expected_profiles_token` に渡します。競合時は
preferences を変更せず拒否するので、profiles を再読して変更を再評価し、成功後も
読み戻してください。token の対象は保存プールと継承元の先頭候補であり、他の設定、
runtime 状態、ABA 履歴は対象外です。guard を省略した既存呼び出しは互換です。
候補が 2 件以上あると、Monitor は各 Issue を最初の適格な候補
で起動する（rate limit の hold が適格性を決め、保存済みの `prefer_for` は使いません。provider は
使用率の読み値による予測ではなく、起動を拒否した時点でプールから外れる。
詳細な規則は SPEC [#3914](https://github.com/akiojin/gwt/issues/3914) に定義）
ため、1 つの provider が rate limit に入ってもキューは止まりません。
`issue.monitor.status` は provider ごとの最新の使用率の読み値を `provider_usage` に
返し、読み値が無い場合はその理由を返します。レートリミットの初回拒否で provider を
hold し、全候補が hold 中なら最も早い既知の reset 時刻に自動再開します。
reset がすべて不明なら定期再試行せず、`needs_human_fleet` の
`launch_candidates_exhausted` として通知します。GUI にはこのプールの編集欄が
ありません。担当は PM が決め、推奨候補の順は **Agent roster** の並び順で変えます。
各 operation
は省略可能な `project_root` を受け取り、省略時は現在の worktree を対象にします。
Priority の変更と daemon 不在時の設定変更は、実行中 instance の next scan/rebase で
反映されます。

Monitor が自律起動した Codex が作業途中に「Selected model is at capacity」で
ターン終了した場合、gwt は60秒以上待ってから、同じ稼働中 Session に続行指示を
一度だけ送ります。同じ gwt インスタンスの稼働中、自動送信は Session ごとに最大一回です。
回復、手動入力、承認・quota
待ち、Session の置換・精算を検出した場合は送りません。再失敗時も既存の PM 通知を
保持します。手動起動した Session の続行は操作者が行います。

`issue.monitor.tiers.set` に `{"auto":true}` を渡すと、エージェント・モデル・
推論レベルの自動選択を有効にできます。候補プールを設定しなくても、Codex Luna /
Claude Haiku、Codex Sol / Claude Sonnet、Codex Astra / Claude Opus の3段を使えます。
段は0始まりで、エージェントの成果に由来する失敗回数・Issueに保持した下限・SPEC Issueなら1の最大値を使い、
最上段で頭打ちになります。再試行の許可条件と終端処理は従来どおりです。
各段のprovider選択は既存の候補選択規則を使い、候補がなければ次の段へ進みます。
通常の自動起動は、現在のモデルと推論レベルを反映するため新しいセッションを使います。
回答済みhandoffは元のセッションへ配送し、段の履歴は変更しません。
インフラ障害や終了証拠のない終了では段を上げません。ただし、従来の再試行予算と
backoffに使う総試行回数には数えます。

`issue.monitor.tiers.set` の `tiers` にプロファイル配列の配列を渡すと段を変更でき、
省略すると既定に戻ります。`{"auto":false}` で保存済みの手動プールに戻ります。
`issue.monitor.tier.set` の `number` と `tier` でIssueの段の下限を引き上げ、
次回起動にも保持できます。`issue.monitor.tiers` は設定・Issue履歴・最下段での
着地率を返します（着地の観測がなければ `null`）。判定不能な終了の累計も確認できます。
条件付きで `tiers.set` を実行する場合は、`issue.monitor.status` または
`issue.monitor.tiers` の fresh な `saved_config` と `config_token` を読み、
その token を `expected_config_token` として渡します。不一致なら設定ファイル全体を
変更せず拒否するため、status を再読して変更を再判断し、成功後も読み戻して確認します。
token は保存された `launch_auto` と `launch_tiers` を含みます。guard の省略は従来互換を保ち、
null・空白・文字列以外は拒否します。値の比較であり、ABA 履歴は検知しません。
条件付きの `tier.set` にも、同じ fresh な設定 token を `expected_config_token` として渡せます。
保存設定が変わった後の tier 番号の適用を防ぎます。競合時は設定ファイル全体を変更せず拒否するため、
status を再読して変更を再判断し、成功後も読み戻して確認します。guard の検証と省略時の互換性は同じです。
これは保存設定の比較であり、個別 override の履歴や ABA 履歴は検知しません。
既存の段の下限を下げない更新は維持します。
`issue.monitor.status` の各行には `launch_tier` と `landing_tier` に加え、総試行回数の
`attempts`、段に数えなかった `non_agent_attempts`、差分の `tier_input` が表示されます。
着地は、担当Issueとセッションが一致するWorkの `done` 更新成功を指します。
Issueのcloseやcancelだけでは数えません。エージェントによる完了宣言を測るため、
後からPRが失敗すると着地率は楽観的になります。この指標にPRのマージは不要です。

`issue.monitor.status` の `event_history` には、最新100件の Monitor 通知を古い順に保持します。
各項目は `id`、RFC3339形式の `recorded_at`、同時刻の通知順を保つ `sequence`、`issue_number`、通知種別の `level`
（`info`/`warn`/`error`/`done`）、`message` を持ちます。試行ごとの失敗・再試行・人間への確認要求・
マージ・slot解放などの通知は、GUIでの通知消費後や再起動後も読めます。
上限を超えると最古の項目から削除します。`last_error` などの最新エラー表示とは独立した履歴です。

ホストの空き容量も同じ snapshot に含まれます。`issue.monitor.status` の
`disk_space` は worktree と verification coordinator が置かれた volume を列挙し、
空きが 20 GiB または 5% を下回ると `warning` を載せるため、`verify.run` が
`No space left on device` で落ちる前にディスク枯渇が見えます。空き容量の回収は
`worktree.gc_build_artifacts` operation が行います。HEAD が `origin/<base>`
（`base` の既定は `develop`。`origin` に `develop` が無ければリモートの既定ブランチ）にマージ済みで、稼働中プロセスも live な gwt launch も
無い worktree の `target/` ビルドキャッシュを削除します。引数無しの呼び出しは dry run
で、候補とそのサイズ、および除外した worktree とその理由（`active process …` /
`tracked launch …` / `not merged …`）を報告します。削除するには `dry_run: false`
を、未マージの idle worktree も対象にするには `include_unmerged: true` を渡します。
共有の base ブランチ workspace（`develop` / `main`）は、リビルド代償を次に触る人が
負うことになるため既定で除外され、`include_protected_workspaces: true` を明示した
場合のみ対象になります。稼働中の worktree、main worktree、呼び出し元の worktree、
実行中の `gwtd` を置く worktree には、どのフラグを渡しても決して触れません。

worktree 自体を削除するには `worktree.remove_merged` を使います。HEAD が
`origin/<base>` にマージ済みで、未コミット・未追跡の変更が無く、稼働中プロセスも
live な gwt launch も無い `work/*` worktree を、そのローカルブランチごと削除します。
引数無しの呼び出しは dry run で、候補と除外した worktree とその理由を報告します。
削除するには `dry_run: false` を、対象を絞るには `branches: [...]` を渡します。
共有の base ブランチ workspace と上記の保護対象 worktree は決して削除しません。
`git status` に出ず、gwt が見分けられないファイル（無視された `.env` や試験結果など）を
持つ worktree は残し、そのファイル名を示します。エージェントの作業の記録（`tasks/` と
`.gwt/`）は、削除の前に `~/.gwt/projects/<repo-hash>/worktree-archive/` へ写します。

タスクの Issue が閉じたら、gwt が自分でその worktree を削除することもできます。既定では
オフです。`~/.gwt/config.toml` で、端末全体またはプロジェクトごとに有効にします。

```toml
[worktree_cleanup]
mode = "auto" # "off"（既定）、"propose"（知らせるだけ）、"auto"

[worktree_cleanup.projects]
"owner/repository" = "off"
```

対象は、有効にした後に完了したタスクだけです。Issues が動いている必要があり、閉じてから
10 分待って判定します。残す条件は `worktree.remove_merged` と同じです。直近の結果は
`issue.monitor.status` の `worktree_cleanup` に出ます。条件の詳細は
[worktree の片付けの仕様](specs/workspace/worktree-cleanup.md) にあります。

作業の履歴は、前回から増えた分だけを取り込みます。取り込んだ出来事は、元のブランチが
消えても残ります。履歴の全体を毎回畳み直す前の方式に戻すには、`~/.gwt/config.toml` で
設定します。次の取り込みから効き、どちらの方式も、もう一方が保存したものを消しません。

```toml
[work_history]
engine = "full" # "incremental"（既定）または "full"
```

詳細は[作業履歴の取り込みの仕様](specs/workspace/work-history-intake.md)にあります。

低容量時の自動 GC は、マージ済みの idle キャッシュを先に回収します。それでも
`[build_artifact_gc]` の設定閾値を下回る場合は、空き容量を1件ごとに確認しながら
未マージの idle キャッシュを回収します。両段階とも生存プロセスと launch を保護します。
回収量がゼロなら、`issue.monitor.status` の `build_artifact_gc` に
`outcome: no_reclaim`、`warning`、`kept_by_reason` を出し、列挙の成功だけを
回収成功として扱いません。すべてのキャッシュが使用中の場合、GC だけでディスク枯渇を
防げる保証はありません。

Workspace パネルの `Clean Up Ready` 件数も、worktree 単位で同じ考え方を使います。
マージ済みまたは差分の無い Workspace は、未コミットの差分が gwt 自身の書き込み
（`.gwt/` namespace、agent の作業メモ `tasks/todo.md`、materialize された `gwt-*` skill / command、手書きの内容を含まない
`.codex/hooks.json` / `.claude/settings.local.json`）だけであれば cleanup-ready のまま
数えられます。それ以外の未コミット変更があれば、その Workspace は件数から外れます。
`tasks/` 内のほかのファイルもローカルの作業として扱います。ブランチは canonical base と
直接比較するため、リモートの作業ブランチが削除済みでもマージ済み Workspace は整理候補になります。

堆積した worktree を整理するには、`Issues` の `Other` を展開し、Workspace の
`Clean Up` または候補をまとめる `Clean Up Ready` を使います。既存の Issue worktree は
Work を閉じた後も一覧に残り、Work 履歴は閉じたまま、稼働中の owner を持ちません。
削除前に確認画面を表示します。実行すると、
[worktree の片付けの仕様](specs/workspace/worktree-cleanup.md) の条件で 1 件ずつ調べ直し、
コミットが統合先に無いもの（squash マージを含む）や、消すと失うものがある worktree は、
理由を結果に示して残します。`[worktree_cleanup]` を有効にしない限り、worktree 全体の
自動 prune は行いません。稼働中の agent / process や製品ファイルの変更がある
Workspace は整理可能なグループから除外します。

### プロバイダの無料リセット

`provider.reset.proposals` は provider hold を読み、残り待機時間が
`min_reset_wait_secs`（既定: 86400 秒）以上なら Codex の無料リセット枠の確認を
提案します。Claude の上限時は別プロバイダへの切替を提案します。
**Claude の追加利用は課金を伴うため gwt からは実行しない**方針です。

`provider.reset` に `provider: "codex"` と `pane.list` の正確な `window_id` を
指定すると、無料枠を確認した後に OS の確認ダイアログを表示します。
**Redeem free reset** を選ぶと、そのアカウントの無料リセットを1回消費します。
既定は Cancel で、autonomous モードでも確認を省略しません。
JSON の承認フラグや過去の承認は利用できません。独立した Agent タブで動く、直接インストールした
Host Codex と既定プロバイダの window に対応し、Docker・package runner・独自 backend は拒否します。
確認画面には対象窓の起動時に記録した認証ルートと由来（host・profile・caller environment）を
表示し、ヘルパーも同じルートを使用します。証跡のない古い窓は再起動してください。
認証環境を解決できない場合は実行を拒否します。
Windows では対象窓を起動する前に `CODEX_HOME` を明示してください。

成功後はアカウントの利用再開を再確認し、provider hold を自動解除します。
失敗や結果不明の場合は hold を保持します。承認・実行・結果は
`~/.gwt/provider-resets/<request_id>.jsonl` に保存し、operation はそのパスと失敗理由を
返します。リセットと hold 解除の成功後に最終監査の書き込みだけが失敗した場合は、
成功結果を維持し、`audit_warning` を別に返します。クレジット購入や有料追加利用への切替は行いません。
引数の詳細は `gwtd --help provider` を参照してください。

### Autonomous モード

Autonomous モードはループ全体を無人で実行します: 適格 Issue → 自動起動 → 実装 →
独立レビュー → 強い自動ゲート → 自動マージ。次の 2 つで使えます:

1. プロジェクトの **Start** を押す。最初の 1 回は、`Autonomous` もオンになることを
   gwt が知らせ、やめると何も始めません。一度設定したプロジェクトでは、Start は
   この設定を変えません。Project Settings の `Autonomous` トグルで変えられます。
2. 自律処理したい各 Issue を対象に含める。Issue の詳細を開き、Operations の
   Autonomous target で `Include` を選ぶ（`auto-merge` ラベルが付く。ラベルを
   直接付けてもよい）。

さらに、機械検証可能な受け入れ基準（本文の `## Acceptance Criteria`
チェックリスト）があり、ベースブランチの protection ルールが検証可能で、
上限つきの試行回数を使い切っていない Issue だけが適格になります。それ以外は
従来どおり human-gated のまま扱われます。

安全モデルを一行で: マージ判断を実装エージェント自身には決して委ねません —
独立レビューと強い自動ゲートの通過が必須で、失敗は可視の `NeedsHuman` 状態に
エスカレーションし、`Autonomous` トグルは monitor が arm した auto-merge を
能動的に解除する kill switch として機能します。ゲート設計と脅威モデルの全体は
SPEC [#3200](https://github.com/akiojin/gwt/issues/3200) を参照してください。

レビュー通過まで GitHub 自身にマージを止めさせるため、gwt daemon は判定を
`Independent Review` という名前の check として、open な各 PR の head に報告
できます。成功になるのは、その head コミットに対する `PASS` だけです。独立
レビューの対象外の PR には、対象外であることを示す成功を報告します。設定
（macOS、レビューを実行するホストごとに 1 回）:

1. リポジトリ権限 **Checks: Read and write**、Webhook なしの GitHub App を
   作成し、リポジトリにインストールして秘密鍵を発行する。
2. App ID と鍵をログイン Keychain に保存する:
   `security add-generic-password -U -s gwt.review-check -a <App ID> -w "$(base64 -i <key.pem> | tr -d '\n')"`
3. ベースブランチの必須ステータスチェックに `Independent Review` を追加し、
   発行元をその App に固定する。

Keychain の項目が無い場合、daemon は何も発行しません。エージェントの
セッションからこの項目を読むことはできません。

work ブランチが `develop`（`origin` に無ければリモートの既定ブランチ）に merge されると、monitor は delivered な Issue を
自分で決着させます（`Closes #N` は default branch でしか発火しません）。
受け入れ基準がすべてチェック済みで、PM がそのすべてを認定していれば、PR 番号と merge
SHA を含むコメントを投稿して Issue を close します。merge だけでは完了にしません。
精算は Issue ごとに行うので、1 つの PR で複数の Issue を配信しても、close するのは
認定された Issue だけです。チェック済みで未認定の Issue は open のまま
**Awaiting verification** としてキューの外で待ち、PM が `issue.settle` で認定すると close します。

```json
{"schema_version":1,"operation":"issue.settle","params":{"number":42,"criteria":[{"id":"AC-1","met":true,"evidence":"PR #7、必須 CI とレビュー"}]}}
```

close 済みの Issue に `met:false` を渡すと reopen します。`not_planned`、`duplicate`、
受け入れ基準の無い Issue の `issue.close` に認定は要りません。未達の基準が残る場合は
Issue を open のままにします。Autonomous が on の場合、実装残件を新しい session の
queue に戻す旨をコメントします。未達の基準がすべて `(measurement)` または
`[measurement]` で明示されていれば、NeedsHuman に含めず Backlog の
**Awaiting measurement** として実測を待ち、コメントにも `awaiting_measurement` を示します。
測定後に受け入れ基準をチェックすると
close を再評価でき、**Return to queue** で作業を再開することもできます。
リリース、main、別ホストでの確認を待つ場合は、残条件に
`(release-verification)`、`(main-verification)`、`(host-verification)` を
明示します（角括弧も使用可）。Autonomous が on で残条件がこれらと任意の実測条件だけなら、
配信済み Issue は **Awaiting verification** (`awaiting_verification`) となり、
active slot と NeedsHuman に含めず確認を待ちます。確認主体も各条件に記録してください。
リリース公開後や対象ホストが利用可能になったら **Return to queue**、または理由を付けた
`issue.monitor.requeue` で確認を起動できます。タグのない実装条件があれば通常の queue を継続します。
外部確認だけが残る配信の精算後、残条件すべての確認主体を
`issue.monitor.verification.declare` で登録できます。

```json
{"schema_version":1,"operation":"issue.monitor.verification.declare","params":{"number":42,"criteria":[{"id":"AC-2","verifier":"PM on release host"}]}}
```

`issue.monitor.status` の `verification_declaration` に元の条件本文、確認主体、
宣言日時が残ります。各未達 AC を一度ずつ指定してください。未配信・未精算、実装残件を
含む条件、空の確認主体は拒否します。この宣言で Autonomous mode は変更しません。
Autonomous が off の場合は `merge 済み・未達 AC あり` とコメントして
従来どおり `NeedsHuman` にします。`gwt-spec` Issue は
全 Phase の tasks が完了したときだけ close します。残りの基準を別 Issue に
委譲しても、未チェックの項目があれば close しません。auto-close は既定で
`Autonomous` トグルに連動し、`issue.monitor.config.set` の
`auto_close_merged_issues=true|false` で上書きできます（off のときは
`merge 済み・close 待ち` コメントの記録のみ）。人間が reopen した Issue を同じ
merge で再度 close することはありません。

完了として close 済みでも未チェックの受け入れ基準が残る Issue は、
この checkout で `node scripts/audit-closed-acceptance.mjs OWNER/REPOSITORY` を
実行すると列挙できます。読み取り専用の監査が `gh` で閉じた Issue の全ページを
取得し、Issue 番号・URL・未チェック基準の JSON 一覧を出力します。PR と
「対応しない」として閉じた Issue は除外します。コメント保存の SPEC は参照先の
`spec` コメント（分割 section を含む）を読み、読めない section は黙って飛ばさず
エラーとして報告します。

無人運転中のライフサイクルイベント（マージ完了・再試行予約・ゲート通過・
NeedsHuman エスカレーション）はトーストとして表示され、永続的なスクロール可能
通知スタックに蓄積されるため、離席中のイベントも失われません。

Agent の状態通知は **停止**・**エラー**・**人間の対応待ち**を伝えます。
Idle を Work 完了とは扱いません。runtime のデスクトップ通知は、同じ runtime 世代で
連続した Running をサーバーが5分以上観測した場合に限ります。全ブラウザタブを
閉じても計測を続け、別状態への遷移や runtime 世代の変更でリセットします。Monitor の NeedsHuman は窓のない
Issue も既存の通知ストリームで即時に伝え、inbox snapshot から二重に通知しません。
Session Interrupted は再開候補の過去 snapshot としてしか公開されていないため対象外です。

ネイティブ権限の adapter は macOS の認可設定、Windows の通知設定、Linux の
認可照会不可を区別します。不明・未設定・拒否・照会失敗では配送を許可せず、権限を
自動要求しません。Linux の GetCapabilities はサーバー機能であり、ユーザーの許可では
ありません。同じ Project に表示中かつフォーカス中のタブがあればデスクトップ配送を
抑止し、それ以外では許可済みタブのうち最後に注視情報を受信した1つへ配送します。
Project の接続タブが0個の場合、最後に報告されたブラウザの許可と GWT 自身の現在の
OS 許可があればネイティブ配送できます。未設定・拒否の報告は保持した許可を取り消し、
Project の明示終了や GWT 再起動では許可を破棄します。クリックは受信タブへフォーカスするか、
安定した Project URL を開きます。配送失敗時は別経路へ再送せず、未読・title・favicon・
トレイ更新は継続します。macOS には許可済みの署名済み GWT.app、Windows には MSI が
登録する AUMID 付きショートカットが必要です（portable ZIP は登録しません）。Linux は
認可照会ができないためネイティブ配送を抑止します。debug binary では判定とブラウザ挙動を
検証でき、署名済み macOS／インストール済み Windows の配送・クリック操作は別途実機検証が必要です。

調整可能な上限（試行回数・stuck/idle タイムアウト・再試行バックオフ・レビュー
モデル）はプロジェクト単位で永続化されます。human-gated の基礎は SPEC
[#3165](https://github.com/akiojin/gwt/issues/3165) を参照してください。

## PM エージェント

各プロジェクトには常駐の **PM エージェント**ペインが 1 つ起動します。これが
ユーザーの唯一の対話窓口です。自然言語で要望を伝えると、PM が Issue への分解・
登録・design-required Issue の計画策定・意味的な実行順序の決定・Issues
への起動指示までを行います。進捗の報告と `NeedsHuman` エスカレーションの提示も
同じ会話の中で行われます。

PM が要望の調査などを委譲する補助エージェントは、イベント購読を委譲する場合も含めて
同時 1 件までです。追加の委譲は完了後に行い、次の購読よりも受付済みの要望を優先します。
その間も PM は対話と状態スナップショットの確認を続け、harness 側の上限にも従います。
harness の空き枠が不明な場合は、自身の補助枠が空いているときに限り起動を 1 回試し、
拒否された作業は連続再試行せず保留します。

計画中の Issue をプロジェクト目標、または明示的な maintenance / compliance
区分へ紐付けるよう PM に依頼できます。`pm.plan.status` は保存済み計画の revision と、
未紐付け・不正な紐付け、Now/Next/Later、マイルストーン情報の不足を示す `policy`
診断を返します。Monitor の観測には取得元とスキャン時刻が付き、取得不能・不完全な
観測から全件の確認済みとは判断しません。記入済みの health / confidence も、裏付け
証拠が接続されるまでは検証済みとして扱いません。

登録済み PM は `pm.request_tasks.read` で保存済みの依頼追跡状態を参照できます。
`selector` の省略時は件数を返し、`{"selector":{"kind":"pending"}}` は未分類の
source ID、`{"selector":{"kind":"tasks","limit":50}}` は完了・取消を含む全 Task ID
を返します。ページは ID のみを原 ID の辞書順で返し、件数は 1〜100（既定 50）です。
`next_after` が null でなければ、その値を `after`、返却 revision を
`expected_revision` に指定して続きを取得します。revision が競合したら `after`
なしで読み直してください。ストアの読取不能はエラー、未初期化は `absent` です。
原文・Task 詳細・操作履歴は `source` / `task` / `receipt` selector に対応する
`id` / `operation_id` を指定して 1 件ずつ取得します。対象 project の登録済み PM
だけが使用でき、Issue・Monitor・CI・承認の権限は付与しません。

生成される PM skill は、起動時・新しい人間の入力時・各 resident cycle に保存済みの
依頼を照合します。概要の revision に両 ID 一覧を固定し、必要な詳細を読み、現在の
完了条件・再評価世代・revision を確認して、根拠のある追跡変更だけを
`pm.request_tasks.apply` へ送ります。未初期化・読取不能・途中までの取得は degraded
として保持し、依頼が残っていない根拠にはしません。一時復旧や Monitor の空キューで
元の依頼を完了扱いにしません。この手順の対象は保存済みの追跡と選択した native 入力の
受付です。すべての依頼の自動受付、Issue の起動、配信ゲートの変更は行いません。

一時復旧後は未完了のタスクに戻り、元の目的と関連 Issue の最新の進捗を照合します。
次の作業や状態が変わったら、`pm.request_tasks.apply` の `progress` に元の `task_id`、
現在の `status`、具体的な `next_action` を指定します。たとえばサービスが復旧しても
根本修正のテスト結果を待っている場合は、`status` を `waiting` にし、`wait_reason` に
待っているテスト名、`next_action` に結果が出た後の確認事項を記録します。
進捗を更新しても再評価待ちは解除されません。

登録済み PM は `search` に `scopes: ["memory"]` と依頼の目的に関する検索語を指定して、
過去の依頼を探せます。`stale_scopes` に `memory` が含まれる場合は更新後に再検索します。
検索結果は条件に合う履歴に限られます。見つからない依頼や読めない依頼は未確認のまま残します。
各結果の `target.user_instruction` で元の目的を読み、関連 Issue で完了の根拠を確認します。
その `id` を使い、`pm.request_tasks.read` に `selector: {kind: "source", id: "<id>"}`
を指定して、出所が登録済みか調べます。

登録済み PM は `pm.request_tasks.apply` の `import_history` で過去の依頼を 1 件ずつ
取り込めます。`root` に元の目的・goal ID・Issue 番号を保持した Task 案を、
`source` に元の `id`、`project_key`、`original`（伏字は維持し、本文欠損時は null）、
`status`（`incomplete`、`unknown`、`completed`）、`completion_evidence` の一覧を
指定します。空白以外の根拠がある完了済み依頼だけを除外し、残りは未完了で登録します。
source の詳細で未検証の出所（`unverified_history`）と本文欠損（`body_missing`）を
確認できます。履歴は承認や実行権限の根拠にはなりません。

取込結果を受信できなかった場合は、`pm.request_tasks.read` に
`selector: {kind: "receipt", operation_id: "<元の操作 ID>"}` を指定し、出所も再確認します。
操作記録が見つからないだけでは失敗と判断できません。再試行が必要な場合は、
出所の ID と内容を保ち、最新の revision と新しい操作 ID で再送します。
同じ出所を再送しても Task は増えません。同じ ID で出所の内容を変えると拒否されます。

project に紐づくブラウザ protocol の `load_pm_request_task` は、1 件の `task_id` と
任意の `receipt_operation_id` を読み取ります。`reopen_pm_request_task` は
`request` 内の `operation_id`・`expected_revision`・`reason`・`task_id` で Task を
未完了＋再評価待ちへ戻します。応答は `pm_request_task` で要求の `request_id` を返し、
変更者はサーバーがブラウザ接続から確定します。PM 停止中も保存済みの Task を扱えます。
`cancel_pm_request_task` は同じ `request` 項目で依頼を取り消し、完了とは別の取消状態と
ユーザーの監査記録を保存します。対象と祖先の過去の完了根拠は無効になります。
`update_pm_request_task` は、`request` 内の `operation_id`・`expected_revision`・
`reason`・`task: TaskDraft` で保存済みの依頼内容を訂正します。対象 ID は `task.id`
だけで、変更者はサーバーがブラウザ接続から確定します。Update は適用後に読み取った
現在の Task と revision に、元の適用 revision の receipt を添えて返します。内容を
変えない更新も有効で、Task 差分が空の receipt を保存します。
`complete_pm_request_task` は `request` 内の `operation_id`・`expected_revision`・
`reason`・`task_id`・`condition_revision`・`review_generation`・空でない `evidence`
で完了を記録します。変更者はブラウザ接続から確定し、既存 Task の規則に従って、
古い確認・PM の再評価待ち・未完了の子がある場合は拒否します。同じ完了内容を別の
operation で確認することも有効で、Task 差分が空の receipt を保存する場合があります。
同じ Update や Complete を再実行しても元の receipt は変わらず、現在の Task は
後続の変更や再開を反映する場合があります。
生 ID を使う Reopen と Cancel は引き続き receipt の適用時点の Task 状態を返します。
Reopen・Cancel・Complete は、選択 Task の projection から得た `task_key` をトップレベルに
指定し、`request.task_id` を空にする方法でも呼び出せます。空・不明・混在した selector
は拒否します。この方法では現在の保存済み Task と revision に元の receipt を添えて
返すため、再実行時に古い receipt の Task 状態を現在状態として扱いません。再開時の
ユーザー監査・CAS・未完了＋再評価待ちの規則は同じです。完了した Task は、選択した
詳細画面からも再開できます。
応答を失ったら、現在の Task と元の receipt を読み直してください。新しい接続は別の
actor になるため、旧 operation の再実行は競合になります。現在の Task と receipt 内の
過去状態は、それぞれの revision を保持します。欠測・読取不能は診断と回復用の参照を
返します。receipt の参照は記録済みの結果の観測であり、新たな永続書込の成功確認では
ありません。

Home で **Tasks** を開き、**Project** で対象を選びます。各 Task のチェックボックスは
完了状態の表示専用です。常設方針は **Standing instructions** にチェックボックスなしで
表示され、Task を完了しても引き続き有効です。

変更する際は **View task details** を押し、**Reason** に理由を入力します。

- 編集用のデータがすべて揃っている場合は、タイトル・目的・完了条件を修正し、
  **Save correction** で保存できます。
- 完了にするには **Evidence** に根拠を入力し、**Mark complete** を押します。
  PM の再評価が必要な場合は、再評価が済んでから **Reload details** で詳細を読み直します。
- **Reopen task** で完了した Task を再開すると、PM の再評価待ちに戻ります。
  PM は現在の完了条件を確認し、次の行動を記録します。
  再び完了にするには、この Task の過去のどの評価世代でも使っていない、
  新しい確認結果への参照を少なくとも 1 件含めてください。
  以前の参照の前後に空白を足しても同じ参照として扱います。
  `stale_review` が表示されたら詳細を読み直し、現在の完了条件を確認してください。
  結果を確認できるまでは未完了のままにします。
- **Cancel task** で追跡を取り消しても、Agent は停止せず、Issue や PR も変わりません。

選択した native 入力を受け付けるには、登録済み PM が `pm.request_tasks.read` の
`selector:{kind:"native_turns"}` を読みます。現在の `provider`・`conversation_id` と、
対象 turn の ID・`prompt_sha256`・サーバー計算の `source_id` を原文なしで返します。
`window_only:true` と `detail`
が示すのは件数・容量を制限した会話の範囲であり、履歴全件や永続 cursor ではありません。
`selector:{kind:"native_turn",provider:"<provider>",conversation_id:"<conversation>",id:"<id>"}`
で原文と同じ `source_id` を 1 件取得します。
両 native selector は Task 追跡の読取不能とは独立して
利用できます。まず `selector:{kind:"source",id:"<source_id>"}` で既保存の source と
pending 状態を読み、native identity と本文 hash を照合してから、再受付せず分類や
既存 Task を確認します。ID 自体は保存済みの証明でも権限でもありません。
`missing_source` だけが返却 revision 時点での未保存を示します。読取不能・別 project・
権限拒否は未受付とみなさず degraded として保持します。
未保存の turn を未分類の pending source として保存するには、
`pm.request_tasks.capture` に `operation_id`・現在の `expected_revision`・`reason` と、
`provider`・`conversation_id`・`id`・`prompt_sha256` を指定します。原文・source・actor は
サーバーが確定し、caller による原文・source・actor・authority の指定は拒否します。
resume/replay でも native source identity を保ち、同文で native ID が異なれば
区別します。native データの取得不能、ID の欠落・未到着、選択範囲や digest の変更時は
capture せず degraded として保持します。読取不能の Task ストアを初期化し直したり、
Task を作成したり、指示権限・実行権限を付与したりする操作ではありません。
PM は pending source を読んでから既存の `decompose` / `classify_non_task` を使い、
質問を実行 Task にしません。

Request Task は、自分の複数のマシンで共有できます。既定は無効です。空の非公開
リポジトリ（自分だけが読める git リモートなら何でも可）を用意し、すべてのマシンの
`~/.gwt/config.toml` に同じアドレスを書きます。

```toml
[task_sharing]
remote = "https://github.com/<you>/<private-repository>.git"
```

各マシンは、Request Task の題名、目的、完了条件、状態、担当、Issue 番号を、変わった時だけ
1 分に 1 回まで送ります。元の発言と変更の履歴はマシンの外へ出ません。GitHub のリポジトリは、
非公開であると GitHub で確認できる間だけ使います。PM は `selector:{kind:"shared"}` で
ほかのマシンの Task を読み、`pm.request_tasks.request_change` で変更を頼みます。Task を持つ
マシンが 1 回だけ適用し、読んだ後に変わっていた時は断ります。
`pm.request_tasks.sync` はすぐに共有します。

たとえば「今後は日本語で回答し、このガイドを翻訳して」という依頼には、継続方針と
完了条件のある作業が含まれます。PM は原文の記録が `standing` でも、ガイドの翻訳を
`decompose` で Task にします。今後の回答言語は常設指示の規則に従って扱い、
両者を区別した理由を `pm.request_tasks.apply` の `reason` に残します。
`classify_non_task` は原文に作業が含まれない場合に限って使います。
翻訳を完了しても回答言語の方針は引き続き有効です。

登録済み PM への入力は、最新の Q&A receipt を置き換える前に保存されます。同じ本文の
再入力や質問も保持しますが、未認証の入力候補であり、人間の source・Task・指示権限
とは区別されます。reporting 診断には現在の候補 ID を表示します。後続入力や PM の
交代で以前の候補を消さず、保存に失敗した場合はエラーを返します。
登録済み PM は `pm.request_tasks.read` の `selector:{kind:"candidates",limit:50}` で、
保存済みの全 PM session の候補を発見できます。ページは昇順 ID、`inventory_sha256`、
`next_after` だけを返します。続きはその `after` と `expected_inventory_sha256` を指定し、
ID 集合が変わって `conflict` になったら先頭から再取得します。各 cycle も先頭から
照合して新しい観測を発見します。token は観測した ID 集合を表し、同時 snapshot や
認証の証明ではありません。`selector:{kind:"candidate",id:"<session digest>/<observation UUID>"}`
で原文・未認証の観測 identity・本文 hash を 1 件取得します。保存先未作成・読取不能・
候補欠落は区別されます。既 PM 権限確認を維持し、Task 追跡が読めない場合も取得でき、
候補の消費や保存状態の変更は行いません。取得した原文は引き続き信頼できない入力です。
候補と native identity の照合・自動 Task 受付は別の作業として残ります。capture の
native identity を候補本文や一致する hash から推測してはいけません。

生成される PM skill は、起動時・新しい人間の入力時・各 resident cycle に、Task 追跡が
読めない場合も候補を発見します。必要な原文だけを取得し、発見・回収が未完なら degraded
として保持します。候補本文や一致する hash から、人間の指示権限や Task 変更の権限を
作ることはありません。

候補の通常取得は、PM native 会話 record と同じ 4 MiB の serialized JSON
（エスケープを含む）までです。超過時は `candidate_too_large` と `limit_bytes`、
回収用 selector を返します。
`selector:{kind:"candidate_chunk",id:"<session digest>/<observation UUID>",offset:0}`
は raw JSON bytes を最大 48 KiB ずつ `bytes_base64` で返します。`next_offset` が
null になるまで続けます。観測したファイル長を超える offset は `invalid_request`
と先頭からの再取得 selector を返します。状態は `unverified_raw` です。全 bytes を
再構成し、schema・identity・本文 hash を検証してから利用してください。
`observed_total_bytes` は長さの観測であり snapshot ではありません。回収中に
保存ファイルが変わったら先頭から再取得します。既登録 PM 権限確認を維持し、
保存原文の変更や Task の作成は行いません。

`policy.dependency_observations` は供給された Monitor inbox の全行を、同じ Issue の
重複も含めて保持し、状態と正本の blocker・cycle・bundle 参照を返します。
型付き診断がなければ null とし、`dependency_status` を不足情報として示します。
Monitor は宣言がない場合に診断を省略し、解消済み・不明の blocker も省略するため、
診断の欠落や空データから依存関係なし・起動可能とは判断できません。利用可能な観測が
なければ null、供給された inbox が空なら [] です。取得元・スキャン時刻・観測範囲を
併せて確認してください。この部分観測はプロジェクト全体の最新グラフ、bundle の充足、
優先順位・マイルストーン health・起動許可を証明しません。
`policy.dependency_impacts` は、供給された正本の blocker 辺だけを逆引きします。
各行の `issue_number` が blocker、`dependent_issues` が直接依存する Issue の一覧で、
両階層とも Issue 番号の昇順・重複なしです。元の観測は行順・重複を保持します。
同じ Issue に矛盾した状態の行があっても全供給行を使い、状態を再判定しません。
推移的な依存・cycle フラグ・bundle 参照から辺を追加しません。Monitor 不在は null、
供給された辺がなければ [] です。degraded・中断 snapshot でも事実を保持するため、
Monitor の取得元・スキャン時刻・観測範囲の制約を併せて確認してください。
この部分的な逆引きから影響なし・現在の阻害・重要度・推移的な遅延・critical path は
判断できず、優先順位・起動可能性・起動の変更を許可しません。
`policy.dependency_cycles` は Monitor が `cycle: true` と報告した Issue を示します。
`policy.blocked_owners` は依存の詳細が欠けていても、状態が `blocked_by_dependency` の
Issue を示します。各一覧には、該当する行が 1 件でもあれば Issue 番号を昇順で 1 回だけ
載せます。同じ Issue が両方に載ることもあります。Monitor 不在は `null`、該当行なしは
`[]` です。縮退時やスキャン中断時も観測結果を残します。どちらの一覧も起動可否の
判定や起動許可には使えません。
`policy.critical_path` は観測した依存元から依存先への経路のうち、辺数が最も多いものを示します。
同じ長さなら Issue 番号を先頭から数値で比較し、最小の列を選びます。
循環の報告がある場合や、辺を併合して循環ができる場合は経路を `null` とします。
`policy.delay_impacts` は依存待ちの Issue ごとに、直接・間接にその Issue に依存する後続を示します。
自身は含めず、後続が見つからない行は省きます。両項目とも Monitor 不在時は `null`、
該当なしは `[]` です。所要時間や遅延時間の予測には使えません。
各 Goal と milestone の `delay_impacts` は全体の遅延影響から既存の所属 Issue の到達先だけを
抽出します。外部の依存待ち起点を保持し、中間 Issue を経由しますが、中間 Issue 自体は
所属している場合のみ後続一覧に載せます。Monitor 不在は `null`、該当なしは `[]` です。
`policy.dependency_reachability` は、供給辺を併合して直接・間接の到達先を
番号順・重複なしで示します。循環や自己参照でも停止し、根自身を除外します。
cycle・bundle 宣言だけから辺は作りません。Goal・milestone・ロードマップの各診断も
同じ項目を持ち、外部 blocker・中間 Issue を含む全体を探索した後、既存の所属条件で
到達先だけを絞り、空の行を除きます。Monitor 不在は空所属でも null、到達先なしは []
です。元の観測・直接依存の逆引き・degraded/aborted の事実と provenance は保持します。
これは部分観測を併合した構造上の到達可能性であり、完全なグラフや依存が同時に有効
だったことを保証しません。現在の閉塞・遅延・critical path・priority・health・readiness・
起動許可の根拠にはなりません。

各 milestone の `dependency_observations` は、直接参照した Issue と、一意な非空
milestone ID で解決した roadmap 所属 Issue の行を抽出します。供給順・重複・依存情報の
欠測を保持し、Monitor 不在は null、一致行がなければ [] です。`unobserved_issues` と
Monitor の coverage 制約も確認してください。この所属照合は推移的な遅延・critical path・
milestone health を証明しません。
各 milestone の `dependency_impacts` は、全体の直接逆引きから同じ所属 Issue の
dependent だけを抽出します。外部 blocker は残し、他の dependent と空の blocker 行は
除きます。番号順・重複排除・直接辺の範囲を維持し、重複・空の milestone ID では
直接参照だけを使います。Monitor 不在は null、所属 Issue の供給辺がなければ [] です。
degraded・中断 snapshot でも取得元・観測範囲の制約と共に事実を保持し、遅延や
milestone health の判定には使えません。
各 Goal の `dependency_observations` は、一意な非空 Goal ID への完全一致で解決した
既存 roadmap 所属 Issue の行を抽出します。不正なリンクも参照の事実として扱い、
milestone のみ・category のみ・他 Goal の参照から所属を広げません。供給順・重複・
依存情報の欠測を保持し、Monitor 不在は null、一致行がなければ [] です。
`unobserved_issues` と Monitor の取得元・観測範囲も確認してください。この観測は
Goal や指標の達成・critical path・起動可能性を証明せず、優先順位や起動の変更を
許可しません。
各 Goal の `dependency_impacts` は、全体の直接逆引きから同じ roadmap 所属の
dependent だけを抽出します。外部 blocker・番号順・重複排除・直接辺を保持し、所属外の
dependent と空の blocker 行は除きます。重複・空の Goal ID は所属を解決しません。
Monitor 不在は null、所属 Issue の供給辺がなければ [] です。degraded・中断 snapshot の
事実は Monitor の取得元・観測範囲の制約と共に保持します。Goal や指標の達成・推移的遅延・
critical path を証明せず、優先順位・起動可能性・起動の変更を許可しません。
各ロードマップ項目の `dependency_observations` は、その行に直接保存された Issue の
診断だけを選び、供給された行順・重複・依存情報の欠落を保持します。空・重複 ID や
不正な紐付けも行ごとの所属を維持し、Goal・milestone・他の行から所属を広げません。
Monitor がなければ空所属でも null、供給された snapshot に一致する行がなければ [] です。
`unobserved_issues` と Monitor の取得元・スキャン時刻・対象範囲の制限を併せて確認します。
この照合だけで完全なグラフ・critical path・起動可能性・優先順位・health は判断しません。
各ロードマップ項目の `dependency_impacts` は、全体の直接逆引きからその行に直接所属する
dependent だけを選びます。外部・共有 blocker は残し、番号順・重複なしの直接 dependent を
返し、所属外 dependent と空の blocker 行を除きます。重複・空 ID や不正な紐付けも行ごとの
所属を維持し、Goal・milestone・他の行から所属を広げません。Monitor がなければ空所属でも
null、供給された所属 blocker 辺がなければ [] です。degraded・aborted の事実は Monitor の
取得元と制限を保持します。この逆引きだけで完全なグラフ・推移的な遅延・critical path・
health を証明せず、優先順位・起動可能性・起動の変更を許可しません。
`policy.roadmap_items` の各行は、その項目に直接保存された `issues` を順序・重複を
保持して返します。`observed_issue_states` と `unobserved_issues` は Issue 番号の
昇順・重複なしで、typed state は供給された inbox 順のまま重複を除きます。
空・重複 ID や不正な紐付けも行を分けて保持し、Goal・Milestone・他の行から所属を
広げません。queue/active 所属だけでは inbox 状態を推定しません。Monitor がなければ
直接所属の全 Issue を未観測とし、degraded 観測では取得元を保持します。空所属の状態・
未観測配列は空配列です。この観測だけで health・完了・優先順位・起動許可を判断しません。
マイルストーンの `target_date_observation` は、厳密な `YYYY-MM-DD` の目標日と、
記録済みスキャンの UTC 暦日を比較します。`days_past_target_at_scan` は目標日の当日・
以前なら 0、日付が欠落・不正なら不足情報名とともに不明を返し、現在時計を使いません。
取得元とスキャンの古さも併せて確認してください。目標日からの経過だけでは、未完了の遅延・
health・完了を証明しません。
`policy.review_dates` は保存されたリスク、次に意思決定を、保存順・ID・記入済みの
レビュー日を保持して返します。`days_past_review_at_scan` は厳密な `YYYY-MM-DD` と
スキャンの UTC 暦日を比較し、レビュー日の当日・以前なら 0 を返します。日付が欠落・
不正なら不足情報名とともに不明になります。現在時計を使わず、取得元・スキャンの古さ・
観測範囲の制約も引き継ぎます。レビュー日からの経過は、レビュー実施状況の証明や
操作の許可にはなりません。
`policy.risks` は保存順のリスク ID と、空または空白のみの `id`・`severity`・
`probability`・`impact`・`owner` を示す `missing_inputs` を返します。
非空 ID の完全一致重複には `unique_risk_id` を追加し、大文字小文字と前後の空白は
ID の区別に保持します。入力済みの値の意味は評価せず、assumptions は任意です。
この診断は Monitor の取得を必要とせず、既存のレビュー日観測を維持します。
情報が揃っていても、リスク評価の妥当性や操作の許可を示しません。
`policy.decisions` は保存順の意思決定 ID と、空または空白のみの `id`・`rationale`・
`owner` を示す `missing_inputs` を返します。`options` に空白以外の候補が一つも
なければ `options` を示します。非空 ID の完全一致重複には `unique_decision_id` を追加し、
大文字小文字と前後の空白は ID の区別に保持します。入力済みの値の意味は評価せず、
assumptions と `source_revision` は任意、レビュー日は既存の `policy.review_dates` に任せます。
この診断は Monitor の取得を必要としません。情報が揃っていても、判断の品質・承認・
操作の許可を示しません。
`policy.forecasts` は保存済み予測を保存順で返し、ID・`source_revision`・`sample_size`・
`reported_estimate`・`reported_confidence`・`reported_missing_inputs` を保持します。
`revisions_since_source` は `planning_revision` との非負差分で、未来の参照値なら null です。
参照 revision の 0 は有効です。`missing_inputs` は常に `forecast_evidence` を含み、続いて
空白 ID の `id` または非空 ID の完全一致重複の `unique_forecast_id`、標本数 0 の
`sample_history`、未来参照の `source_revision_ahead_of_planning` をこの順で示します。
非空 ID の大小文字・前後空白は区別し、記入済み不足情報は原文のまま保持します。
診断の `confidence` は `unknown` のままです。正の標本数・同値 revision・記入済み信頼度は、
検証済み履歴・予測品質・承認・操作許可を証明しません。小標本の閾値や予測値を推測しません。
Monitor の取得には依存せず、保存予測がなければ `[]` を返します。
`policy.decision_revisions` は全保存意思決定の ID と `source_revision` を保存順で返します。
`revisions_since_source` は現在の `planning_revision` との差分で、0を含む非負の数値です。
参照 revision が未設定なら差分は null、`missing_inputs` は `source_revision`、
現在計画より先なら差分は null、`source_revision_ahead_of_planning` を返します。
Monitor の取得を必要とせず、`source_revision` の設定も任意のままです。
revision の差は判断の入力変更・鮮度・品質・承認・操作許可を証明しません。
`policy.recurring_runs` は保存済みの定期作業を、保存順・ID・記入済み `next_run` を
保持して返します。`due_at_scan` は時差・秒未満の精度を含む RFC3339 の絶対時刻を比較し、
スキャンが `next_run` と同時刻以降なら true、前なら false を返します。時刻が欠落・
不正、または小数秒が9桁を超える場合は、`next_run` / `monitor_scan_time` の不足情報名とともに不明になります。
記録されたスキャンだけを使い、取得元・古さ・観測範囲の制約を保持します。
現在時計や cadence の解釈は使いません。時刻の到来は未実行の証明や、
スケジュール・Issue 作成・起動の許可にはなりません。
各行の `configuration_missing_inputs` は、空または空白のみの `id`・`cadence`・`owner`・
`miss_policy`・`idempotency_key` を時刻診断とは別に示します。非空の ID や設定キーが重複する場合は、
一致する全行に `unique_recurring_id`・`unique_idempotency_key` を示します。比較は保存文字列の
完全一致で、空白の除去は不足判定だけに使います。Monitor の有無には依存せず、cadence の解釈・
owner の解決・policy の意味検証は行いません。空配列でも実行許可や重複防止の保証にはなりません。
各 Issue の trace は、未紐付けや maintenance の項目も `observed_inbox_states` を示し、
claim 競合・保留・失敗の説明に使えます。状態は観測順で重複を除き、inbox の行が無ければ、
queued / active でも空配列を返します。この観測で目標との整合判定を変えたり、
優先順位・実行可能性・health・完了を判断したりはしません。
容量観測では、実装・レビュー・claim 待ち・人間待ちの Issue を区別します。
slot の使用数と上限は Monitor の報告値を保持し、Issue 件数から再計算しません。
統合した Issue 一覧はキュー待ちだけの作業を除く下限集合で、全工程の WIP ではありません。
取得不能な観測は不明のまま扱い、verification と全工程 WIP の不足も示します。
この診断の読み取りで起動判断や WIP 上限の強制は行いません。
`policy.monitor.scan_aborted` は供給されたスキャン結果を保持し、Monitor 不在なら null です。
中断したスキャンは古い観測を保持したまま時刻を進める場合があります。
その場合は `successful_monitor_scan` の不足を示し、保存 WIP・queue age の比較を
`unknown` にします。観測された事実と時刻の計算結果は保持します。
保存済み WIP policy は保存順に独立して、重複を除いた観測 Issue 件数と照合します。
`observed_exceeded` は、このスナップショットの件数が保存上限より厳密に大きいことだけを
示し、一意かつ空でない policy ID、設定済み上限、daemon の完全な観測範囲と有効なスキャン時刻を
必要とします。スキャン時刻の小数秒が9桁を超える場合は `monitor_scan_time` の不足を示し、
`unknown` とします。等値・下回る場合や情報不足・degraded では `unknown` とし、上限内 PASS は
返しません。Monitor 不在なら件数は null、policy 不在なら空リストです。全工程 WIP・現在の
超過・操作権限を証明せず、policy の選択や合成も行いません。verification と全 WIP の不足は残ります。
`policy.capacity.terminal_queue` は、urgent 順序付けとラベル除外後のホスト別 queue を、
供給された順序・Issue の重複・元の `queued_at` を保持して返します。
`age_seconds_at_scan` は queue に所属してから Monitor のスキャン時点までの秒数です。
RFC3339 の時差を反映し、秒未満を切り捨てます。時刻の欠測・不正・未来は null と不足情報名で
示し、小数秒が9桁を超える場合は黙って丸めず不明にします。Monitor または queue view が
なければ null、供給された view に行がなければ [] です。取得元・スキャン時刻・観測範囲も
併せて確認してください。古い・degraded な snapshot は当時の観測であり、[] はプロジェクト
全体の queue が空である証明ではありません。旧 payload の queue リスト省略も [] となるため、
ホスト内の空 queue も証明しません。所属滞留時間は実行待ち時間、SLA 違反、starvation、
優先順位、preemption や起動許可の判定には使いません。
各行の `age_limits` は、全保存 policy の `starvation_after_seconds` と所属滞留秒を
保存順に照合し、ID・version・設定閾値を保持します。`observed_age_threshold_reached` は
滞留秒が閾値以上（同値・0を含む）であることを示し、一意かつ空でない policy ID、設定済み閾値、
有効な滞留秒と daemon の完全な観測範囲を必要とします。それ以外は `unknown` とし、欠測・
不正・曖昧・degraded な入力を不足情報名で示します。閾値内 PASS は返さず、policy がなければ
`[]` です。方針の選択や合成は行いません。これは記録されたスキャン時点のホスト内所属時間の
比較であり、全工程の starvation・SLA や、優先順位変更・起動・preemption の許可ではありません。
取得元とスキャンの古さも併せて確認してください。
idle window の観測は、Monitor の window 順序、重複・不明の Issue、idle 分類、binding と
pane の事実を保持します。idle 開始から指定のスキャン時点までの経過秒を、時差を反映し、
現在時計を使わずに返します。時刻が欠落・不正・未来なら期間は不明とし、不足情報名も示します。
Monitor 不在なら null、観測済み idle window がなければ空リストです。取得元とスキャンの古さも
併せて確認してください。キュー滞留時間・SLA・活動状態・解放の許可を証明せず、分類・slot・
claim・起動も変更しません。
活動観測は、Launching / Launched の Issue の最終活動から Monitor のスキャン時点までの
経過秒を示します。与えられた時刻だけを使い、現在時刻は参照しません。時刻が欠ける・不正・
スキャンより未来の場合は経過時間を不明とし、Monitor の取得不能は観測済みの空配列と区別して
null を返します。取得元とスキャンの古さも併せて確認してください。この値でキュー待ち時間・
SLA 違反・活動状態を判定したり、操作を起動したりはしません。
claim 競合の観測は、別の claim に保留される Issue と、スキャン時点で期限まで残る秒数を
示します。期限経過は 0 秒、時刻の欠落・不正は不明として扱います。スナップショットに
開始時刻がないため、ブロックの継続時間も不明のままです。スキャンの取得元を保持し、
この観測で claim の解除を証明したり、requeue・起動・preemption を許可したりはしません。
待機宣言の観測は、宣言を持つ Launching / Launched の Issue について、スキャン時点の
経過秒と期限までの残秒を示します。期限経過に見えても Monitor の `in_force` 値を保持し、
保護状態を再計算しません。時刻の欠落・不正は該当する期間を不明とし、スキャン後の開始から
経過時間を求めたり、開始前の期限から残時間を求めたりはしません。Monitor が取得できなければ
null、該当行がなければ空リストです。スキャンの取得元を保持し、理由や再開条件の自由文を省きます。
キュー滞留時間・SLA・活動状態・全 WIP の判定や、待機・スロットの変更は行いません。
再試行期限の観測は、`retry_not_before` を持つ inbox 行を、Issue の重複と状態も含めて保持し、
スキャン時点の残秒を示します。タイムゾーンの差を反映し、端数秒は切り捨て、期限経過は 0 秒です。
時刻の欠落・不正や `unknown` は残秒を不明とします。開始時刻がないため保留の継続時間も不明です。
Monitor が取得できなければ null、該当行がなければ空リストを返します。取得元を保持し、不正な
時刻文字列と理由の自由文を省きます。この観測で保留が有効であることや起動・解除の許可を証明せず、
再試行ゲート・待機・スロット・優先順も変更しません。
マイルストーン診断では、明示的な所属 Issue と、一意かつ空でないマイルストーン ID を
参照するロードマップ項目の Issue について、Monitor inbox の観測状態と未観測番号も示します。
これは参照の事実であり、目標との整合を証明するものではありません。保留・失敗・claim 競合を
状態から確認できますが、観測の欠落や Merged / Released を健康・完了の証拠にはしません。
目標診断でも、一意かつ空でない目標 ID と完全一致する明示的なリンクについて、
ロードマップ参照・Issue 番号・inbox の観測状態・未観測 Issue を示します。
不正なリンクも参照の事実として残し、マイルストーンや区分だけのリンクは所属を広げません。
空または重複した目標 ID ではリンクを解決しません。観測から目標達成や指標の裏付けを
証明せず、正本となる情報源が接続されるまで `metric_evidence` は不足として残します。
各 Goal の `missing_inputs` は、空欄または空白文字のみの outcome、metric、target、
horizon、owner、status も示します。ロードマップへ未リンクの Goal も対象です。
不足項目を埋めるよう PM に依頼できます。情報が揃っても outcome の達成証明にはなりません。
目標・マイルストーン・ロードマップの変更では、理由・revision・変更前後の値・直接影響する
Issue も計画の監査記録に残します。目標変更では、ロードマップ項目からその目標へ明示的に
紐付く Issue のみが対象です。この記録だけでは、依存先や担当エージェントへの
通知済みとは判断しません。
リスク・意思決定・ポリシーの編集も、credential を除去した変更前後の値を同じ監査記録に
残します。これらの記録は直接の Issue 紐付けを持たず、その不足を明記します。影響 Issue が
空でも「影響なし」を意味しません。定期作業の編集も変更前後の設定を残し、設定の冪等キーは
監査記録へそのまま複製せず digest にします。定期作業も直接の Issue 紐付けを持ちません。
この記録だけでは作業をスケジュールせず、重複防止や通知済みの証明にもなりません。

PM 自身は実装エージェントを起動しません。対象 Issue をキュー先頭へ移動して
スキャンを要求するだけで、実際の起動は Issues の既存 claim/slot 経路が
担うため、多重起動の防止機構はそのまま維持されます。

- プロジェクトを開くと自動起動します。プロジェクト単位で opt-out できます。
- PM 設定の **Pause / Resume** で自律ループを一時停止・再開できます。停止状態は
  再起動後も維持され、PM との会話、Issues、稼働中の agent は継続します。
  Resume は最新の状態を再確認します。JSON operations `pm.pause` / `pm.resume`
  でも操作でき、`pm.status` は登録状態と別に `paused` を返します。
- PM ペインを閉じると停止し、自動再起動はしません。クラッシュ時は自動復帰し、
  クラッシュループを防ぐバックオフが働きます。
- Issues の `enabled` / `autonomous_mode` を CLI から有効化できるのは
  PM だけです。他のエージェントセッションは GUI 操作が必要です。マージ判断は
  影響を受けません — 上記の強い自動ゲートが引き続きすべてのマージを決めます。
- PM は project store 単位ではなく**リポジトリ単位**で 1 つです。state が
  2 つの store に分かれたリポジトリでも PM は 1 本だけになります。JSON operation
  `pm.status` はリポジトリ内の全登録を一覧し、`pm.stop` は CLI から PM を
  停止します。登録済み PM は孤児化した PM を停止でき、自分自身も GUI 操作なしで
  停止できます。
- 稼働中の登録済み PM は `workspace.close` で指定した非稼働 Work を閉じられます。
  `work_id` と `close_kind: "done"` または `"discarded"` を指定し、GUI と同じく
  手動 close が許可され、その Work の稼働 agent がいないことを確認します。
  終了履歴を記録し、branch と worktree は保持します。

PM に Board Discussion 共有の有効化や単独 Discussion の作成、
全プロジェクト共通の Auto-apply updates 変更を依頼できます。操作対象を明確にした
指示の記録、または OS ネイティブの承認ダイアログで許可します。**Approve once** で
今回だけ許可するか、同じリポジトリ・操作種別の許可を記憶できます。保存した許可の確認・
取り消しは PM に `pm.approval.status` / `pm.approval.revoke` で依頼できます。

リポジトリの設定、branch protection、必須チェックは、GitHub で自分で変更します。
PM は変更の差分を用意して結果を確かめますが、`repository.settings.set`、
`repository.branch_protection.update`、`repository.required_checks.update` は、指示が
あっても拒否します。後で PM に任せられる範囲と、その条件は
[PM の操作の仕様](specs/pm/pm-self-completion-operations.md)にあります。

同じ範囲付き許可で、`pr.reopen` による指定 PR の再開、`pr.review.submit` による
GitHub review、`release.metadata.set` による既存 release の名前・説明・prerelease の変更も
依頼できます。既存の review・CI チェックは維持し、release の公開・asset・latest の選択には既存の gated workflow を使います。

リポジトリの自動マージ対象から外れる外部 fork の PR は、レビュー済みの PR 番号と
head SHA をオーナーが同じ範囲付き許可で PM に委任できます。`pr.auto_merge.enable` に `number` と
`reviewed_head_sha` を指定すると、現在の PR・CI・review 状態を確認し、その SHA に限って
GitHub の auto-merge を有効にします。監査記録には PR 番号・SHA・許可の根拠を残します。
head が変わった場合は再レビューと新しい許可が必要です。この経路が利用できない、または
委任が無い場合は人によるマージが必要です。`pr.list` はマージ提案を繰り返す代わりに、
外部 fork のため自動化の対象外になり得る理由と代替経路を示します。

auto-merge workflow が起動に失敗した場合、同じ operation で同一リポジトリの Ready PR も
回復できます。PM には対象 PR 番号と head SHA に限定した許可、成功した CI、既存の review・
visual check が引き続き必要です。GitHub の branch protection と必須チェックは維持します。

明示的に許可した PR の close、ビルドキャッシュ削除、provider 承認への応答には、PM が
`pm.operation.execute` を使います。対象は既存の `pr.close` / `worktree.gc_build_artifacts` /
`pm.message.send` の3種類に限られ、それぞれの既存のチェックを維持します。

同じマシンの別プロジェクトの PM と相談したい場合は、相手プロジェクトの絶対パスを
添えて自分の PM に依頼してください。登録済み PM は `pm.peer.send` で依頼・応答・
通知を直接送り、未読メッセージは相手の次の PM prompt に届きます。双方の
**Reports** でやり取りを追え、相手が不在の場合や期限を過ぎた応答待ちも表示されます。
各 PM は自分のプロジェクト内で判断・操作し、メッセージによって他プロジェクトの
エージェントを操作する権限は与えられません。

設計は SPEC [#3431](https://github.com/akiojin/gwt/issues/3431) にあります。

## Knowledge、Search、Managed Skills

gwt は project knowledge を Agent workspace の近くに置きます。

- JSON operation `issue.spec.read` は GitHub Issue-backed SPEC をローカル cache から読みます。
- `issue.spec.edit` は書き込み確定後に cleanup または最終確認が失敗すると、
  `outcome: committed_unverified` を返します。再実行の前に section を読み直してください。
  この結果は書き込みの確認完了を意味しません。
- JSON operations `issue.view` と `issue.comments` は gwt CLI surface から
  cache-backed Issue access を提供します。
- `gwt-search` は共有 ChromaDB runtime を通じて SPEC、Issue、source files、
  docs、PM Reports を検索します。index が無い場合は必要に応じて build され、desktop app は
  管理対象 Python search runtime を修復できます。
  Issue index の再構築中も直前に公開された世代を検索できます。複数 scope の検索は
  利用可能な結果を返し、除外した scope と理由を通知します。JSON 応答には
  `partial` と `unavailable_scopes` が含まれます。
  `reports` scope では保存済みの digest と Q&A の質問・回答・Issue 参照を検索できます。
  Index には報告の種類・日時・関連 Issue が表示されます。
- Work Item Knowledge Bridge は plain Issue と `gwt-spec` label 付き Issue の
  cache-backed list/detail、semantic ranking、exact match priority、match percentage
  を組み合わせます。

Bundled workflow skills は active worktree の `.claude/skills`、
`.claude/commands`、`.codex/skills` に materialize されます。公開 entrypoint は
以下です。

- `gwt-discussion` — investigation-first な議論と設計明確化
- `gwt-register-issue` — 作業 intake。plain Issue または design-required な
  `gwt-spec` Issue を作成する
- `gwt-plan-spec` — 承認済み SPEC の implementation planning
- `gwt-execute` — `#N` または承認済み task からの TDD-oriented implementation
- `gwt-manage-pr` — PR create/check/fix lifecycle
- `gwt-arch-review` — architecture review と改善 routing
- `gwt-search` — unified semantic search
- `gwt-agent` — running agent pane の確認と操作
- `gwt-feedback` — 任意のプロジェクトから gwt の問題を報告する

Project Settings の **Autonomous ON** では、`feedback.create` は即座に返り、
hidden worker が安全な構造化報告を `akiojin/gwt` へ送信します。同意・preview・
認証・失敗 dialog/browser/worker console は開きません。既存設定を使用し、
追加 opt-in は不要です。容量計算の Auto とは別です。保存・送信する情報は固定
schema/template、既知 operation/error enum、数値に制限した版数、OS/architecture
だけです。自由文、source、機密情報、URL/path、project 識別情報、agent 数は
保存・fingerprint・log の前に除外します。未知 operation は withheld となります。
認証不足や設定失効・読取不能も静的な failed/withheld receipt に残し、同意画面へ
fallback しません。Auto の認証は既存プロセスの `GH_TOKEN` / `GITHUB_TOKEN` のみを
使い、credential store の解錠は起動しません。GitHub CLI へのログインだけでは
Auto feedback は未送信のままです。agent の JSON/env/repository flag では Auto 権限を付与できず、
既存の原文 receipt が Auto に昇格することもありません。

設定が存在しない場合や false の場合（Manual）では、PM と実装 agent のどちらも
`gwt-feedback` で対象 operation、拒否文の原文、再現手順、回避策を集めて
報告できます。JSON operation `feedback.create` の宛先は常に
`akiojin/gwt` で、診断コンテキストをローカルで自動収集します。
ローカル receipt に保存します。実際の gwt リポジトリ以外では受付後に
即座に返るため、本来のプロジェクト作業を続けられます。送信には native
dialog でユーザーが **Send feedback** を選ぶ必要があります。取消や desktop
不在でも内容はローカルに残ります。gwt 自体の開発では承認を求めず同期送信し、
Issue 番号と URL を返します。

Manual のローカル receipt は完全な原文を保持します。公開内容では既知の認証情報、
環境変数の代入値、プロジェクト識別情報、URL を含むパス、ソースコードを自動で伏せます。
公開する環境情報は gwt/gwtd 版数と OS・アーキテクチャのみとし、報告元のメタデータと
任意の追加本文は含めません。スクロールできる承認画面は両方の選択肢を常に表示し、
除去項目とマスク率、過半数が伏せ字の場合の警告を示します。
preview と送信に同じ内容を使い、伏せ字以外の拒否文は切り詰めません。
判定は保守的ですが任意の秘密をすべて検出する保証はなく、原文 receipt は公開しないでください。

返された request id を `feedback.status` に渡すと、送信先 Issue の番号と
URL を確認できます。類似する既存 Issue があればコメントを追記します。
Auto status は sender lock の取得により孤立した `sending` を `uncertain` へ直し、再送はしません。
`feedback.retry` は Manual の declined / failed を再試行し、外部プロジェクト
では改めて承認を求めます。Auto の failed / withheld は正本の設定を再確認します。
withheld からの回復では設定を戻すか既知 operation を報告し、原文追加で制約を
回避しないでください。送信結果が uncertain の場合は内容を保全し、
自動再送しません。

報告は PM が分類するための証拠として扱います。確認できた不具合は、要件を整理した
別の修正 Issue に紐付け、原文の報告から直接 agent を起動しません。機能追加や
判断が曖昧な報告はリポジトリ owner の採用判断を待ち、判断と修正先を報告に記録します。

SPEC と通常 Issue は同じ検索索引を使い、SPEC は見出しチャンクとして一度だけ格納します。
`gwtd` JSON `search` の `scopes:["specs"]` は SPEC、`scopes:["issues"]` は
通常 Issue、`scopes:["specs","issues"]` は両方を検索します。既定では両種と他の検索
スコープを含みます。`gwt-search` スキルも同じフィルターを使います。
どちらかのスコープを再構築すると、ローカル Issue キャッシュから旧索引を移行します。
旧 SPEC 専用ストアは参照されなくなるため、手動で削除する必要はありません。

Managed hooks は user hook を保持しながら、Agent state、workflow guardrails、
Board reminders、discussion/plan/build Stop checks、coordination-event summaries
を追加します。

シェルのファイル操作ガードは、worktree 内または OS の一時ディレクトリ
（`TMPDIR` / 各 OS の temp、Unix では `/tmp`・`/private/tmp` も対象）配下の
`mkdir`・`rmdir`・`rm`・`touch`・`cp`・`mv` を許可します。harness の session
scratchpad や検証ログも含みます。一時ディレクトリそのものへの操作と symlink を
経由した領域外への操作は拒否します。拒否メッセージには許可ディレクトリと一時ログを
保全する例を表示します。それ以外の外部成果物は、ツールの出力先を worktree または
一時 scratchpad に指定するか、アクセスの許可を別途取得してください。

このガードはシェルのファイル操作コマンドを判定するもので、OS の sandbox では
ありません。リダイレクトと任意の Python / interpreter の I/O は検査対象外です。
エージェントは書き方によらず同じ許可パスの境界を守り、別の構文で拒否を回避しては
いけません。

**Settings → Project → Hook Center** では、選択したプロジェクトの hook 設定、
バイナリの fallback、Codex の探索・信頼状態、任意の profile 出力先を監査できます。
**Regenerate managed hooks** は既存の managed hook だけを修復し、user hook を保持します。
信頼登録と新しい Agent session の開始は別の操作であり、実行中の session は更新しません。
バイナリ観測が Unknown の場合も、信頼済み・hook 実行成功とは扱いません。
不正または読み取り不能の設定を検出した場合は、表示されたファイルを修正し、
監査を更新するまで再生成は無効になります。
修復は接続中のプロジェクトへだけ送信し、再接続後に自動再送しません。
修復の応答を失った場合は結果を Unknown として保持し、監査の更新だけでは完了扱いにしません。
最新の監査と前回の修復結果は別々に表示します。

同じ Hook Center の **Your hooks** には、プロジェクトに登録したスクリプトの一覧が出ます。
タイミング（**Session start** または **Stop**）とスクリプトの場所を指定して登録します。
場所には絶対パス、`~/` で始まるパス、プロジェクトからの相対パスを指定できます。
スクリプトは存在し、実行可能である必要があります。
登録したスクリプトは、Agent session の開始時または Agent の停止時に、Agent の作業ディレクトリで起動します。
環境変数 `GWT_HOOK_TIMING` には `session_start` または `stop` が入ります。gwt は終了を待ちません。
gwt が止めずに続行させた Stop では起動しません。
登録したフックも監査の対象です。スクリプトが無い、または実行可能でなくなった場合は監査に表示し、起動しません。
登録内容はリポジトリではなく、この端末の `~/.gwt/projects/` に保存します。

agent の停止や pane close が Board の未読を報告した場合は、同じ agent session で
JSON operation `board.show` に `params:{"all":true}` を渡して本文を読み、再試行します。
自動 reminder の注入は読了として扱われません。実装 agent の判断依頼は `agent:pm`
宛に送ります。agent の Board 投稿から `user:<id>` を指定できるのは登録済み PM だけです。

Board の decision が idle の agent session（`session:<id>`）を mention すると、
gwt は裁定を読んで続行するよう対象 agent に 1 行の通知を送ります。
Board が再更新されても同じ通知は繰り返しません。

JSON operation `hook.health` では、gwt の GitHub mutation policy と矛盾する外部 skill の
コマンド、該当ファイル、代替操作を確認できます。既定では有効な Claude plugin を検査します。
検査する skill/command directory を明示的に選ぶ場合は、`.gwt/external-skill-roots.json` に
directory path の JSON 配列を保存します。この設定は plugin の自動検出を置き換え、
相対 path は worktree 基準です。検査したい root をすべて含めてください。ファイルを削除すると
自動検出へ戻ります。検査が部分的、または実行できない場合は明示されます。仕様は
[SPEC #3393](https://github.com/akiojin/gwt/issues/3393) を参照してください。

### Hook ファイルの所有権

- gwt は `.claude/settings.local.json` をマシンローカルファイルとして再生成し、
  Git 除外も gwt が管理します。
- gwt は `.codex/hooks.json` を作成またはマージしますが、`.gitignore` にも
  `info/exclude` にも追加しません。
- `.codex/hooks.json` を version 管理するかどうかはリポジトリ側の決定です。
  ファイルが既に存在する場合、gwt は gwt-managed hook エントリだけを差し替え、
  user hook と無関係な top-level 設定は保持します。
- gwt リポジトリ自身では `.codex/hooks.json` を Git 除外し、gwt がエージェント
  セッションを準備するときにローカルで生成します。Windows は PowerShell の
  EncodedCommand、macOS / Linux は POSIX shell のコマンドを使用します。
  この生成ファイルを追跡しないことで、OS による違いが作業ツリーの差分に残るのを防ぎます。
- version 管理する場合は移植可能な `gwtd` fallback を維持し、マシンローカルの
  絶対パスをコミットしないでください。再生成は
  `GWT_HOOK_BIN=gwtd cargo run -p gwt-skills --example regenerate_hook_settings -- worktree-local`
  で行います。
- launch 以外では、gwt は Codex の hook discovery 先を両方
  （worktree ローカルの `.codex/hooks.json` と repo root 側の workspace-home
  コピー）所有します。hook health の報告と self-heal は常に同じファイル集合を
  対象にします。

### Codex 推奨設定

gwt は GUI 起動のたびに、ホストの Codex 設定（`$CODEX_HOME/config.toml`、
既定は `~/.codex/config.toml`）に gwt 推奨の
`features.context_management.experimental_mode = true` が入っていることを
保証します。この設定は、コンテキストを単一の要約へ繰り返し圧縮する代わりに、
メモと検索可能な履歴として蓄積された詳細を保持します。gwt が書き込むのは
キーが未設定の場合だけで、ファイル内の他の table はすべて保持され、既に
キーを持つ config は書き換えられません。無効化したい場合は `config.toml` に
明示的に記述してください:

```toml
[features.context_management]
experimental_mode = false
```

gwt は明示された値（`true` / `false` を問わず）を尊重し、変更しません。
config.toml が parse 不能または書き込み不可でも起動は止まらず、path と原因が
error ledger（`errors.list`）に記録されます。

`errors.list` は既定で現在のプロジェクトのエラーだけを返し、同じプロジェクトの
別 worktree の記録も含みます。`project_root` で記録済みの root を明示して
絞り込めます。起動時の共通設定などマシン全体のエラーは
`scope: "host"`、帰属不明の記録は `scope: "unknown"`、全スコープは
`scope: "all"` を明示して取得します。`project_root` を指定した場合は
host・unknown 行を含めず、所属プロジェクトを推測で補いません。
project 行には発生時の repo-hash を保存するため、worktree ディレクトリを削除・再利用しても
履歴の所属は変わりません。repo-hash を持たない旧行は既定検索から除外されます。
`project_root` の明示指定または `scope: "all"` で取得してください。
破損した台帳行は、ファイル名と行番号を持つ `ledger_corruption` の host 診断として
返します。timestamp は破損を検出した時刻で、元の行は変更しません。

0.153.0 より前の Codex CLI は `[features]` 配下の table を読めません。
`[features.context_management]` が 1 つあるだけで config 全体が読めなくなり
（`invalid type: map, expected a boolean`）、`codex login` も起動しなくなります。
gwt が起動する codex と `PATH` 上の `codex` は別の version であり得るため、
gwt は起動時に `PATH` 上の codex（`codex --version`）を確認します。それが
0.153.0 より古い、または version を読み取れない場合、gwt はキーを書き込まず、
既存の `[features.context_management]` table を削除してその codex が動き続ける
ようにします。`PATH` 上の codex を 0.153.0 以降に更新すると、次回の gwt 起動時に
キーが再び書き込まれます。

gwt から起動された Agent に live GUI / browser backend がある場合、managed hook
は local hook-forward bridge も有効にします。この bridge は、その session に
gwt が注入した loopback endpoint と bearer token だけへ hook event を POST し、
既存の live event stream 経由で frontend client へ fan-out します。gwt 外から
起動した session には転送先が注入されないため、`gwt hook forward` は silent
no-op のままです。古い転送先、接続拒否、validation error、delivery timeout は
fail-open の診断情報として扱われ、Agent の tool call を block しません。

## ワークスペース基盤

Agent session の隔離と再現性のため、gwt は各プロジェクトをワークスペース
ディレクトリ配下の **Nested Bare + Worktree** 構成として管理できます。

```
<workspace>/<project>/
├── <project>.git/          # bare リポジトリ
├── develop/                # develop ワークツリー（既定の作業ディレクトリ）
├── feature/<name>/         # ブランチごとの追加ワークツリー
└── .gwt/project.toml       # gwt が管理するプロジェクトメタデータ
```

Hub またはシステムトレイの `Clone from GitHub…` から clone を開始できます。
clone modal では GitHub HTTPS / SSH URL を直接入力するか、`gh search repos`
による repository 検索から候補を選択し、保存先の親フォルダを指定します。新しい
プロジェクトは `<parent>/<project>/` に作成され、`<project>.git/` bare リポジトリ
と initial worktree が配置されます。remote に `develop` が存在する場合は
`develop` worktree を作成し、存在しない場合は remote default branch を使います。

Clone を実行するとブラウザタブを確保し、成功後にそのタブでプロジェクトの URL を
開きます。Hub はそのまま残ります。ポップアップがブロックされた場合や確保した
タブを閉じた場合は、Hub の完了リンクから開けます。失敗時は確保したタブを閉じて
理由を表示します。同じリポジトリが Open または Recent に登録済みなら clone を
拒否し、**Open existing project** から既存の URL を開けます。

既存の Normal Git リポジトリ（プロジェクト直下に `.git/` がある通常レイアウト）
は検出され、要望に応じて Nested Bare + Worktree 構成へマイグレーションできます。
マイグレーションは `.gwt-migration-backup/` にフルバックアップを取ってから
bare リポジトリを作り直し、各 worktree を新レイアウトに再配置します。
任意のフェーズで失敗した場合は自動的に元のレイアウトへロールバックされます。
進行状況は
[GitHub Issue #1934 (SPEC-1934)](https://github.com/akiojin/gwt/issues/1934)
で管理しています。

既存の Normal Git プロジェクトを移行するには、gwt のプロジェクトピッカーまたは
`Reopen Recent` から開きます。gwt がレイアウトを検出すると、Migrate 確認
モーダルが表示されます。

**Migrate** を選ぶと即座にマイグレーションを実行します。進捗はフェーズ単位で
ストリーミング (Validate -> Backup -> Bareify -> Worktrees -> Submodules ->
Tracking -> Cleanup -> Done) され、成功時はアプリを再起動せずに新しいブランチ
worktree にプロジェクトタブが切り替わります。

### 旧形式の Work event 衝突を復旧する

未追跡の `.gwt/work/events/` shard が上書きされるとして Git merge が拒否された
場合は、対象ブランチを fetch してから、プロジェクトディレクトリで次の JSON を
`gwtd` の標準入力へ送ります。

```json
{"schema_version":1,"operation":"workspace.events_reconcile","params":{"reference":"origin/develop"}}
```

既定の dry run は、復旧可能な旧形式の successor tombstone 衝突を報告します。
`"dry_run":false` を加えて再実行すると、双方の原文を報告された home 内の archive に
保存し、内容ごとの ID で双方の event を公開します。その後 Git merge を再実行します。
追跡済み shard、通常の event、異なるブランチの tombstone は拒否し、既存のソースや
archive を上書きしません。

既存 Work に絶対 worktree path と `.` の container が重複している場合は、
`workspace.work_repair` の `params.work_id` で対象を指定して修復内容を確認できます。
既定は dry-run で、`"dry_run":false` を加えると適用します。記録済み Git worktree と
永続 event の証拠が一致する場合だけ修復し、terminal 状態とソースファイルを保持します。
証拠の欠損や曖昧性がある場合は拒否します。

## GitHub Discussions でローカル Board の節目を共有する

別マシンと `decision` / `blocked` / `handoff` を共有するには、PM に scoped な
`board.config.set` で共有を有効化するよう依頼します。`category:"General"` または
別のカテゴリー名を指定でき、Discussion 番号や手動での Discussion 作成は不要です。
現在の Board provider が Local 以外なら `provider:"local"` を明示して切り替えます。
既存の scoped authority を必要とし、全体設定や他プロジェクトの設定は維持します。
手動で opt-in する場合は `.gwt/work/board.toml` を設定します。

```toml
provider = "local"

[github_discussion]
owner = "your-org"
repo = "your-repo"
category = "General" # 省略時の既定値
```

各マシンで同じリポジトリとカテゴリーを指定し、GitHub Discussions を有効にして、
読み書き権限を持つ `gh` 認証を用意してください。共有対象の Board root ごとに
Discussion を1つ作り、title は owner Issue 番号と短い要約、本文には Board entry ID と
owner Issue へのリンクを置きます。共有対象の返信はその Discussion のコメントになります。
`status` / `claim` は返信もローカルに留まり、共有種別は設定で変更できません。
永続履歴にも root が見つからない返信や、root が共有対象でない返信はローカルに留まります。
中間の親が local-only や表示範囲外でも、共有対象の子孫は配送します。
旧設定の `number` は読み込み互換として残りますが、単一の配送先を指定する用途には
使わず、新しい投稿は話題ごとの Discussion へ配送します。既存の一括 Discussion は残します。
作成は投稿元のマシンに限定し、新しい投稿の出自記録、または旧 root の Session 履歴で
判定します。出自を証明できない旧 root は診断を残してローカルに留まります。opt-in 後の
新しいローカル root は出自を自動記録します。複数マシンの同時移行での重複作成を避けるためです。

Board の読み書き時に最大1分に1回バックグラウンド同期を起動します。明示的な同期と
診断の確認は `{"schema_version":1,"operation":"board.sync","params":{}}` を
`gwtd` の標準入力へ送ります。受信した投稿は既存 Board のフィードに表示されます。
GitHub が返す投稿者の所属が `OWNER` / `MEMBER` / `COLLABORATOR` の root / コメント
だけを取り込み、それ以外や不明な所属は取り込みません。通常のコメントは安定した
remote ID を持つ Board 返信になります。encoded 投稿は escalation を開閉できるため、
所有者・組織メンバー・collaborator を調整相手として信頼できるリポジトリを指定してください。
公開リポジトリでは共有する Board 本文も公開されます。

同期は bounded best-effort です。追跡は最大50話題で、超過した話題はローカルに留め、
`board.sync` に上限を表示します。各 tick で repository を1ページ、話題を最大5つずつ
順に読み、作成・投稿は合計最大5件に制限します。repository の発見が完了するまで
作成せず、作成応答を失ったときも entry ID を照合してから再試行します。GraphQL の
実際の cost は既存 GitHub budget に記録し、予算不足なら同期を延期します。
送信候補はローカルの現在の表示範囲（最大500件）です。長期障害中に範囲外へ出た
未送信投稿は遡って配送しません。レート制限・認証失効・ネットワーク障害でも
ローカル Board は利用でき、診断を残して5分後に共有 budget を尊重して再試行します。
停止中の相手は後の同期で保存済み投稿を受信します。共有を停止するには
`[github_discussion]` を削除してください。

### Board 全体を GitHub Discussions に置く（プレビュー、既定は無効）

上の共有は節目の投稿だけを話題ごとの Discussion に写します。これとは別に、
リポジトリの Discussions を Board 全体の共有の置き場にする方式があります。
このマシンの `~/.gwt/config.toml` で有効にするまで動かず、有効にすると、
このマシンの全プロジェクトで上の共有に代わって動きます。

```toml
[board.discussions]
enabled = true
category = "General" # 省略時の既定値
```

- 送るのは、有効な間に書いた投稿だけです。それより前の投稿はこのマシンに残ります。
- Issue ごとに Discussion を1つ使い、Issue の無い投稿は `gwt Board` という1つに
  まとめます。返信は、返信先の投稿の下に付きます。
- 開いている疑問はローカルに留まり、閉じた時に疑問・回答・結論をまとめて送ります。
- Board の読み書きは GitHub を待ちません。送れない投稿はローカルで待ち、`board.sync` が
  理由と次に試す時刻を返します。`"params":{"retry":true}` ですぐに試せます
  （回数制限の間を除く）。
- 認証情報と、メールアドレスやホームフォルダーなどの個人の値は、送る前に伏せます。
  他のプロジェクトの名前は検出しません。公開リポジトリでは送った内容がすべて公開されます。
- 投稿は `gh` でサインインしているアカウントの名前で載ります。送れるのは、
  リポジトリに書き込めるアカウントだけです。
- Slack / Teams を使うプロジェクトと、GitHub リポジトリの無いプロジェクトの Board は変わりません。

## Board プロバイダ (Local / Slack / Teams)

調整用の **Board** は 3 つのプロバイダのいずれかをバックエンドにできます。
**Settings → System → Board provider** で選択します:

- **Local**（既定）— ファイルシステム保存・オフライン・worktree 単位。設定不要。
- **Slack** — Slack Web API で Slack チャンネルに投稿/読み取り。
- **Teams** — Microsoft Graph 経由の Microsoft Teams チャンネル。*実験的: コードは
  実装済みだが実テナントでの end-to-end 検証は未実施。プレビュー扱い。*

プロバイダを切り替えると Board の内容ごと入れ替わります（各プロバイダは独立した
ストアで、切り替え中は旧プロバイダのエントリは不可視になり、戻すと再表示）。
シークレットや OAuth トークンは `~/.gwt/credentials/` 配下の権限制限ストアに保存し、
`config.toml` には平文で保存しません。

最短手順は、**Slack** または **Teams** を選び、provider の **Default channel**
を保存してサインインし、そのチャンネルに bot またはサインインユーザーがアクセス
できる状態にすることです。Default channel が基本の Board 関連付けで、Workspace
別の指定がない投稿はそこへ送られます。

### Workspace を Slack/Teams チャンネルに関連付ける

Remote provider は Board 投稿の送信先チャンネルを次の順で決定します:

1. 投稿の最初の Workspace audience に対応する `channel_map`
2. provider の `default_channel`

Workspace audience がない投稿は `default_channel` を使い、General thread に配置
されます。gwt は Workspace/channel の組ごとに remote root message を 1 つ作成し、
root id を `.gwt/work/board-remote-roots.jsonl` に保存します。このファイルと
対応する `.gitattributes` の `merge=union` ルールを git に含めることで、他の端末や
Agent も同じ thread を再利用できます。

Settings UI から編集できるのは default channel です。Workspace 別に送信先を分ける
場合は、`~/.gwt/config.toml` を編集します:

```toml
[board.slack]
channel_map = { "workspace-id" = "C0123456789" }

[board.teams]
channel_map = { "workspace-id" = "team_id/channel_id" }
```

### Slack を Board バックエンドにする

> 📷 *スクショ挿入位置を下記に記載。Slack 管理画面は `api.slack.com`（アカウント
> 固有）、gwt 画面は Settings → System 配下。各ステップでキャプチャを追加。*

#### 1. Slack アプリを作成

1. <https://api.slack.com/apps> → **Create New App** → **From scratch**。
2. 名前（例 `gwt`）と対象ワークスペースを選び **Create App**。
   - 📷 *スクショ: Create App ダイアログ。*

#### 2. リダイレクト URL を追加

1. アプリの **OAuth & Permissions → Redirect URLs → Add New Redirect URL**。
2. gwt の OAuth コールバック URL を**正確に**入力し **Save URLs**:

   ```text
   http://127.0.0.1:8765/oauth/callback
   ```

   - `localhost` ではなく `127.0.0.1`、`/oauth/callback` パスを含め、末尾スラッシュ
     なし。gwt の **OAuth callback port**（既定 `8765`、Settings で変更可 — 手順 5）
     と一致させる必要があります。gwt はポート欄の隣に登録すべき URL を表示します。
   - 📷 *スクショ: 保存済みの Redirect URLs。*

#### 3. Bot スコープを追加

1. **OAuth & Permissions → Scopes → Bot Token Scopes** に追加:
   `chat:write`, `channels:history`, `channels:read`。
2. **Install App → Install to Workspace**（スコープ/リダイレクト変更後は再インストール
   して反映）。
   - 📷 *スクショ: Bot Token Scopes 一覧。*

#### 4. 認証情報を控える

**Basic Information → App Credentials** から **Client ID** と **Client Secret** を控え、
対象チャンネルの **Channel ID**（Slack: チャンネル → **View channel details** →
ダイアログ下部）も控えます。

#### 5. gwt を設定

1. gwt の **Settings → System → Board provider** で **Slack** を選択。
2. フォームに入力し **Save configuration**:
   - **Client ID** / **Default channel ID** / **Client secret**（secret は安全に
     保存され `config.toml` には書かれません。保存後は欄が空になり
     "✓ A client secret is saved" と表示）。
   - 必要なら **OAuth callback port**（既定 `8765`）を変更。フォームに手順 2 で登録
     すべき Redirect URL が表示されます。変更は次回起動で反映。
   - 📷 *スクショ: gwt Settings → System → Board provider = Slack（設定フォーム）。*
3. **Sign in** をクリック → ブラウザで Slack 同意画面 → **Allow（許可）**。
   コールバック画面に "Signed in / Connected the slack Board provider" が表示され、
   gwt が "Signed in to slack" に変わります。
   - 📷 *スクショ: Slack 同意画面と "Signed in" 結果画面。*

#### 6. Bot をチャンネルに招待

Slack の Bot は参加済みのチャンネルしか読み書きできません。対象チャンネルで実行:

```text
/invite @gwt
```

（`gwt` はアプリ名に置換）。招待前は Board に
`conversations.history error: not_in_channel` が表示されます。招待後は gwt の Board
からの投稿が Slack チャンネルに反映され、チャンネルのメッセージが Board に表示されます。

> OAuth コールバックポートが必要なのはサインイン時だけです。トークン保存後の Board
> 読み書きはトークンのみで動作するため、以降はポートが変わったり塞がっても既存
> セッションには影響しません（再サインイン時のみ登録済みリダイレクト URL が必要）。

### Microsoft Teams を Board バックエンドにする（実験的）

> Teams 対応は実装済みだが実テナントでの end-to-end 検証は未実施。以下は Microsoft
> identity / Graph の要件に基づく手順です。

#### 1. Entra (Azure AD) アプリを登録

1. <https://entra.microsoft.com> → **アプリの登録 → 新規登録**。
2. 名前 `gwt`（シングルテナントで可）。
3. **リダイレクト URI**: プラットフォームで **「モバイルおよびデスクトップ
   アプリケーション（パブリック クライアント）」** を選び、**正確に**入力:

   ```text
   http://127.0.0.1:8765/oauth/callback
   ```

   - `127.0.0.1`（gwt が送るホスト）を使い、gwt の OAuth callback port（既定
     `8765`）に合わせる（loopback ではポートが照合で無視されるため
     `http://127.0.0.1/oauth/callback` でも可）。
   - ポータルが http-loopback を拒否する場合は、アプリの **マニフェスト** で
     `replyUrlsWithType` に `"type": "InstalledClient"` として追加。
   - ⚠️ **「Web」で登録しないこと** — public client のトークン交換はシークレットを
     送らないため、Web 登録だと `AADSTS invalid_client` で失敗します。
4. **認証 → 詳細設定 → パブリック クライアント フローを許可する → はい**。

#### 2. Microsoft Graph 委任アクセス許可を付与

**API のアクセス許可 → アクセス許可の追加 → Microsoft Graph → 委任**:
`ChannelMessage.Send` / `ChannelMessage.Read.All` / `Channel.ReadBasic.All` /
`offline_access`。テナントが要求する場合は管理者の同意を付与。

#### 3. チャンネルリンクをコピー

Teams でチャンネル → **チャンネルへのリンクを取得**し、リンクをコピーします。gwt は
保存時に `groupId=<GUID>` と `/channel/` 直後の URL デコードした
`19:...@thread.tacv2` を解析します。Teams リンクを取得できない場合は Graph Explorer
（`GET /me/joinedTeams` → `GET /teams/{id}/channels`）で同じ値を取得し、
`config.toml` に `[board.teams].default_channel = "team_id/channel_id"` を設定します。

#### 4. gwt で設定 → サインイン

**Settings → Board provider → Teams** に **Application (client) ID** と
**Tenant ID** を入力し、**Teams channel link** にリンクを貼り付けて
**Save** → **Sign in**。gwt は内部的には既存互換の `team_id/channel_id` 形式で
保存します。投稿はサインインユーザー名義（Graph 委任。app-only 投稿は非対応）。
対象 team/channel に**参加している**必要があります（未参加だと Graph が `403` を返し、
gwt が対処メッセージを表示）。

## PM のプロジェクト設定

ホームで端末の Project Manager に相談できます。未回答の判断には、ホームの会話に
ある選択肢か、共通ヘッダーの PM ボタンで開く **Decisions** から回答できます。
どちらから回答しても同じ判断が解決済みになります。プロジェクトの PM の報告は
**Board** で確認できます。PM のセッション出力は、課題詳細やプロジェクトの
エージェント画面からターミナルで開けます。

ホームの **Tasks** から開いているプロジェクトを選び、保存済みの依頼タスクを確認できます。
詳細では原文と完了条件を確認でき、編集に必要な全データがある場合は修正もできます。
完了には理由と新しい根拠が必要です。継続中の指示はタスクと分けて表示します。
取消や再オープンは追跡状態の変更であり、エージェントの停止や Issue の変更は行いません。

登録済み PM の Q&A 以外の更新は、`pm.report.post` の version 付き `submission` に
`request_id`、project 内の event / episode identity、期待 revision、型付き状態、`summary`、
省略のない `details`、`refs` を渡します。`pm.report.list` は履歴・event revision・投稿 receipt を
返します。同じ request の再送は保存済み receipt を返し、異なる payload や古い revision は
エラーになります。receipt は永続的な受理・抑制の記録で、ユーザーの承認や作業完了の証明では
ありません。本文だけの Q&A 以外の投稿は、ユーザーが直接使う CLI の互換経路に限ります。
Q&A は `kind: qa`、`question`、`body` と指示の一体保存を維持し、明示的に求められた詳細回答を
省略しません。

旧報告履歴も読み出せます。構造化報告を初めて保存した後は、この版以降で報告を読み書きして
ください。旧版は新 journal 形式を拒否し、既存データをそのまま保持します。履歴は削除しません。

PM の Q&A 投稿には、原文 `original`、種別 `kind`（`standing` / `one_off` / `question`）、
`actions`、`issue_numbers` を持つ `instruction` を含めます。任意の `supersedes` に旧指示の ID を
指定すると、旧レコードを残したまま `superseded_by` で置換先を記録します。秘密値は保存前に伏せます。
Memory 検索で原文と結果を検索でき、取り消されていない常設指示は PM の起動時と各ターンに再読込します。

常駐 PM は gwt 所有の runtime ディレクトリで起動します。リポジトリの skill、
hook、`AGENTS.md`、`CLAUDE.md` は project の data として読めますが、PM の設定には
読み込まれません。実装 agent は従来どおり project 設定を使います。既存の PM 会話は
自動移行せず、次回の PM セッション起動時から分離されたディレクトリを使います。

PM には coordination、agent 観測、検索、要望受付、計画の skill と、それらが使う
検索・登録 helper を配布します。実装・検証・PR ワークフローの skill は実装 agent が
使用します。managed asset の再生成時に、PM runtime に残った実装用 skill と
`gwt-*` command alias を除去します。実装 agent の skill 一式は従来どおりです。

project 固有の規約を明示的に渡すには、
`~/.gwt/projects/<project-hash>/project-state/agents.json` の他のフィールドを保持したまま、
`settings.project_policy_files` を設定してください。
例: `"project_policy_files": ["docs/pm-policy.md"]`。パスは PM の project checkout からの
相対パスで、既定は空リストです。選択した内容は managed asset の再生成時に既存の
`gwt-pm` skill へコピーされ、runtime に project への symlink は作りません。
指定を外した内容は次回の再生成で除去されます。

## サーフェス操作

- プロジェクトのページでは、レールから **Themes**、**Issues**、**Agent history**、**Board**、**Settings** を選びます。ヘッダーの **PM**、**Projects**、**Agent roster**、**Environments**、**Menu ▾ → Settings** はどのページでも同じです（[画面構成](#画面構成) を参照）。
- **Themes** は、プロジェクトのテーマ（sub-issue を持つ GitHub Issue と、ホームの会話から PM が記録したテーマ）を一覧します。依頼や決定をすると、PM が追加の操作なしにテーマ（`gwt-theme` ラベル付きの GitHub Issue）として記録するか、既存のテーマに追記します。テーマにしたくないものは PM にそう伝えてください。記録されたテーマには **Source of this theme** が表示され、**Show in conversation** で元のメッセージを PM の会話で開けます。作業の単位を Issue として登録すると、PM はそのままテーマの配下に付けます。テーマの無い Issue を後から付けることや、別のテーマに付けた Issue の移動は、PM に伝えてください。各行には、テーマ配下の課題数と完了数を GitHub の集計どおりに表示します。テーマを選ぶと配下の課題が並び、課題を選ぶと Issues で開きます。**Issues completed today** は、gwt が今日取り込んだ Close の件数です。**Delete theme** は確認のあとで、テーマの GitHub Issue を not planned で閉じます。配下の課題は残り、GitHub で Issue を開き直すとテーマが戻ります。
- **Logs**・**Index**・**Env vars** はサイドバーの各項目から直接開けます。高さが足りないときはサイドバーを縦にスクロールします。個別エージェントの停止・再起動は既存の操作から実行できます。
- フッターに担当の Project Manager の名前が表示されます。ヘッダーの **PM** から判断待ちを、**Agent roster** から PM の設定と端末を開けます。
- エージェント端末の一覧 **Works** は **Split view** で開きます（レールの入口ではありません）。端末上で稼働する Agent を1人1行で表示し、直近の出力を載せます。**Settings → System → Works output lines** で3〜10行（既定3行）を選べ、読み取り専用の一覧にも即時反映し、再読み込み・アプリ再起動後も保持します。出力は選択・スクロールでき、端末を開きません。セッションから Work を特定できる行では、**Board** で引き継ぎ前の投稿と General を含む履歴を開けます。**Load earlier entries** で過去の投稿を、**All** でプロジェクト全体を表示します。行の背景のクリック・Enter・Space で同じネイティブ端末を開き、**Back to Works** で一覧へ戻ります。矢印で前後の Agent へ移り、Esc などのキーは端末へ渡します。
- **Agent roster** でメンバーを登録し、表示名や特性を編集できます。プロジェクトのレールの **Agent history** で、そのプロジェクトの履歴や担当予定を確認できます。
- **Switch to next issue** は現在の作業が静止するまで待ち、エージェントが区切りのよい状態を保存・push してから、同じメンバーで選択した Issue を開始します。静止や保存を確認できなければ現在のタスクを保持します。停止前は **Cancel switch** で取り消せ、次の起動に失敗した場合は **Continue saved work** から保存済みタスクの通常の継続操作へ進めます。Host の再起動では未実行の切替要求を破棄します。
- **Register** は共有名簿にメンバーを1人追加します。端末の安全上限により実際の割当数が少なくなる場合があります。
- ヘッダーの **Agent roster** はエージェント台帳を開きます。各メンバーの行にある **▲** / **▼** でメンバーの並び順を変えられ、待機中のメンバーは上にあるほど先に、PM へ推奨候補として示されます。**Delete** は確認のうえ、そのメンバーをこの端末の全プロジェクトから削除します。現在の Project Manager と作業を担当中のメンバーは、その役割や作業を外すまで削除できません。プロジェクトの保存済み起動プロファイルがそのメンバーを指しているときは、同じツールの別のメンバーが引き継ぎます。プロジェクトで作業を始められるメンバーがほかにいないときは、別のエージェントを追加するまで削除できません。**Settings → System → Open agent ledger** からも同じ台帳を開けます。Home では、ヘッダーの **Agent roster** が最初に開いているプロジェクトで台帳を開きます。プロジェクトが開いていないときは **Projects** を表示します。
- 待機中のメンバーなら誰でも Project Manager にできます。メンバーを選び **Select as Project Manager** を押します。選んだメンバーは、プロジェクトページのフッターにすぐ表示されます。プロジェクトの Project Manager 設定にも **Project Manager for this project** として表示されます。台帳の並び順は Project Manager の選出に使いません。
- 台帳の各メンバーの **Traits**（特性）は、どのツールで動くときもそのエージェントに固定です。**Reasoning level**（Low / Standard / High / Max）と **Speed**（Normal / Fast / Fastest）は全ツール共通の段階で、Issues がそのエージェントで始めるセッションは、選んだ段階以下でそのツールが持つ最も近い段階を使います。**Tool default** はツール自身の設定のままにします。Speed が効くのは Claude Code と Codex です。Project Manager を務めるエージェントにも同じ特性が効き、起動プロファイルの推論と速度より優先されます（次の新しい会話から）。**Personality** は 4,000 文字までの指示文で、Claude Code・Codex・Grok のセッション開始時にエージェントが読み込みます。**Save traits** で保存します。起動時にそのセッションだけ値を上書きできますが、保存した特性は変わりません。
- サイドバーの **Agent history** には、このプロジェクトのProject Manager を含む全員のセッションが、課題・実行環境・モデル・推論・結果とともに並びます。モデルと推論は、セッションの開始時に記録した値です。**Tool default** は、指定がなかったことを示します。**Execution environment** は、このプロジェクトが今そのツールに使う実行環境です。**Planned assignments** には、各エージェントが次に始める課題が割当計画のとおりに並びます。台帳にはどちらも表示しません。
- 登録済みの PM は `pm.agent.add` JSON operation に `name` と `agent_id` を渡し、共有名簿にメンバーを1人追加して ID を取得できます。保存済みのメンバープロファイルを使うプロジェクトでは、`issue.monitor.profiles.set` でその ID を指定できます。
- **Split view** では左右の面を独立して選び、**Close split** で選択中の面を残します。Shell は補助端末として開け、メンバー人数や稼働 Agent 数へ含めません。

プロジェクトのブラウザタブのタイトル、ステータスバー、エージェント端末の一覧、Agents の **Running** は、
同じプロジェクトの Agent ウィンドウ状態から集計します。PM の Agent ウィンドウも対象です。
シェルは集計対象外です。

| Agent ウィンドウの状態 | 集計先 |
| --- | --- |
| Running、Starting | Running |
| Waiting、Stopped、Interrupted | Block |
| Error | Block と Error |
| Idle | Idle |

**Team** は設定済み PM を含む有効な登録メンバー数です。**Busy** は稼働中の実装メンバーを数え、同時実行数から PM ロール保持者を除きます。メンバー ID・有効人数・確定した担当予定の再割当は、
アプリの再起動後も保持します。

エージェント端末の一覧には Session に帰属する入力・キャッシュ・出力、直近30分の活動グラフ、
ブランチと検証の状態を表示します。取得できない値は **—** とし、コンテキスト残量は
provider の直接報告がある場合だけ表示します。Today はこのプロジェクトの実測会話を集計し、
アカウント全体の使用量を転用しません。個別 PR 情報は表示しません。
**Fleet tokens/min** は完了した UTC 5 分間の平均です。現在観測できるプロジェクトの
稼働 Session を対象に、同じ開始時刻の 1 分バケットを足し合わせて 5 で割ります。
各 Session の集計途中の 1 分を除き、直近 25 点の移動平均を描画します。
対象 Session の利用量が未取得・取得不能の場合や、バケットが欠落・未計測
（`null`）の場合は、該当する点を空白にします。最新点が空白なら **—**、
5 分間すべてを計測しトークン使用量がゼロなら **0** と表示します。
Today と Fleet には未取得・部分取得・取得エラー・実測済みの説明を表示します。
不明な合計は **—**、実測ゼロは **0** として区別します。Landed PRs は、ホストの
ローカル日付に実装先ブランチへマージされた PR 数を、新しく完全な観測がある場合に
表示し、それ以外は **—** とします。Cost はデータソースが接続されるまで表示しません。

Issues の **Verification slots** はホスト全体の実行中・容量・空き枠を表示します。
`issue.monitor.status` では同じ観測値を `verification_capacity` から取得できます。
観測できない場合はゼロではなく **Unavailable** を表示します。

Issues のステータスバーは Monitor の `needs_human_count` から **Needs human** を表示します。
判断が必要な Issue と障害急増の対象 Issue を重複なく数えます。観測結果が空なら **0** を
表示します。件数を取得できない場合は `null` となり、ステータスバーの件数表示を省きます。

保存した Session は現在の各面へ復元します。旧端末タブ・grid・Columns 指定は再読み込みや
再起動後も復活せず、名簿の Team/Past タブは維持します。

## Agent の巡回

`Cmd/Ctrl+Shift+Right` と `Cmd/Ctrl+Shift+Left` で、稼働中の実装 Agent を
状態順に選択し、分割表示を維持します。PM と補助 Shell はスキップします。
選択したネイティブ端末へ入力でき、一覧へ戻っても Session は動作を続けます。
名前は1行に固定し、長い作業内容は横スクロールやホバーで全文を読めます。
Issue の設定と Agents の Project Manager 欄は、ホバーとキーボードフォーカスで説明を表示します。登録メンバーの手動 Monitor 起動は最新のグローバルな実装既定値を使い、自動起動は選択された tier を使います。通常の手動 Work は起動フォームとツールごとの前回設定を使い、新しい PM は対象プロジェクトの保存済み PM プロファイルを使います。未指定値は各経路の既定値に従い、保存しても実行中・復元済み Session は変わりません。

## Operator デザイン言語 (SPEC-2356)

Operator Design System 採用後、gwt は editorial-industrial 系タイポグラフィ
(本文 `Mona Sans` / ディスプレイ `Hubot Sans Condensed` / 等幅 `JetBrains Mono`)
を中核とした単一の mission-control サーフェスとして再設計されました。
既定の type scale は開発時の可読性を優先し、terminal text、ID、path、
counter、密度の高い作業サーフェスを長時間でも読み取りやすくします。
一方で display typography は見出しと chrome label に限定して Operator らしさを
保ちます。Project Bar / Command Rail / Status Strip /
Hotkey Overlay / Drawer モーダル / サーフェスパネル の全クロームが
共通トークンを参照し、 2 つの旗艦テーマで提供されます:

- **Dark Operator** (Mission Control / carbon + neon) — 既定、 長時間作業向け
- **Light Operator** (Drafting Table / bone + ink) — 明るい環境向け

OS の `prefers-color-scheme` に追従しつつ、 Project Bar の **Theme** control で
`auto` / `dark` / `light` を選べます。 選択はブラウザストレージに
永続化され、 再起動後も維持されます。 xterm の端末本文は可読性のため
Dark Operator palette に固定し、開発向けに大きめの font metrics を使います。
端末 window の chrome は overall theme に追従します。
Workspace Overview と Release Notes のような Quiet Work UI サーフェスでは、
status-board レイアウト、個別 fixed overlay、本文への display font 適用を避けます。
Workspace Overview は List + Detail の作業サーフェス、Release Notes は画面の下の
版の表示から開く `gwt updates` 画面（使っている版、更新の状態、版ごとの変更点）の
一部です。このルールは SPEC-2356 と frontend UI contract
test で検証されます。
左の案内の **Report a bug** では、gwt の不具合を自分で報告できます。`akiojin/gwt` に
載る題名と本文を、伏せ字にした後の形でそのまま見せ、**Send this report** を押すまで
何も送りません（Autonomous がオンでも同じです）。**History** には、自分・担当・自動の
報告が並びます。届いたか分からない報告は、送り直す前に GitHub で確かめられます。
`prefers-reduced-motion: reduce` を有効にすると Living Telemetry
の pulse rim・Status Strip の ticking・Mission Briefing intro が静止表現に
縮退します。 `forced-colors: active` (Windows High Contrast / macOS Increase
Contrast) では system colors にフォールバックします。

### ホットキー

| 組合せ | 動作 |
| --- | --- |
| `⌘B` | Board サーフェスを focus |
| `⌘G` | Issues サーフェスを focus |
| `⌘L` | Logs サーフェスを focus |
| `⌘?` | Hotkey Overlay (cheat sheet) を toggle |
| `Esc` | 開いている Overlay / Drawer / Dropdown を閉じる |

プロジェクトのレールには **Themes**、**Issues**、**Agent history**、**Board**、**Settings**、
**Logs**、**Index**、**Env vars** が並びます。選択した画面は固定ペインに表示し、
**Split view** で必要に応じて2つ目のペインを追加できます。Status Strip は
コンテンツ領域の下に表示します。その他の操作はレールまたはホットキーから使えます。

### アクセシビリティ

すべてのモーダルダイアログ (Hotkey Overlay / Branch
Cleanup / Worktree Migration / Launch Wizard) は WAI-ARIA
dialog convention に従います。`role="dialog"` + accessible name、
`aria-modal`、open 時にフォーカスがダイアログ内へ移動し close 時に
トリガーへ戻る、Tab がダイアログ内で循環 (キーボードトラップなしの
escape)、Esc で dismiss。非同期ロード段階は `aria-busy="true"` で
スクリーンリーダーに進捗を伝えます。エラー領域は `role="alert"` で
即座に読み上げられます。WCAG 2.1 AA コントラストは両テーマの全
text/surface 組合せでテストレイヤーに pin されています。

## SPEC と runtime クイックリファレンス

- SPEC の正本: `gwt-spec` ラベル付き GitHub Issue
- Issue-backed Work Item は `gwt-execute #N` で実行します。design-required な Issue
  は implementation 前に `plan` と `tasks` が必要です。
- ローカルキャッシュ:
  `~/.gwt/cache/issues/<repo-hash>/`
- Managed agent integration files:
  `.claude/settings.local.json` と `.codex/hooks.json`
- SPEC 一覧を読む:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.list","params":{}}
JSON
```

- SPEC 全体を読む:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.read","params":{"number":1784}}
JSON
```

- セクション単位で読む:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.section","params":{"number":1784,"section":"spec"}}
JSON
```

- レビューへ渡す前に SPEC artifact を lint する: FR / AS / T 番号、Traceability
  表との整合、supersede のインライン注記、section マーカー / roundtrip の健全性を
  検査し、結果を Intake Inspection Snapshot に記録し、Finding Disposition Ledger
  を seed して reviewer checklist を出力します。critical finding があると非ゼロ
  終了します。索引が参照する欠落 comment ID と、索引外の artifact comment
  （section・part 番号付き）も報告し、内容の書き換えや削除は行いません。
  section 書き込みはホストの同じ cache を使う writer を直列化し、索引更新直前に
  最新本文と比較します。別ホスト・外部 writer・通信結果不明は保証対象外です。
  section 編集の本文には artifact マーカーを含めないでください。マーカーは
  operation が付け、マーカーを含む入力は書き込み前に拒否します。
  `issue.spec.repair` は二重マーカーを修復します。古い孤立 artifact が新しい内容へ
  引き継がれていることを確認した場合は、修復の `archive_comments` にコメント ID を
  指定できます（例: `{"number":1784,"archive_comments":[12345]}`）。本文を保存し、
  外側マーカーだけを退役します。全 part が揃った孤立グループでも、一部しか残って
  いないグループでも、`part=N/M` マーカーを扱えます。索引が参照するコメントは
  拒否します。同じ ID で再試行すると、退役済みのコメントへの書き込みを省略します。
  その後 `issue.spec.lint` を再実行し、索引の健全性を確認してください。
  見出しと区画の目次を持たない手書きの gwt-spec Issue は、section 編集を拒否します。
  修復に `wrap_body` を指定すると（例: `{"number":1784,"wrap_body":true}`）、
  既存の本文を変えずに `spec` 区画として包みます。読み返しが一致した場合だけ
  構造を残します。その後 `issue.spec.edit` で `plan` / `tasks` を保存してください。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.lint","params":{"number":1784}}
JSON
```

- 完了を宣言してよいかを判定する: 各 section が snapshot と一致する GitHub 実体
  readback を持ち、critical finding がすべて disposition 済みであることを確認します。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.inspection.complete","params":{"number":1784}}
JSON
```

## ログ

Logs サーフェスの **Project** でそのプロジェクトのイベント、**Global** で
起動時およびプロジェクトに属さない診断を表示します。プロジェクトを切り替えても、
バックグラウンド処理のログは発生元プロジェクトに残ります。

診断ログは既定で7日分を保持し、各ログディレクトリの
`gwt.log.YYYY-MM-DD` ファイルの合計を2 GiBに制限します。
`ui-trace-*.jsonl` などの他のファイルは、この上限の対象外です。
古い日付のファイルから削除し、当日分だけで上限に達した場合は、
次の完全なログ行から当日ファイルへの記録を再開します。

- アプリログ:
  `~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD`
- 起動時および共通の診断ログ:
  `~/.gwt/logs/gwt.log.YYYY-MM-DD`
- セッション状態:
  `~/.gwt/session.json`
- プロジェクト単位のワークスペース状態:
  `~/.gwt/projects/<repo-hash>/workspace.json`

### セッション履歴

gwt は最近の Session 履歴を `~/.gwt/sessions/` に保持します。台帳の初回表示時と
以後24時間以上の間隔でバックグラウンド整理を行い、起動時の復元が無効な停止済み履歴を
30日間の非活動後に削除します。保存窓、実行中の処理、復旧、未完了の作業が必要とする
Session は保護します。古い書き込み一時ファイルの残骸も整理します。
保持方針と読めない記録の扱いは
[Issue #5025](https://github.com/akiojin/gwt/issues/5025) に記載しています。

GUI と daemon は、Session 履歴と復旧情報を保持しながら、放棄された runtime namespace を
自動的に整理します。回収のタイミング・保持方針・診断については
[Issue #5384](https://github.com/akiojin/gwt/issues/5384) を参照してください。

### macOS のファイルシステム負荷と Spotlight

worktree の index watcher は、自身の macOS FSEvents stream から直下の
`target/` の子孫を除外します。監視開始後に `target/` が作られる場合にも適用されます。
親から `target` ディレクトリエントリ自体の変更通知が届く場合は、index path policy
で除外します。保証範囲はこの gwt stream であり、OS 全体の FSEvents や他アプリの
購読は停止しません。現在、この index watcher を production で起動する呼出元は
存在しないため、この除外だけで `fseventsd` 高負荷の原因を特定したとは扱いません。

既存 worktree は、**システム設定 → Spotlight → 検索のプライバシー**を開いて
その `target` ディレクトリを追加してください。新規 worktree は、最初のビルドで
`target` が作られた後に追加してください。macOS のバージョンごとの操作は
[Apple の Spotlight プライバシー設定ガイド](https://support.apple.com/en-gb/guide/mac-help/mchl1bb43b84/mac)
を参照してください。gwt が Spotlight 設定を自動変更することはありません。

gwt の診断と併せてホストの CPU 状況を確認できます。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"diagnostics.cpu","params":{}}
JSON
```

各プロセス標本の `rss_bytes` は常駐メモリのバイト数で、取得不能時は `null` です。
RSS は常駐ページを含む値で、生存中の割り当て量ではありません。
プロセス一覧は macOS と Linux の `ps` で取得します。

`host_cpu` には最新の `fseventsd` プロセス標本と、標本数・採取間隔を表示します。
macOS では1秒間隔で3回採取し、同じプロセスが全標本で CPU 100% を超えた場合に
警告します。プロセスや標本を取得できなかった場合は低負荷と断定しません。
警告は観測結果であり、特定 worktree が原因である証明ではありません。
稼働中のファイル監視利用者と Spotlight のプライバシー設定を確認してください。

Spotlight のインデックス処理そのものは Issues の snapshot から読めます。
`issue.monitor.status` の `spotlight` は `mds_stores` プロセスとその CPU 率を
列挙し、100% を超えたプロセスがある場合に `warning` を載せます。worktree が
数百規模のホストでは、この daemon がエージェント本体を上回る CPU 消費者になり、
そうでなければ「ホストが重い」としか観測できません。Spotlight の無い
プラットフォームでは、プロセスも警告も無い状態でこのブロックを返します。

## アプリ更新の適用待ち

ヘッダのバージョン表示の隣にある **Check** を押すと、その場で最新リリースを問い合わせます。
更新の有無や失敗理由を表示し、rate limit の場合は再試行可能時刻も案内します。
前回の更新で期待した版と異なる版が起動した場合は、期待版と、その再起動後に記録した版を表示し、
通常の更新ダイアログを使う **Retry update** と **Manual install** の導線を示します。

ダウンロード済みの更新は、エージェントの作業が終わるまで適用待ちになることがあります。
既存の drain は terminal convergence の15秒周期で安全条件を評価し、2回連続で静止を
確認した後、60秒の猶予を置いて適用します。
`autonomous_tuning.update_drain_notify_after_secs` は待機通知の繰り返し間隔です
（既定1800秒）。強制再起動の期限ではなく、時間経過だけでエージェントを終了しません。

`~/.gwt/logs/update-YYYY-MM-DD.log` に stage、待機・拒否理由、次の自動評価がある場合は
`next_evaluation_at` を記録します。同じ理由を毎 tick ログへ繰り返さず、プロジェクト別の
最新観測を評価ごとに更新します。観測時刻はアプリの生存保証ではありません。
アプリが停止した場合、記録された次評価時刻どおりに評価されるとは限りません。

JSON operation `release.status` の `pending_update_version` は保存済みローカルmanifestの版です。`pending_version`（remote release branchの未配信bump）とは
別の値です。payloadが消失した場合、`update_stage` は `payload_missing` となり再ダウンロードを案内します。
`update_wait` は対象版と一致する最新の待機観測、`last_apply_result` と
`last_apply_failure` は直近の適用結果を返します。`attempt` はresume marker内の回数であり、
通算試行回数ではありません。成功すると以前の失敗結果は置き換わります。
インストール失敗時には旧版のまま再起動することがあるため、再起動だけで成功と判断せず、
案内された回復操作と `observed_version` を確認してください。
適用処理中の重複要求は1回にまとめ、失敗後は明示的に再試行できます。

## 開発

### ビルド

```bash
cargo build -p gwt --bin gwt --bin gwtd
```

`browser-check` スキル（この checkout の隔離 GUI 検証）は `hook.doctor` の証跡を
読むために `jq` が `PATH` 上に必要です。gwt 自体の実行には不要です。

### 実行

```bash
cargo run -p gwt --bin gwt
```

### macOS 向け `.app` bundle

```bash
cargo install cargo-bundle
cargo bundle -p gwt --format osx
```

### テスト

```bash
cargo install cargo-nextest --locked --version 0.9.146
cargo nextest run -p gwt-core -p gwt --all-features --test-threads=1
cargo test -p gwt-core -p gwt --all-features --doc
```

nextest は各テストを別プロセスで実行し、120秒でタイムアウトしたテストを失敗として後続を継続します。doctest は rustdoc で別途実行します。

### CI スループットの計測

ローカル Git 履歴なしで、直近 50 件の completed workflow run（失敗・取消も含む）の
queue 待ちと依存スケジューリングを分けて計測できます。

```bash
python scripts/ci_throughput.py --repo akiojin/gwt --queue --save target/ci-queue.json
python scripts/ci_throughput.py --input target/ci-queue.json
```

`--before` は run 作成時刻の上限（その時刻も含む）を固定し、`--workflow test.yml` は
対象 workflow を絞ります。run 開始待ち、job 開始待ち、run 開始から job 作成までの時間（依存・
スケジューリング）を分け、各 run の最長 job も示します。job 開始待ちには concurrency
group 待ちも含まれ、API の時刻だけでは runner 容量不足と断定できません。skip・取消 job と
再実行で再利用された時刻は job 待ち時間の分布から除外します。再実行の run 開始待ちは、
作成時刻が元の attempt に属するため取得不能として扱います。

Python 3.11 以上、認証済みの `gh`、対象 PR のマージ履歴を含むローカル Git
履歴を用意し、develop の直近 25 マージを収集して入力データを保存します。

```bash
python scripts/ci_throughput.py --repo akiojin/gwt --limit 25 --save target/ci-throughput.json
python scripts/ci_throughput.py --input target/ci-throughput.json
```

収集はこの checkout で実行します（別の場所からは `--root` を指定）。不足する
履歴は先に取得してください。shallow clone は `git fetch --unshallow origin develop`
で補えます。`--before 2026-10-08T00:30:00Z` はマージ時刻の上限を固定し、
その時刻も含めます。`--workflow lint.yml` は同じ収集・再計算経路で Lint を計測します。
保存データの再計算には GitHub 接続や Git 履歴は不要です。保存済みの基準値は次で再現できます。

```bash
python scripts/ci_throughput.py --input scripts/fixtures/ci-throughput-2026-10-08.json
```

マージの収集データには、収集時点の branch protection の context / app ID と、
各最終 head の check run も保存します。`required_checks` は各必須 check のマージ前の
最新結果、成功した check の所要時間、対応する check suite の最初の job（前提 job を含む）
から最後の必須 check 完了までの時間を示します。`complete_prs` は success・neutral・skipped、
`all_success_prs` は全件 success のみを数えます。欠測・未完了は区別して表示し、完全な
標本には数えません。過去の保護設定を復元するものではありません。従来の保存データも
再計算できますが、追加した測定値は証跡不足として扱います。
check 単体の所要時間には依存処理を含みません。集約 check の短い値だけでは、
配下のテストや coverage 全体が速いことは証明できません。

JSON は PR 作成からマージまでの時間、各 PR の最終 head に対する最新成功
workflow attempt、マージあたりの base 同期回数、runner 待ち、job ごとの所要時間を
出力します。時間は分単位で、p50 は中央値、p90 は nearest-rank です。
workflow は `run_started_at` から `updated_at`、job は `started_at` から
`completed_at` を計測します。runner 待ちは依存 job のスケジューリング後の
`created_at` から `started_at` で、全 job と required job の分布を分けて示します。
欠測は取得不能として扱います。再実行で以前の実行時刻が再利用され、作成時刻が
開始時刻より後になった job は、実行時間を保持して runner 待ちを取得不能とします。

固定した 25 PR の基準値は、作成からマージまでの p50 **130.27 分**、Test attempt
の p50 **32.43 分**を再現します。base 同期は第二親が base の第一親履歴に属する
マージを数え、**115/25 = 4.6 回**です。従来の `Merge ... develop` 件名フィルターによる
**110/25 = 4.4 回**も併記し、独自件名の正当な同期 5 件との差を比較できます。

### フロントエンドの共有状態（SPEC-5016）

移行したフロントエンド domain は `web/ui-state-store.js` で immutable なデータを保持します。
受信ハンドラはモデルを更新し、各面は selector を購読して確定した snapshot を描画します。
取り外せる面では購読解除関数を保持し、DOM node と描画関数をモデルに含めません。
通知は非フォーカスの窓でも動き、focus を更新条件にしません。`subscribe` は
terminal packet を含む各更新を同期で消費します。描画用の `subscribeFrame` は初回の
選択値を即時描画し、以後は変更された selector をストアごとに 1 回の callback へ
まとめ、最新 snapshot を描画します。animation frame が停止しても 100 ms timer で
進み、購読解除や dispose 時は予約を取り消します。Usage のステータス表示・popover・
設定・Workspace 表示がこの経路を使用します。
共通の `ui-content.js` は content の型から plaintext または backend が送る型付きの
Markdown 節点木の描画を選びます。モデルへの取り込み時に host の `body_tree` を
`{ type: 'markdown_tree', nodes, body }` としてレコードの `content` に設定します。
描画側は節点を要素に写し、HTML 文字列を解析しません。各面は確定した content を `renderUiContent` に渡し、
Markdown の選択や描画関数の注入を行いません。移行対象と受け入れ条件は
[SPEC-5016](https://github.com/akiojin/gwt/issues/5016) を参照してください。

### 重量級検証の容量制御

ホスト全体の verification lease を取得するのは canonical `verify.run`
だけです。`verify.plan` で検証行列を登録し、`verify.run` で実行します。
各 Heavy コマンドの実行時に取得・解放し、Light コマンドは他の run と並行できます。
未実行の Light を先に進め、Heavy の相対順序を保ち、gwt の成果物復旧は最後に実行します。
残りの最初のコマンドの取得待機が時間切れになると、記録を置き換えず既存の記録を保持します。
途中の時間切れでは、先行コマンドの結果を未完了・非 PASS の `deferred` 記録に残します。

単一 package の library は、正のテスト名 filter があれば Light です。
Nextest の `-E 'test(=module::case)'` または
`--filterset='test(=module::case)'` も、厳密一致 filter 1 個なら対応します。
名前に使えるのは ASCII 英数字・underscore・colon です。複数の filterset、広域・複合式、
package / target の選択範囲を広げる指定は Heavy のままです。

次の短命な non-Cargo ゲートは Light として Heavy lease を取らずに実行します。

| コマンド | 資源を限定できる根拠 |
| --- | --- |
| `git diff --check`（`--cached` を含む） | 差分の空白を検査する |
| `node scripts/check-coverage-threshold.mjs <summary> <threshold> ...` | 既存の coverage JSON を読む。テストは実行しない |
| custom checker 指定のない `actionlint`、`shellcheck`、`yamllint` | workflow・shell・YAML ファイルの静的解析 |
| `taplo check`、`taplo fmt --check` | TOML の検証・書式確認 |
| `typos` | 静的な綴り検査 |

これらのゲートには local・daemon 両方で 60 秒の実行タイムアウトを設けます。
時間切れは失敗（exit 124）として診断出力を残し、そのコマンドの process tree を停止します。
診断されたコマンドを修正してから行列全体を再実行してください。
既存の markdownlint・スコープ付き Cargo の分類は従来どおりです。
unknown コマンド、script wrapper、coverage を生成する `coverage-summary.mjs`、Cargo build・
広範囲の test、headed Playwright は Heavy のままです。
`actionlint -shellcheck` / `-pyflakes` の上書き指定も任意の wrapper を起動できるため Heavy です。
bounded command は時間切れ時に加え、通常終了時にも子孫プロセスを回収します。
Node reader も実効 `NODE_OPTIONS` が空でない場合は、任意 module を preload できるため Heavy です。
明示的な `NODE_OPTIONS=` は継承オプションを無効にし、Light 分類を維持します。

再試行には同じ要求行列全体と headed E2E の指定を渡します。`verify.run` は、owner・session・
execution authority・plan content hash・source fingerprint・要求コマンドが完全一致し、
先行コマンドがすべて signal なしで成功した、有効な admission-deferred 記録だけを自動再開します。
失敗・強制終了・クラッシュ・不一致などの記録では新しく実行し、登録 plan の不一致は
引き続き `verify.plan` の再登録が必要です。再開した証跡は不変の先行記録を id/hash で参照し、
元の開始時刻とコマンドごとの headed E2E・nextest・admission 証跡を保持します。
行列全体と必要な headed Chromium の dark/light 証跡が成功するまでは Overall PASS や Ready にはなりません。
独立した worktree とビルド directory の Heavy Cargo コマンドは、上限付きの
ホスト共通 pool を利用します。既定容量は論理 CPU 8 個あたり 1 slot と
メモリ 16 GiB あたり 1 slot の小さい方で、最低 1、最大 4 です。
`~/.gwt/config.toml` で上書きできます。

```toml
[verification]
slots = 4
```

同じ worktree または実効 Cargo target directory の実行は直列化します。
共有資源を特定できない wrapper と旧 binary は全体排他を使います。
各子プロセスの一時 directory を分離し、target と一時 directory の volume ごとに
GC の空き容量閾値を残してディスク容量を予約します。
`verification.disk_budget_bytes` で実測に基づく run 単位の予算を上書きできます。
既定の予約量は各 volume で 5,904,433,337 bytes（約 5.5 GiB）です。
target と一時領域の実測増分に 20% の余裕を加えて算出しています。
volume が空でも予約量と GC の閾値を収容できない場合、`verify.run` は即時に拒否し、
対象 path、予約量、閾値、総容量、空き容量を表示します。
対象の Cargo target または `TMPDIR` をより大きな filesystem に移してください。
`verify.lease.status` は `capacity`、`running`、`available`、`slots` 内の保持者と ETA、
共通 FIFO queue を表示します。再試行前に確認してください。

非 resident 予約は最終 refresh から3分間、FIFO の優先権を保持します。
その後は verification lane の後続が、exclusive admission を要するコマンドも含めて
入場できます。status は bypass 理由を表示し、元の到着順位と期限は保存します。
同じ完全な matrix で `verify.run` を再提出すると、元の優先権を回復します。
新しい attempt は Cargo artifact 待ちに入る前に既存の deferred 予約を引き継ぎ、
古い attempt の cancel は後継の予約を削除しません。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"verify.lease.status","params":{}}
JSON
```

各 `verify.run` は admission を待つ前に試行記録を作成します。
`verify.status` で自分の最新の試行を確認し、`params.attempt_id` を渡すと
特定の試行を確認できます。JSON 出力には試行 ID、状態、中断理由、
FIFO 予約が残っているかを含みます。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"verify.status","params":{}}
JSON
```

不要になった試行は、返された ID と理由を指定して取り消します。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"verify.cancel","params":{"attempt_id":"<attempt-id>","reason":"superseded matrix"}}
JSON
```

取消には同じ project・worktree・session・execution authority が必要です。
他者の試行は `not your verification attempt` として拒否します。
対象を `interrupted` と記録し、その試行の予約だけを直ちに解放して、
所有する command tree を停止します。runner が終了した場合も予約 TTL を待たずに解放します。
中断は PASS やテスト失敗とは区別し、同じ行列を再実行すると新しい試行を開始します。
最初のコマンド開始前に取り消した場合は、以前の検証記録を保持します。

検証の子プロセスでは既定で Git の端末プロンプトと Git Credential Manager の対話を無効にします。
GUI や端末での認証入力が必要になった場合、入力を待たずにエラーを返します。
キャッシュ済みの認証情報は引き続き使用できます。

同一プロジェクトの holder が回収候補として報告された場合は、`verify.lease.release` に
`params.lease_id` と空でない `params.reason` を渡します。作業が残っていないことを
再確認してから回収します。実行中の workload は保護されるため、自分の試行は上記の取消を使います。

初回の `cargo build -p gwt --bin gwtd`、通常の Cargo build、TDD テスト、
lint、coverage、直接の headed browser 確認、pre-push 確認は verification
lease なしでそのまま実行します。完了判定には引き続き canonical な検証証跡が
必要です。

`verify.lease.status` は `holder_project_relation`（`same_project` /
`other_project` / `unknown`）、`holder_reclaim_candidate`、
`holder_intervention` を判定として返します。他プロジェクトの holder、所有者を
特定できない holder、活動を判定できない holder は
`holder_intervention: forbidden` として保護されます。観測回数を増やしても
`unknown` の holder を停止する根拠にはなりません。同一プロジェクトの回収候補または
旧 control channel だけが `canonical_release_only` になり、canonical release が状態を確認します。
他プロジェクトからの release は拒否されます。拒否を `kill` / `pkill` で迂回しないでください。

ETA には `estimated_remaining_ms_uncertain: true` が併記されます。これはバッチの
推定時間または lease TTL で、現在の進捗を測るカウンターではありません。値が不変でも
固着の証拠にはなりません。`waiter_action: wait` は canonical admission を待つのが
正しい挙動だと示します。待機列に並んでいることは holder を停止する権限になりません。

`verify.run` はコマンド開始前に未完了の記録を保存します。本体が外部終了すると、
監視プロセスが中断理由、最後に実行中だったコマンド、完了したコマンドの結果を
記録します。`execution.status` は `running`・`interrupted`・`missing_record`
を区別します。中断記録では完了や PR 作成を許可せず、再実行が必要です。
診断用の `.gwt/tmp/verify-run.json` は原子的に書き込み、マシンローカルの
trusted record を引き続き正本とします。正確な終了シグナルを観測できない場合は、
理由に `signal unknown` と記録します。

`pre-push` hook は、ワークスペースをコンパイルしない検査（SKILL.md frontmatter
の検証）だけを実行します。Rust の整形と Markdown の書式は検査しません。
Git hook は `gwtd` ではなく `git push` の配下で動くため verification lease を
取得できず、そこで重量級の Cargo ジョブを起動すると、別の worktree が lease を
保持している間にホストを飽和させてしまいます。Clippy・テスト・カバレッジ 90%
閾値は、代わりに Lint / Test / Coverage workflow が pull request ごとに強制
します。

**移行方法:** `verify.lease.acquire`、`verify.lease.hold`、
`verify.lease.extend` は holder や予約を作らずエラーを返すようになりました。
canonical 検証を囲む手動取得は `verify.run` に置き換え、通常の Cargo 操作を
囲む手動取得は削除してください。既存の旧 holder はプロセスを kill せず、
所有プロジェクトから明示的に解放できます。

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"verify.lease.release","params":{"lease_id":"<lease-id>"}}
JSON
```

lease の遷移は
`~/.gwt/runtime/verification-coordinator/lease-events.jsonl` に記録されます。
検証は専用の coordinator レーンを持ちます。semantic search と index build は
従来どおり `~/.gwt/runtime/index-coordinator` 上で相互排他（model を load する
runner は同時に 1 本）し、検証とは互いに待ち合いません。

### 性能検証の実行環境

canonical な headed E2E コマンドは計測環境も記録します。ブラウザ以外の性能検証は、
`verify.plan` と `verify.run` のコマンド項目にコマンド単位の環境変数
`GWT_VERIFY_PERFORMANCE=1` を付けます。別途起動した GUI を測る場合は、
`GWT_VERIFY_TARGET_PIDS=1234` も指定します（複数の PID はカンマ区切り）。

Windows では、検証を含む gwt pane Job の CPU hard cap が解除されたことを確認してから
計測します。canonical の全 slot と旧 verification lane が対象で、holder がいなくなると
設定された上限を復元します。プロセス優先度と pane 終了時の回収は維持します。

祖先 GUI の Job 登録がない場合、`verify.run` は GUI を再起動せず、同じ計測要求を
非表示の worker で自動的に再実行します。Windows が worker の起動時にすべての Job 外で
あることを確認してから、専用の終了時回収 Job に収容します。同じ Session・環境変数・
作業ディレクトリ・検証行列全体を保持し、一時的な文脈は現在の Windows ユーザー向けに
暗号化して転送後に削除します。この実行環境を確保できない場合は復旧を拒否し、理由を
表示します。別途指定した計測対象 GUI 自身の Job も、読み取り可能で上限がない必要があります。

コマンドの `measurement` 証跡には、対象 PID と開始時刻、観測した Job cap、
サンプリングした CPU 時間・使用率、admission 待ち時間、cap 解除待ち時間を記録します。
待ち時間は admission・事前確認の所要時間であり、OS スレッドのスケジューリング待ち時間の
推定値ではありません。runner と指定した GUI は `required_uncapped: true` とし、
それ以外の子プロセスは CPU の参考情報として通常の資源制御を維持します。
解除が必要な対象に cap が残る場合や、その環境を検査できない場合は
`ENVIRONMENT_INCOMPATIBLE` となり、完了や Ready PR の根拠にはできません。
診断された環境を修正して、登録済みの同じ検証行列を再実行してください。

### PR HEAD の検証

PR の対象ブランチを訂正するには、`pr.edit` に `params.number` と `params.base`
（例: `develop`）を渡します。base だけの更新も可能で、既存の編集権限チェックを
適用します。誤った PR を取り下げるには、`pr.close` に `params.number` と任意の
`params.comment` を渡します。コメントを指定すると閉鎖前に記録し、記録に失敗した
場合は PR を開いたままにします。close はブランチを保持し、実装変更の権限や
検証証跡がない状態でも利用できます。

`pr.head_check` に `params.base`（例: `develop`）と任意の `params.head` を渡すと、
PR の作成・編集をせずに、正本の PASS 済み検証記録と live remote HEAD を比較できます。
JSON の診断には record ID、検証済み/remote/base の SHA、product commit/file、local
検証の freshness が含まれます。base 同期のみと判定されても stale な証跡は更新しません。
記録が欠落・未完了・失敗・破損している場合は unprovable を返します。

Ready PR の作成前に、`pr.create` は live remote branch と `verify.run` に記録された
HEAD を比較します。応答と PR 本文には、両方の SHA、base の SHA、比較結果が残ります。
`.gwt/` 内の bookkeeping と base 同期のみの先行は許可します。検証済み履歴と対象
base に含まれない commit が product file を変更していれば、後で revert されていても
拒否します。merge による追加の source 変更も拒否します。remote 履歴を取得できない
場合や比較を証明できない場合は、Ready を許可しません。

拒否文は product commit と file を列挙します。記載された remote branch を fetch し、
`git merge --ff-only <remote-head-sha>` で local branch を FF した後、変更範囲に対応する
検証行列を `verify.plan` に登録し、`verify.run` で再検証してください。PASS 後に
`pr.create` を再試行します。local が分岐している場合は FF の前に履歴を整合させます。

既存 PR の `pr.view` は、本文に保持された検証 SHA と現在の remote HEAD を比較し、
drift を報告します。現在の branch に対応する旧 PR は PASS 済み local 検証記録を
参照し、証跡がなければ unknown を表示します。診断を永続化するには、比較結果を
`pr.comment`（`params.number` と
`params.body`）または owner Issue の `issue.comment` に記録します。PR の表示だけでは
本文を変更せず、現在の HEAD が検証済みであるとも認定しません。

### GitHub API 予算

gwt が発行する `gh` 呼び出しは、全マシン・全 worktree・全エージェントで
1 つの GitHub アカウント予算を共有します。`pr.list` の inventory は
cache-first で、`~/.gwt/projects/<hash>/pr-inventory-cache.json` の
スナップショットが 5 分間は GitHub に触れずに応答します。一括クエリは軽量で、
`statusCheckRollup` / `body` は変更のあった PR だけ個別に取得します。判断に
ライブ状態が必要なときだけ `params.refresh:true` を渡し、重いフィールドは
`params.include`（`["checks","body"]`、既定は `["checks"]`）で選びます。応答には
`source` / `cache_age_secs` / `throttled` / `github_calls` に加え、
`hydrated`（個別取得に成功したPR数）と `skipped_unchanged`（ライブ読み取りで変更なしと判定したPR数、キャッシュ応答では0）が含まれ、予算が
予備域を下回ると最後のスナップショットが返り `throttled` に理由が入ります。

変更のない Draft / CI 未起動 PR の空チェック結果は、スナップショットの期限後も再利用します。
`updatedAt` または head commit が変わると再取得し、実行中のチェックは既定で10分ごとに再取得します。
個別取得は同時最大5件、1回の読み取りで最大30件です。`~/.gwt/config.toml` で
それぞれの間隔を独立して設定できます（0を指定するとその待ち時間を無効にします）。

```toml
[pr_inventory]
cache_ttl_secs = 300
checks_refresh_secs = 600
```

予算の観測は無料エンドポイントで行います:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"github.budget","params":{}}
JSON
```

応答には GitHub が報告する primary window（`graphql` / `core`）、分あたりの
secondary limit のローカル推定（GitHub は公開しないため、このマシンの
`~/.gwt/github-budget/` の spawn ledger から近似）、最新の rate-limit 拒否、
そして定期読み取りが今受ける間引き判定が含まれます。

source 内訳には、継続ページも含めて `issue-cache.refresh` や
`issue-monitor.queued-issues` などの呼び出し元名が表示されます。Monitor の
キャッシュ更新に失敗した場合、一般一覧の取得済みページを既存の15分の期限内で再利用します。
キュー一覧と明示的な更新は、引き続きリモートから取得します。

### リリース手順

配布物が変わる `develop` への push ごとに、RC（リリース候補）が公開されます。
**Release** ワークフローがそのコミットに `vX.Y.Z-rc.N` のタグを付け、正式
リリースと同じ資産を GitHub のプレリリースへ上げます。`X.Y.Z` は次の正式
リリースの版番号、`N` はその版番号の RC の連番です。仕様ファイルだけを変える
push では RC を出しません。

正式リリースは、最新の RC の昇格として作ります。Prepare Release は、その RC が
公開済みで `develop` を覆っているときだけ始まります。拒否された場合は、最新の
`develop` push の Release 実行が終わるのを待って、もう一度起動します。

リリースは GitHub Actions の **Prepare Release** ワークフロー（Actions →
`Prepare Release` → `Run workflow`）で起動します。CI が `develop` を対象に
バージョン更新・`CHANGELOG` 再生成後、その develop commit を固定した
`release/vX.Y.Z → main` の Release PR を作成します。以降 develop へ着地しても
release head とその CI は変わりません。ローカルで `develop` に切り替えずにどのブランチからでも
リリースできます。`bump` 入力は `auto`（既定）/ `patch` / `minor` / `major`。
`auto` がメジャーになることはありません。コミットの breaking marker は
Release PR 本文に列挙されるだけで、メジャー昇格は `major` を明示した場合のみです。
Release PR は Draft で作られます。内容を確認して Ready にすると、必須 CI の成功後に
自動でマージされ、`main` 側でリリース
パイプライン（タグ・GitHub Release・各プラットフォームのバイナリ）が走り
ます。リリース復旧手順は `.claude/commands/release.md` にあります。

Release PR の本文は参照専用です。配信した Issue は裸の `#N` 参照で列挙し、
closing keyword は書きません。`main` は default branch なので、そこに
`Closes #N` があると受け入れ基準が未消化の Issue まで閉じてしまうためです。
Issue の決着は work ブランチが `develop` に merge された時点で行われます
（前述）。merge 後は `release.yml` が `scripts/release_close_guard.py` を実行し、
Release PR の merge 自体が閉じた Issue を reopen してマーカー付きコメントを残します。

### Release Asset Contract

```bash
node scripts/test_release_assets.cjs
```

### Frontend Bundle Contract

```bash
bash scripts/check-frontend-bundle.sh
```

### Release Flow Checks

```bash
bash scripts/check-release-flow.sh
```

### Lint

```bash
cargo clippy --all-targets --all-features -- -D warnings
```

## プロジェクト構成

```text
├── Cargo.toml          # ワークスペース設定
├── crates/
│   ├── gwt/            # Desktop GUI + WebView server + CLI dispatch
│   ├── gwt-core/       # コアライブラリ
│   └── gwt-github/     # GitHub Issue SPEC cache / update layer
└── scripts/            # リリース、検証、メンテナンス用スクリプト
```

## SPEC

詳細仕様は `gwt-spec` ラベル付き GitHub Issue にあります。ローカルキャッシュ経由で
JSON operation `issue.spec.read` を使って確認できます。

## ライセンス

MIT
