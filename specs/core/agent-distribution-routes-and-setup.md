---
id: agent-distribution-routes-and-setup
title: 配布経路とセットアップ — エージェント配布の正規経路・セットアップ手順・配布物検証
area: core
version: 8
revision: 1
status: current
depends_on:
  - tools-and-accounts
issues:
  - 3864
supersedes_issues:
  - 3864
---

# 配布経路とセットアップ — エージェント配布の正規経路・セットアップ手順・配布物検証

> 転記注記: 原典は Issue #3864 のコメント格納型 SPEC（spec=コメント ID 5502609215、作成 2026-09-02、最終更新 2026-09-06）。原典の題名は「SPEC: エージェント配布経路の抽象化とセットアップ導線の一般化」。FR-001〜FR-023 は原典の ID と文面を保持し、原典 AC-1〜AC-14 を番号順に AC-001〜AC-014 へ対応づけて原典の文面で転記した（原典のチェック欄は持ち越さない）。現在の原典では AC-1〜AC-14 の 14 件すべてがチェック済みである。原典の「背景」は目的と対象範囲へ、「Out of Scope (v1)」は対象外へ、「ユビキタス言語」は用語へ、「Primary User Story」と「Acceptance Scenarios」1〜6 は振る舞いへ、「成功基準」と「Related Artifacts」の Reference は設計へ、「Related Artifacts」の残りは依存仕様へ転記した。原典に独立した非機能要件の節はないため「なし」と明記する。状態注記: Issue は completed でクローズ（2026-09-06）。

## 目的と対象範囲

> 変更注記（v4、2026-12-25）：GitHub Copilot の配布が変わったことと、押した時だけ入れることを反映した。ツールごとの公式の方法の一覧は specs/core/tools-and-accounts.md の「設計」に置く。

gwt が扱う 9 つの builtin エージェントのうち、実用に耐えるのは Claude Code と Codex の 2 つに偏っている。2026-09-01 にユーザー実機（gwt v9.84.0 / macOS arm64）で Antigravity CLI・OpenCode・OpenClaw の起動失敗が連続して報告され、調査の結果それらが単発の不具合ではなく、配布経路の表現とインストール検出という共通の構造的欠落に由来することが判明した。

第一の欠落は、実行時に最新版を取得する経路が npm パッケージ名（`BuiltinAgentDescriptor::package_name: Option<&str>`）でしか表現できないことである。`package_name: None` の Antigravity CLI・OpenClaw・Hermes Agent・GitHub Copilot の 4 つは、未インストール時に例外なく `No supported npm fallback is available.` で起動不能になる。しかし実際にはこれらにも配布経路は存在する。Antigravity は Google 公式の curl インストーラ（README.md に記載済み）、OpenClaw は npm 上の正規パッケージと Homebrew、Copilot は `gh extension install` である。npm 以外を表現できないことが、経路の不在として現れている。

第二の欠落はより深刻で、インストール検出が production で一度も実行されていない。`load_agent_options()` が `build_agent_options(Vec::new(), …)` と空の検出結果を渡しており、`AgentDetector::detect_all()` / `detect_by_command()` は production からの呼び出し元が存在しない。`build_version_options()` は引数 `_is_installed` を未使用として捨て、無条件で `Installed` を選択肢の先頭に積む。UI 側も全 builtin に `available: true` をハードコードしている。その結果 `installed` は検出結果ではなく単なる選択肢ラベルに退化しており、一つもインストールされていない環境でも 9 つすべてが等しく選択可能に見える。ユーザーが遭遇した `Antigravity CLI installed runner failed its health check` は、この退化したラベルをエラー文言に埋め込んだものである。

第三に、救済のための導線が既に存在するのに到達できない。`launch_errors.rs` には `agy` と `opencode` 専用のインストール案内テーブルが用意されているが、発火条件が PTY spawn への到達を要求するため、preflight のヘルスチェックで先に失敗する今回の経路では一度も表示されない。同様に、未設定時のセットアップ起動ボタンは OpenCode にのみ実装されており、Hermes はテキストのヒントだけ、他は何も無い。

ユーザーの裁定は「全エージェントに Installed と latest の両方が存在すべき」「配布経路は npm/bun に固執しない」「実行時 latest が使えない事前インストールタイプは全てにセットアップ導線を用意する」である。本仕様はこの 3 点を満たすための再設計を扱う。

## 対象外

- Gemini CLI (legacy) に関するあらゆる変更。
- OpenCode の npm runner がネイティブバイナリを bun のスクリプト引数として渡す不具合の修正（#3857 が担当）。本仕様は配布経路の表現を扱い、解決後の exec 方法は扱わない。
- OpenClaw の `tui --local` がバナー出力後に終了する不具合の調査と修正（#3859 が担当）。本仕様は OpenClaw の配布経路配線までを扱う。
- Hermes の起動オプションを選択式にする作業（#3863 が担当）。
- Usage 未対応プロバイダーへの Usage 拡張。
- カスタムエージェント（`~/.gwt/settings.toml` の `customCodingAgents`）への配布経路概念の適用。

## 用語

- **配布経路 (distribution route)**: エージェントの実行ファイルを入手する手段。npm パッケージ、Homebrew formula、`gh extension`、公式インストーラ（curl）、および「経路なし」を区別する。従来の `package_name: Option<&str>` を置き換える概念。
- **Installed**: PATH 上に存在する実行ファイルを直接起動するモード。本仕様以前は検出結果と無関係な選択肢ラベルに退化していた。
- **latest**: 起動のたびに配布経路から最新版を取得して実行するモード。従来は npm パッケージを持つエージェントに限られていた。
- **事前インストールタイプ**: 実行時 latest が成立せず、起動前にインストールを済ませておく必要があるエージェント。
- **セットアップ導線 (setup affordance)**: 起動ウィザード上から、対象エージェントのインストールまたは初期設定を実行できる操作。OpenCode の「Run OpenCode setup」が唯一の既存実装。
- **preflight**: PTY spawn の前に実行されるランナー解決とヘルスチェック。`crates/gwt-agent/src/prepare.rs` が担う。
- **squat パッケージ**: 名前だけを占有した実体のない npm パッケージ。Antigravity の名前で 3 件存在し、参照してはならない。

## 振る舞い

Primary User Story（原典）: gwt のユーザーが起動ウィザードでエージェントを選ぶとき、そのエージェントが自分の環境で実際に起動できるかどうかを選ぶ前に知りたい。起動できない場合は、何をすれば使えるようになるのかをウィザード上で提示され、可能ならその場でセットアップを実行したい。現状は 9 つすべてが等しく選択可能に見えたうえで、実行して初めて回復手段のない失敗に突き当たる。

- シナリオ 1（原典 Acceptance Scenario 1、未インストールかつ latest 不可）: Antigravity CLI が PATH に無い環境で起動ウィザードを開くと、`Installed` が選択可能な状態として提示されない。代わりに未インストールであることと、README に記載の公式 curl インストーラによるセットアップ導線が表示される。起動を試みても `Launch failed before PTY started` には至らない。
- シナリオ 2（同 2、未インストールだが latest 可）: OpenClaw が PATH に無い環境で、npm 上の正規パッケージ `openclaw` を用いた latest 経路が選択肢に現れ、選択すると TUI まで起動する。
- シナリオ 3（同 3、インストール済み）: OpenClaw が Homebrew でインストール済みの環境では `Installed` が選択可能として提示され、検出されたバージョンが表示される。
- シナリオ 4（同 4、セットアップ導線の一般化）: 事前インストールタイプ（Antigravity CLI / Hermes Agent / GitHub Copilot）のいずれについても、未インストールまたは未設定のときに起動ウィザード上へセットアップ導線が表示される。OpenCode 専用だった機構がエージェント非依存になっている。
- シナリオ 5（同 5、squat パッケージの排除）: Antigravity CLI の配布経路として npm が選択されることは無く、npm 上の同名パッケージが参照されない。
- シナリオ 6（同 6、対象外の不変）: Gemini CLI (legacy) の選択肢と起動挙動が本変更の前後で変わらない。

## 機能要件

- **FR-001**: `BuiltinAgentDescriptor` の配布経路表現を、npm パッケージ / Homebrew formula / `gh extension` / 公式インストーラ / 経路なし を区別できる型へ置き換える。
- **FR-002**: `AgentDetector` によるインストール検出を production の起動ウィザード経路から実際に実行し、その結果を選択肢の生成に渡す。
- **FR-003**: `build_version_options()` は検出結果を反映し、実行ファイルが解決できないエージェントに `Installed` を提示しない。（読み替え、2026-12-25：版の一覧（`build_version_options()`）は無くなった。入っていないツールを「入っている」と見せない、という定めだけが有効。FR-1921-L1・FR-1921-L6）
- **FR-004**: 起動ウィザードの `available` は実検出結果から導出し、ハードコードしない。
- **FR-005**: 事前インストールタイプのすべてのエージェントについて、未インストール時に起動ウィザード上へセットアップ導線を表示する。
- **FR-006**: セットアップ導線はエージェント非依存の機構として実装し、対象エージェントの追加が descriptor の記述だけで完結する。
- **FR-007**: セットアップ導線は初期設定に加えてインストールの実行も対象とする。
- **FR-008**: 既存のインストール案内テーブルを削除せず、preflight 段階の失敗でも発火するよう条件を修正する。
- **FR-009**: OpenClaw の配布経路として npm 上の正規パッケージ `openclaw` を配線する。（2026-12-29 追記：gwt が入れる時は、提供元のインストーラーを使う。中で同じパッケージを入れる。tools-and-accounts の FR-041）（2026-12-25 のオーナー決定で廃止：Hermes Agent、OpenClaw、OpenCode を対応ツールから外した。後継は specs/core/tools-and-accounts.md の FR-043）
- **FR-010**: Antigravity CLI の配布経路を公式インストーラとして表現し、npm を配布経路に採用しない。同名 npm パッケージが squat であり参照禁止である旨をコード上に記述する。
- **FR-011**: Hermes Agent の配布経路として第三者の非公式 npm パッケージを既定で採用しない。（2026-12-25 のオーナー決定で廃止：Hermes Agent、OpenClaw、OpenCode を対応ツールから外した。後継は specs/core/tools-and-accounts.md の FR-043）
- **FR-012**: GitHub Copilot の配布経路を `gh extension` として表現する。（2026-12-25 のオーナー決定で一部置き換え：`gh extension` での提供は終わった。Copilot CLI の npm パッケージ `@github/copilot` で入れ、起動は今までどおり `gh copilot` を使う。後継は specs/core/tools-and-accounts.md の FR-011）
- **FR-013**: 起動前に「Installed が使えるか」「latest が使えるか」「どちらも使えずセットアップが必要か」のいずれかが確定し、ユーザーに提示される。
- **FR-014**: Gemini CLI (legacy) を本対応の対象から除外し、既存の選択肢と起動挙動を変更しない。
- **FR-015**: 事前インストール済みの実行ファイルが解決でき、かつそのエージェントが自己更新機構を持つ場合、gwt は `Installed` を既定の起動経路として選択する。実行時 latest（bunx / npx 等）は、実行ファイルが解決できない場合のフォールバックとする。（一部置き換え、2026-12-25 に明記：起動の経路を選ぶ部分は廃止済み。入っている実行ファイルを使うことは有効。bunx・npx の経路は FR-1921-L2 で削除と決まったが、実装には一部残っている。削除せず明記して残す）
- **FR-016**: `BuiltinAgentDescriptor` に「そのエージェントが自己更新機構を持つか」を記述できるようにし、FR-015 の既定選択をハードコードではなく descriptor から導出する。
- **FR-017**: `Installed` 経路で起動する場合、gwt はそのエージェントの自己更新を阻害する環境変数・引数を設定しない。設定が必要な場合は、自己更新への影響が無いことを根拠付きで記述する。（2026-12-29 追記：本人が版を固定したツール（tools-and-accounts の FR-040）は例外とし、固定した写しを始める時だけ自己更新を止める。固定していないツールでは今までどおり止めない。）
- **FR-018**: どの経路（`Installed` / 実行時 latest / セットアップ要）で起動したかと、その選択理由を Launch Wizard と session record の双方から判別できる。
- **FR-019**: セットアップはユーザーの明示操作を必須としない。起動ウィザードでエージェントを選択した時点で未セットアップかつ自動セットアップ可能であれば、セットアップを自動的に開始する。進行状況と結果はウィザード上に提示し、失敗時は FR-005 の明示的なセットアップ導線へフォールバックする。（2026-12-25 のオーナー決定で置き換え：「実行環境」をやめて「アカウント」に戻した。後継は specs/core/tools-and-accounts.md の FR-013。削除せず明記して残す）
- **FR-020**: FR-019 の自動セットアップは、ネットワーク到達不可・権限不足・ユーザーによる中断のいずれでも起動フロー全体を失敗させない。セットアップ不成立時は実行時 latest 経路またはセットアップ要の提示へ縮退する。
- **FR-021**: 版数選択は `Installed` / 実行時 latest の二択に縮退させない。`build_version_options()` が返す具体版数（キャッシュ済みの過去バージョン等）を選べる状態を維持する。最新版が不安定で一時的に旧版へ退避する運用を、gwt 側の設計で塞がない。（廃止済み、2026-12-25 に明記：版の選択は撤去した（ユーザー裁定 2026-09-28、specs/core/agent-management.md FR-1921-L1）。gwt は、解決できた実行ファイルをそのまま起動する。古い版を選ぶ・固定する操作は無い。削除せず明記して残す）
- **FR-022**: ユーザーが具体版数を明示選択した場合、その選択は FR-015 の既定選択より優先される。自己更新機構を持つエージェントであっても、明示選択された版数が自己更新で上書きされないことを保証する。保証できない配布経路では、その旨をユーザーに提示したうえで選択させる。（廃止済み、2026-12-25 に明記：版の選択は撤去した（ユーザー裁定 2026-09-28、specs/core/agent-management.md FR-1921-L1）。gwt は、解決できた実行ファイルをそのまま起動する。古い版を選ぶ・固定する操作は無い。削除せず明記して残す）
- **FR-023**: FR-022 の版数固定は一時的な運用であることを前提とし、固定中であることと固定を解除する導線を Launch Wizard 上に提示する。固定が無期限に忘れ去られる状態を作らない。（廃止済み、2026-12-25 に明記：版の選択は撤去した（ユーザー裁定 2026-09-28、specs/core/agent-management.md FR-1921-L1）。gwt は、解決できた実行ファイルをそのまま起動する。古い版を選ぶ・固定する操作は無い。削除せず明記して残す）
- **FR-024**: gwt が入れる、更新する操作は、本人が別の方法で入れた同じツールを上書きしない。Grok Build の npm のパッケージは、入れる時に `~/.grok/bin` のものを自分の版に替えるので、そこに Grok のインストーラーが置いたものがある時は npm を動かさず、理由と次にすることを出す。前に npm が替えた後でも、インストーラーの取った物（`~/.grok/downloads`）が残っていれば同じとする。（2026-12-29 追記：Grok Build を入れる時は npm を使わなくなった。npm で入れた物の更新では、この決まりが今も生きる。2 つある時は、どのツールも更新しない。tools-and-accounts の FR-041）

## 受け入れ基準

- **AC-001**: `BuiltinAgentDescriptor` が npm / Homebrew / gh extension / 公式インストーラ / 経路なし を区別できることをユニットテストで検証する（FR-001）。（検証方法：原典 AC-1）
- **AC-002**: production の起動ウィザード経路から `AgentDetector` が実行され、空の検出結果が渡されないことをテストで検証する（FR-002）。（検証方法：原典 AC-2）
- **AC-003**: 実行ファイルが解決できないエージェントに `Installed` が提示されないことを検証し、`build_version_options()` が無条件に `Installed` を積む既存テストを新仕様へ置き換える（FR-003）。（検証方法：原典 AC-3）（読み替え、2026-12-25：版の一覧（`build_version_options()`）は無くなった。入っていないツールを「入っている」と見せない、という定めだけが有効。FR-1921-L1・FR-1921-L6）
- **AC-004**: 起動ウィザードの `available` が実検出結果から導出され、ハードコードが残っていないことを検証する（FR-004）。（検証方法：原典 AC-4）
- **AC-005**: Antigravity CLI / Hermes Agent / GitHub Copilot のすべてで、未インストール時にセットアップ導線が表示されることを検証する（FR-005）。（検証方法：原典 AC-5）（2026-12-25 のオーナー決定で一部廃止：Hermes Agent は対応ツールではない）
- **AC-006**: セットアップ導線がエージェント非依存であることを、テスト用エージェントを 1 つ追加して個別分岐を書かずに導線が出ることで検証する（FR-006 / FR-007）。（検証方法：原典 AC-6）
- **AC-007**: 既存のインストール案内が preflight 段階の失敗でも発火することを検証する（FR-008）。（検証方法：原典 AC-7）
- **AC-008**: OpenClaw が PATH に無い環境で latest 経路により起動できることを検証する（FR-009）。（検証方法：原典 AC-8）（廃止、2026-12-27 に明記：起動のたびに最新版を取り寄せる経路は無い。入れてあるツールだけを起動し、入っていないツールは設定で入れてから使う。specs/core/agent-management.md FR-1921-L1・FR-1921-L2）
- **AC-009**: Antigravity CLI の配布経路に npm が採用されておらず、squat 参照禁止の記述が存在することを検証する（FR-010）。（検証方法：原典 AC-9）
- **AC-010**: Hermes Agent の既定の配布経路に第三者の非公式パッケージが含まれないことを検証する（FR-011）。（検証方法：原典 AC-10）（2026-12-25 のオーナー決定で廃止：Hermes Agent、OpenClaw、OpenCode を対応ツールから外した。後継は specs/core/tools-and-accounts.md の FR-043）
- **AC-011**: GitHub Copilot の配布経路が `gh extension` として表現されることを検証する（FR-012）。（検証方法：原典 AC-11）（2026-12-25 のオーナー決定で一部置き換え：経路は npm とする。後継は specs/core/tools-and-accounts.md の AC-006）
- **AC-012**: `agy` と `openclaw` を PATH から外した状態で起動ウィザードを開き、`Installed` が出ないこととセットアップ導線が出ることを実ブラウザ E2E（Playwright）で確認する（FR-013）。（検証方法：原典 AC-12）（一部置き換え、2026-12-27 に明記：起動の画面に、入っていないツールの入れ方を出す部分は廃止。起動の画面には入っているツールだけを出し、入れる操作は設定に置く。入っていないツールを「入っている」と見せないことは有効。specs/core/agent-management.md FR-1921-L6・FR-1921-L9）
- **AC-013**: Gemini CLI (legacy) の選択肢と起動挙動が変更されていないことを既存テストで確認する（FR-014）。（検証方法：原典 AC-13）（廃止、2026-12-27 に明記：Gemini CLI は、組み込みのツールから外した。保存した設定に名前が残っていても、知らせを出して読み飛ばす。specs/core/agent-management.md の「Issue #4660」の節）
- **AC-014**: `cargo test --workspace` と `cargo clippy --all-targets --all-features -- -D warnings` と `cargo doc --workspace -D warnings` が GREEN。（検証方法：原典 AC-14）
- **AC-015**: `~/.grok/bin` に Grok のインストーラーが置いたものがある時、Grok Build を入れる操作も、npm で入れたものの更新も、npm を動かさず、理由が出る。npm が置いたものだけの時は、今までどおり動く。（検証方法：自動テスト）（FR-024）（2026-12-29 追記：入れる操作は公式のインストーラーだけになったので、npm の更新の部分だけが有効）

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

なし。原典の Related Artifacts に記録された関連は次のとおり。

- Owner SPEC: #1921（エージェント管理 — 検出・起動ウィザード・カスタムエージェント・バージョンキャッシュ）
- 取り込み対象: #3160（Hermes "Run Hermes setup" in-pane launcher — 本仕様の FR-005 / FR-006 で解消する）
- 前身: #3861（plain Issue として起票したが design-required と判断し本仕様へ移行。close 済み）
- 関連 Issue: #3857（OpenCode exec）/ #3858（Antigravity の誤 installed 判定）/ #3859（OpenClaw 起動失敗）

## 設計

成功基準（原典）:

- `cargo test --workspace` が GREEN。
- `cargo clippy --all-targets --all-features -- -D warnings` が GREEN。
- `cargo doc --workspace -D warnings` が GREEN。
- `cargo fmt --check` が GREEN。
- `agy` と `openclaw` を PATH から外した状態で起動ウィザードを開き、`Installed` が提示されずセットアップ導線が表示されることを実ブラウザ E2E（Playwright）で確認できる。
- OpenClaw が PATH に無い環境で latest 経路により TUI まで起動する。

参照箇所（原典 Related Artifacts の Reference）:

- `crates/gwt-agent/src/types.rs`（descriptor）/ `crates/gwt-agent/src/detect.rs`（デッドコード化した検出）/ `crates/gwt-agent/src/version_cache.rs`（`_is_installed`）/ `crates/gwt-agent/src/prepare.rs`（preflight）/ `crates/gwt/src/launch_wizard/options.rs`（`available` ハードコード）/ `crates/gwt/src/app_runtime/launch_errors.rs`（インストール案内テーブル）/ `crates/gwt/web/launch-wizard-surface.js`（セットアップ導線）
- `README.md` / `README.ja.md`（Antigravity の公式インストール手順）

原典の spec コメントに、これ以外の設計（plan・data-model・contracts）の記述はない。

## 変更履歴

- v8 r1（2026-12-29、オーナー決定 2026-12-25）：意味変更。対応から外した OpenClaw と Hermes Agent の配布の決まりを廃止とした（FR-009・FR-011・AC-010）。
- v1 r1（2026-12-04）：初版。Issue #3864 から転記（#8148 第10弾）。
- v2 r1（2026-12-08、#8149）：機能要件・受け入れ基準ほかを原典（Issue #3864 のコメント 5502609215）から転記し直した。v1 の文面は、番号は原典と同じだが内容が原典と異なっていた（FR-001〜FR-023 と AC-001〜AC-014 の全件、および目的・対象外・用語・振る舞い・設計。v1 は主題を「skill・hook・guidance 等の配布物の配布」としていたが、原典の主題はエージェント実行ファイルの配布経路・インストール検出・セットアップ導線・版数選択である）。
- v3 r1（2026-12-25、#8149）：意味変更。版の選択の撤去（2026-09-28）に合わせ、FR-003・FR-015・FR-021〜FR-023、AC-003 に、廃止・読み替えを明記した。
- v4 r1（2026-12-25、#7007、#8149）：意味変更。GitHub Copilot の経路を npm に改め（FR-012・AC-011）、選んだだけで入れる動き（FR-019）を廃止した。
- v4 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 3 件に、置き換えの印を付けた（AC-008、AC-012、AC-013）。元の文面は変えていない。
- v5 r1（2026-12-29）：意味変更。別の方法で入れた Grok Build を、npm で上書きしない決まりを足した（FR-024・AC-015）。
- v6 r1（2026-12-29、オーナーの発言）：意味変更。版を固定したツールを FR-017 の例外にした（tools-and-accounts の FR-040）。
- v7 r1（2026-12-29、オーナーの発言）：意味変更。入れ方をツールごとに公式の 1 つだけにしたこと（tools-and-accounts の FR-041）を、FR-009・FR-024・AC-015 に明記した。
