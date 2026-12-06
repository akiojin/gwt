# Issue #8106: プロジェクト switch（P03）の計測証跡

体感経路 P03（`route:project.switch`）の改善前後の実測。完了条件は
[`docs/perf/README.md`](../README.md) §1、経路の定義は SPEC #3820 の `inventory` section に従う。

- 起点: `/p/<A>` から `/p/<B>` へのページ遷移の開始（ブラウザの navigation start）。
- 終点: 遷移先で最初の workspace 描画に続く 2 回目の animation frame。フロントエンドが
  `startup_first_frame`（`project_switch: true`）で報告し、backend が `route:project.switch` に記録する。
- バジェット: `PerfRoute::ProjectSwitch` → `ui_response_ms`（既定 100ms）。値は変えていない。

## 原因

control の 1 回の切替を、ページ内の Resource Timing と WebSocket の時刻で分解した
（空のプロジェクトへの切替、他プロセスの影響が小さいサンプル）。「変更後」の列は
Project 用の接続だけを先に開く形で採取した。Hub 用も先に開く現在の形では分解し直していない。

| 時刻 ms | control | 変更後 |
|---:|---|---|
| 0〜25 | HTML と CSS の取得・解析 | 同じ。並行して `app.js` の取得と Project 接続を開始 |
| 16 | — | Project 接続が open、`frontend_ready` を送信 |
| 33 | — | `workspace_state` を受信（ページ側で保持） |
| 30〜57 | `app.js` と依存 module の取得・評価 | 12〜50 に前倒し |
| 57 | Hub / Project の WebSocket を生成 | 保持していた接続を `app.js` が引き継ぐ |
| 70 | Project 接続が open | — |
| 100 | `workspace_state` を受信 | — |
| 110〜130 | 描画と 2 frame | 56〜69 |

原因は 2 つあった。

1. 全アセットを `Cache-Control: no-store` で配信していた。切替はページ遷移なので、
   毎回 95 リクエスト・3,147,761 バイトを取得し直し、module を解析し直していた。
2. Project 用の WebSocket は `app.js` の評価が終わってから開いていた。
   接続と最初の `workspace_state` の往復（約 45ms）が、アセットの読み込みと直列になっていた。

## 変更

- アセットに内容由来の ETag を付け、`Cache-Control` を `no-cache` にした。
  一致する `If-None-Match` には本文なしの `304` を返す。ブラウザは毎回再検証するので、
  新しい build の内容は次のリクエストで必ず反映される（`no-store` の目的は保つ）。
- `/p/<key>` では head のインラインスクリプトが `app.js` を `modulepreload` し、
  Hub 用、Project 用の順に WebSocket を開いて、それぞれ `frontend_ready` を送る。
  `app.js` は最初の接続としてそれらを 1 回だけ引き継ぎ、保持されたメッセージを順に処理する。
  閉じている、または別の Project の接続は破棄して従来どおり自分で開く。
  接続の生成順（Hub → Project）と `hub_state` → `workspace_state` の到着順は変更前と同じ。

採用しなかった案:

- 全 module を `Link: rel=modulepreload` で先読みする案は、95 件の再検証が CSS と
  WebSocket の取得を遅らせ、`workspace_state` の受信が 33ms から 55〜70ms に後退したため戻した。
- JS / CSS の再検証を無くす案（有効期限付きの配信）は、実験で P03 が変わらなかった
  （dark / light 4 実行の p95 82.3〜87.2ms。再検証ありの通常の実行と同じ）ため採用していない。
- Project 用の接続だけを先に開く形（r3〜r10 の treatment）は、E2E の fixture が前提とする
  接続の生成順を変えてしまい、PR の WebView E2E が 228 件失敗したため、Hub 用も先に開く形に改めた。

## 計測方法

- driver: `crates/gwt/playwright/tests/route-inventory-live.spec.ts` の
  `SPEC #3820 route budget gate`（`GWT_PLAYWRIGHT_ROUTE_BUDGET_GATE=1`）。fresh HOME の
  隔離インスタンスを起動し、headed Chromium で操作する。
- fixture: 空の Project と、Shell を 20 個開いた Project の 2 つ。両者の間を 20 回切り替える
  （各 Project へ 10 回ずつ）。SPEC #3820 の暫定値（`docs/perf/issue-3820/`）と同じ負荷。
- control: `origin/develop` `5ca319b763` の `target/debug/gwt` / `gwtd`。
  treatment: 同じ commit に本変更を加えた debug build。driver は両者で同一。
- 順序: 1 ラウンドは control dark → treatment dark → control light → treatment light。
  同じ host で交互に実行し、各実行の開始時刻と load average を記録した。
- host: macOS 27.2.1、Apple M5 Max、gwt 9.184.0。r3〜r10 は 2026-12-06T01:22Z〜02:02Z、
  r11〜r13 は 03:17Z〜03:30Z。
- 負荷: 他の agent の build と検証が同じ host で動いていた。各実行の開始時の
  load average（1 分値）は r3 で 12〜21、r4〜r10 で 5〜12、r11〜r13 で 4〜9（`runs.txt`）。
  1 分値は実行中の短い負荷の山を表さない。
- 値は `route:project.switch` の perf log サンプル。p50 / p95 は nearest-rank。
  集計は `python3 docs/perf/issue-8106/summarize.py`。

### 判定データの決め方

ラウンドごとに p95 が大きく割れるため、都合の良いラウンドを選ばないよう、判定に使う
ラウンドを実行前に Board で宣言した（2026-12-06）。配送する変更の判定データは r11〜r13。
r3〜r10 は Project 用の接続だけを先に開く旧 treatment の計測で、参考として残す
（当時は r8〜r10 を判定データとして宣言していた）。

## 結果

### AC-1 の表（判定データ r11〜r13）

| 条件 | 対象 SHA / version | host・OS | fixture・負荷 | n | p50 ms | p95 ms | 最悪 ms | 成功/失敗の内訳 | 外部 API 消費量 |
|---|---|---|---|---:|---:|---:|---:|---|---|
| control | `5ca319b763` / 9.184.0 debug | Apple M5 Max・macOS 27.2.1 | 空 Project ⇄ Shell 20 個、開始時 load average 4〜9 | 120 | 99.6 | 131.9 | 161.6 | 120 操作 / 120 記録 | なし（localhost の 95 リクエスト・3,147,761 バイト / 切替） |
| treatment | `5ca319b763` + 本変更 / 9.184.0 debug | 同上 | 同上 | 120 | 75.6 | 104.5 | 121.0 | 120 操作 / 120 記録 | なし（localhost の再検証 27,600 バイト / 切替） |

### ラウンド別

| 実行 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| control r11 | 40 | 109.6 | 135.3 | 161.6 |
| control r12 | 40 | 90.3 | 108.6 | 114.6 |
| control r13 | 40 | 91.8 | 110.1 | 125.9 |
| treatment r11 | 40 | 79.6 | 110.3 | 121.0 |
| treatment r12 | 40 | 68.0 | 87.1 | 88.7 |
| treatment r13 | 40 | 74.7 | 87.7 | 92.5 |

テーマ別の 6 実行では、r11 dark だけが p50 88.7 / p95 114.0ms で、残りの 5 実行は
p50 66.6〜74.7 / p95 85.1〜88.3ms だった。

### 切替先ごとの内訳（判定データ）

| 条件・切替先 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| control、空の Project へ | 60 | 86.3 | 105.0 | 116.0 |
| control、Shell 20 個の Project へ | 60 | 107.4 | 135.1 | 161.6 |
| treatment、空の Project へ | 60 | 63.1 | 75.6 | 93.3 |
| treatment、Shell 20 個の Project へ | 60 | 84.7 | 108.3 | 121.0 |

### 旧 treatment（Project 用の接続だけを先に開く形、r3〜r10）

| 実行 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| control r8〜r10 | 120 | 113.7 | 153.3 | 163.4 |
| 旧 treatment r8〜r10 | 120 | 69.5 | 99.8 | 111.9 |
| control r3〜r7（負荷が高い） | 200 | 123.7 | 196.2 | 419.3 |
| 旧 treatment r3〜r7（負荷が高い） | 200 | 80.9 | 188.2 | 513.8 |
| control r3〜r10 | 320 | 117.6 | 189.3 | 419.3 |
| 旧 treatment r3〜r10 | 320 | 75.8 | 167.9 | 513.8 |

ラウンド別の値は `summarize.py` の出力にある。

## 判定

- **AC-2: 未達。** 判定データの treatment の pooled p95 は 104.5ms（予算 100ms）で、4.5ms 超えた。
  control の 131.9ms からは 27.4ms（21%）短い。p50 は 99.6ms → 75.6ms。
- **空の Project への切替は予算内**（p95 75.6ms）。超えるのは Shell 20 個の Project への切替
  （p95 108.3ms）。
- **ラウンド間の差が大きい。** r12・r13 は単独では p95 87ms 台、r11 は 110.3ms。
  旧 treatment の r8〜r10 は 99.8ms だった。負荷の高い r3・r4 では 188〜354ms。
  同じ時間帯の control も同じ向きに動いており、他プロセスとの CPU 競合の影響が大きい。
- **残っている時間は Shell の数に比例する部分。** Shell 20 個の Project への切替は、
  空の Project より p50 で約 22ms 遅い。最初の workspace 描画が、表示されない window も含めて
  xterm を 20 個同期的に `open` するためで（CPU profile で `createTerminalRuntime` →
  xterm `open`）、本変更では触れていない。端末の出力とスナップショットの処理に関わるため、
  別の変更として扱う。予算を満たすには、この部分の改善が要る。

## 回帰の防止（AC-3）

CI の `SPEC #3820 route budget gate`（`test.yml` の `Gate in-budget perf routes in both themes`）に
P03 の切替 20 回を追加し、遅さの原因だった仕組みを毎回判定する。

- 切替 1 回で取得する JS / CSS が 256 KiB 未満であること（control 3,147,761 バイト、変更後 27,600 バイト）。
- Project 用の WebSocket が、文書の解析中（module が動く前）に生成されること。
  当初は「`app.js` の受信完了より前」で判定したが、再検証された `app.js` は接続の生成と
  0.1ms 差で届くことがあり、CI で 1 回逆転して失敗したため、決定的な条件に替えた。

P03 の所要時間は同じ実行で採取し、CI のログに 1 行出力する
（`P03 route:project.switch <theme> (observed, not judged): …`）。判定には使わない。
経路が予算を満たしておらず、共有 CI runner では値が大きく違うため
（PR #8223 の CI 実行で p50 338〜340ms、p95 436〜437ms）。
切替ごとの値を含む証跡（`route-budget-gate-<theme>`）はテスト結果に添付されるが、
CI が成果物として保存するのは job が失敗した時だけ。

意図的に劣化させた実装での RED: control のバイナリ（`5ca319b763`）で同じ gate を実行すると、
`switches that downloaded their assets again` で失敗する（20 回すべて 3,147,761 バイト）。
接続の条件も 20 回すべて満たさない（生成は文書の解析後）。r3〜r13 の control 22 実行は
すべて FAIL、treatment 22 実行はすべて PASS だった（接続の条件は当時の形での判定）。

## ファイル

- `r<N>-<control|treatment>-<dark|light>.json`: gate の証跡。`path: "P03"` の要素が
  `samples_ms`（切替順。偶数番目が空の Project、奇数番目が Shell 20 個の Project）と、
  切替ごとの `transferred_bytes` / `socket_ms` / `app_js_ms` を持つ
  （`socket_while_parsing` は r13 より後に追加した項目で、これらのファイルには無い）。
- `runs.txt`: 各実行の開始時刻、load average、gate の結果。
- `summarize.py`: 上の表の集計。
