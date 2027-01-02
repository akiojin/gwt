# Issue #8105 計測証跡（P01 起動）

体感経路 P01（process entry → canvas ready、`route:startup`）の計測証跡を置く。
完了条件は [`docs/perf/README.md`](../README.md) §1 に従う。

## 1. 原因

`route:startup` は、process entry から、project ページの frontend が最初に
surfaces ready（`startup_auto_resume_ready`）を報告するまでの経過時間を記録していた。
gwt は起動時にブラウザを開かない。tray に常駐し、ページを開くのは人の操作である。
そのため sample は、人がページを開くまで gwt を放置した時間を含んでいた。

共有 perf log の 2026-12-05 17:16Z の起動（v9.184.0、macOS）の内訳:

| 時点（process entry からの ms） | 内容 |
|---:|---|
| 106 | tray ready |
| 6,733 | backend 側の surface ready（ブラウザなしで進む復元） |
| 139,983 | ブラウザの navigation 開始 |
| 140,870 | `route:startup` の記録（navigation から 887 ms 後） |

同じ log の `route:startup` は 119,642 / 138,700 / 140,870 / 378,185 / 13,593,528 ms で、
いずれも navigation 開始までの放置時間が値の大半を占める。
Issue が挙げた暫定 p95（14.6 秒、196 秒）も同じ母集団である。

## 2. 変更

route の値から「gwt が開ける状態になった時点から、ready を報告したページの navigation 開始まで」を除く。

- frontend は ready の報告に、そのページの navigation 開始からの経過時間（`navigation_ms`）を付ける。
- backend は、tray の生成を終えた時点（tray なしの起動では URL 公開後の同じ箇所）を「開ける状態」として記録し、
  `gwt::perf::route::startup_route_wait` で上の区間を差し引く。
- 次の場合は差し引かず、従来どおり process entry からの全経過時間を記録する:
  `navigation_ms` が無い・不正、開ける状態になる前に navigation が始まっていた
  （再起動をまたいで開いていたタブの再接続を含む）。
- バジェット値（`DEFAULT_STARTUP_BUDGET_MS`）と route の終点は変えていない。

記録される値は「process entry → 開ける状態」と「navigation 開始 → surfaces ready」の和になる。
人が遅れて開いた場合、その間に進んだ backend の復元は値に入らない。
開いた直後の待ち時間に復元が影響するかどうかは、§3 の「公開直後に開く」条件で測る。

## 3. 実測（control / treatment）

- 経路の区間: process entry → `route:startup` の記録（project ページの surfaces ready）。値は各 process の perf log から読む。
- 対象: control は origin/develop `5ca319b763`、treatment は control に本変更を加えた作業ツリー。どちらも release build。
- host・OS: Apple M5 Max（18 core）、macOS 27.2.1。他の agent と build が同時に稼働（負荷は未統制、表の load average は各実行開始時の 1 分値の範囲）。
- fixture: 実行ごとに新しい HOME。project は linked worktree を 3 つ持つ remote なしの repository 1 つ。
  復元する window なし、PM と Issues は無効、GitHub token なし。`--no-tray --no-open` で起動する。
- 操作: headed Chromium（Playwright 1.65.1）で `/p/<project>` を開く。URL の公開を 5 ms 間隔で監視し、
  公開直後に開く条件と、公開から 20 秒後に開く条件を測った。
- control と treatment は 1 回ずつ交互に実行した。dark / light を半数ずつ。p50 / p95 は nearest-rank。
- 2026-12-06 測定。全 60 回で console error と page error は 0 件。

| 条件 | 対象 SHA / version | host・OS | fixture・負荷 | n | p50 ms | p95 ms | 最悪 ms | 成功/失敗の内訳 | 外部 API 消費量 |
|---|---|---|---|---:|---:|---:|---:|---|---|
| control（公開直後に開く） | `5ca319b763`、release | 上記 | 上記、load 12.3〜16.3 | 20 | 779.8 | 1102.4 | 1248.5 | 20/0 | なし |
| treatment（公開直後に開く） | control + 本変更、release | 上記 | 上記、load 12.3〜16.9 | 20 | 611.7 | 1083.4 | 1126.3 | 20/0 | なし |
| control（20 秒後に開く） | `5ca319b763`、release | 上記 | 上記、load 6.9〜20.7 | 10 | 20359.8 | 20528.6 | 20528.6 | 10/0 | なし |
| treatment（20 秒後に開く） | control + 本変更、release | 上記 | 上記、load 7.5〜19.4 | 10 | 305.9 | 592.2 | 592.2 | 10/0 | なし |

- control は開くまでの時間がそのまま値に乗る（20 秒後に開くと p95 20,528.6 ms）。
  treatment は開く時点によらずバジェット（3,000 ms）内に収まる。
- 公開直後に開く条件では control もバジェット内である。この fixture では、起動処理そのものは予算を超えていない。
  treatment の値が control より小さいのは、URL の公開から navigation 開始までの数十 ms を除くためである。

raw data: [`p01-open-immediately.jsonl`](p01-open-immediately.jsonl)、
[`p01-open-after-20s.jsonl`](p01-open-after-20s.jsonl)。driver: [`p01-startup.mjs`](p01-startup.mjs)。

### 測っていないもの

- 実データ（`works.json` 約 53 MB、復元する window あり）での「公開直後に開く」条件は測っていない。
  実データの project を隔離インスタンスで開くと、起動時の generation reaper や orphan worktree の整理が
  稼働中の本番インスタンスと同じ repository を操作するためである。
  本番の perf log では backend 側の surface ready が 2.3〜6.7 秒かかった起動があり、
  その起動で人が tray ready の直後にページを開いた場合の待ち時間は未測定である。
  変更後は、その場合の値が `route:startup` にそのまま記録される。
- tray ありの起動（tray の生成を含む「開ける状態」までの時間）は測っていない。本番の記録では tray ready は 106 ms だった。
- Windows / Linux は測っていない。

## 4. 回帰テスト（AC-3）

`crates/gwt/tests/perf_regression_test.rs`（CI の `runtime_tests`）に 2 件を追加した。

- `startup_route_excludes_the_time_gwt_waited_for_a_page_to_be_opened`:
  開ける状態まで 150 ms、navigation から ready まで 900 ms の起動を、放置 0 / 120 / 140 / 380 秒で評価し、
  値が 1,050 ms のままでバジェット超過と判定されないことを確かめる。
- `startup_route_keeps_slow_and_unattributable_time`: navigation から 5 秒かかる起動が超過のまま記録されること、
  §2 の「差し引かない場合」が全経過時間を返すことを確かめる。

意図的な劣化: `startup_route_wait` が従来どおり全経過時間を返すようにすると、2 件とも RED になる
（`left alone for 120s: the route must stay at 1050ms, got 121050ms`）。元に戻すと 2 件とも PASS する。

perf_regression_test.rs の方針（#3699）に合わせ、CI では実時間を測らず、route の値の決め方を決定的に検査する。
実時間の値は §3 の driver で測り直せる。

## 5. 再現手順

```text
cargo build --release -p gwt --bin gwt
cargo build -p gwt --bin gwtd
GWT_PLAYWRIGHT_NODE_MODULES="${TMPDIR:-/tmp}/gwt-playwright-1.65.1/node_modules" \
  node docs/perf/issue-8105/p01-startup.mjs "$PWD/target/debug/gwtd" out.jsonl 20 0 \
  "control=<control の gwt>" "treatment=$PWD/target/release/gwt"
```

4 番目の引数が、URL の公開からページを開くまでの待ち時間（ms）である。
ブラウザは headless で起動する。§3 の測定で使った `P01_HEADED=1` は、今は起動前に断られる（#9937）。
Playwright は `scripts/run-visual-tests.sh` が導入する `gwt-playwright-<version>` を使う。

## 6. SPEC #3820 inventory（AC-4）

2026-12-06 に SPEC #3820 の `inventory` section を更新した。

- P01 起動 の行: 現在値を treatment の「公開直後に開く」条件（p50 611.7 / p95 1083.4 / 最悪 1126.3 ms、n=20）にし、
  状態を controlled local PASS にした。終点の列に、除く区間を書き加えた。
- 末尾に「Issue #8105: P01 の計測境界の修正（2026-12-06）」を追加した。原因、§3 の 4 条件の値、未測定の項目、
  2026-12-06 より前の P01 の値が放置時間を含む母集団であることを記録した。
