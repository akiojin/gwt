# Issue #6943: 画面の作り直しの前と後の速さを比べる

[React 移行の仕様](../../../specs/gui/gui-react-rendering-migration.md) の AC-6 は、端末入力から表示までの遅延と、
更新が続くときの CPU が、移行の前より悪くなっていないことを求める。この文書は、その測り方と基準の版を決める。

## 基準の版

- **前**: 新しい画面の枠（PR #9057）が develop に入る直前の commit。その PR の merge commit の第1親
  （`git rev-parse <merge commit>^1`）。
- **後**: 移行を終えたと判断する commit。途中で確かめるときは、その時点の develop。

前の版はいつでも組み立て直せるので、画面の変更を待たせない。前と後は**同じ機械で、同じ日に、続けて**測る。
別の日や別の機械の値とは比べない（`docs/perf/issue-3820` の 2026-11-28 の値も、参考にとどめる）。

## 測るもの

| 値 | 測る道具 | 1回の長さ |
|---|---|---|
| P07 入力を送ってから次の入力が映るまで | `terminal-latency-inventory-live.spec.ts` | 数分 |
| P17 端末の出力が届いてから描かれるまで | 同上 | 同上 |
| P18 スクロールの操作から画面が動くまで | 同上 | 同上 |
| 更新が続くときの、gwt 本体の CPU、画面の 50 ms を超える処理の合計時間、反映までの時間、画面のメモリー | `scripts/measure-pull-render.mjs`（席5つ） | 30分 × 前後 |

どちらも、使い捨ての HOME で別の gwt を立ち上げる。ふだん使っている gwt と席には触らない。

## 手順

1. 前と後の commit を、それぞれ別の worktree に出し、`cargo build -p gwt --bin gwt --bin gwtd` で組み立てる。
2. ほかの重い作業が無いときに始める。電源につなぎ、画面の電源が切れないようにする。
3. P07、P17、P18 を、前、後、前、後の順に、各 30 回測る。条件と環境変数は
   [`docs/perf/issue-3820/README.md`](../issue-3820/README.md) の「P07 / P17 / P18 terminal 系」と同じにし、
   `GWT_PERF_INVENTORY_SAMPLES=30` を付ける。
4. 更新が続くときの CPU を測る。前の worktree で 1 行目、後の worktree で 2 行目を実行する。

   ```sh
   node scripts/measure-pull-render.mjs --mode before --out /tmp/6943-before.json --contains-5335 yes
   node scripts/measure-pull-render.mjs --mode after --baseline /tmp/6943-before.json --out /tmp/6943-after.json --contains-5335 yes
   ```

   先に `--mode smoke --seconds 10` で、道具がその版で動くことを確かめる。
5. 結果の JSON と、commit、OS、機種、採取した時刻をこのフォルダーに置き、下の表を埋める。

後の版で端末の場所（`.workspace-window` など）が変わり、道具が端末を見つけられないときは、測る区間を変えずに
セレクターだけを直し、直した道具で前の版も測り直す。

## 判定

- P07、P17、P18: 後の p95 が、前の p95 の 1.1 倍か、前の p95 に 5 ms を足した値の、大きい方を超えない。
- gwt 本体の CPU: 後の平均が、前の平均の 1.1 倍か、前の平均に 1 ポイントを足した値の、大きい方を超えない。
- 画面の 50 ms を超える処理: 後の合計時間が、前の合計の 1.1 倍を超えない。画面のプロセスの CPU は道具が
  直接測らないので、画面側の重さはこの値で見る。
- 超えたときは、前後をもう一度ずつ測る。2 回とも超えたら悪くなったと判断し、AC-6 を満たさないものとして直す。

## 結果

まだ測っていない。

| 値 | 前 | 後 | 判定 |
|---|---:|---:|---|
| P07 p95 ms | | | |
| P17 p95 ms | | | |
| P18 p95 ms | | | |
| gwt 本体の CPU 平均 % | | | |
| 画面の 50 ms を超える処理の合計 ms | | | |
