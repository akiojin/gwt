# Issue #8108 計測証跡

P14（Work 更新、`gwtd:workspace.update`）の改善の計測証跡を置く。
完了条件は [`docs/perf/README.md`](../README.md) §1、原因側の計測と配分は
[`docs/perf/issue-8111/README.md`](../issue-8111/README.md) にある。

## 1. 状態（2026-12-06）

| AC | 状態 | 根拠 |
|---|---|---|
| AC-1 改善前後の実測 | 未達 | 経路全体（gwtd の operation 実行区間）の control / treatment は未測定。本書の値は Host の適用処理だけ |
| AC-2 バジェット達成 | 未達 | Host の適用処理だけで p95 1,583.7 ms（バジェット 500 ms） |
| AC-3 回帰テスト | 未達 | バジェットを満たした経路が無い。§2 の読み込み回数のテストは、時間の回帰テストではない |
| AC-4 inventory 更新 | 未達 | 改善後の経路全体の値が無い |

残る時間の大半は `works.json` の保存で、#8111 が担当する（§3）。

## 2. commit 直前の再検証で `works.json` を読み直さない

Host の `workspace.update` 適用は、`works.json` 全体を 3 回読んでいた。

| 回 | 場所 | lock |
|---|---|---|
| 1 | 対象 Work の解決 | 取得前 |
| 2 | transaction の開始 | 取得後 |
| 3 | commit 直前の再検証 | 取得後 |

3 回目は、2 回目と同じ lock の中で同じファイルを読み直していた。transaction は 2 回目に読んだ
current projection と Work 一覧を再検証に渡しているので、再検証はそれを使う。
Session ledger、runtime、Git の再検証は従来どおり毎回読み直す。渡された状態を使うのは、
再検証で解決した project-state root が transaction の root と一致する場合だけで、
一致しない場合は従来どおりディスクから読む。

### 回帰テスト

`issue_8108_workspace_update_revalidates_against_the_locked_work_items`
（`crates/gwt/src/agent_project_state.rs`）が、1 回の適用で記録される `projection_load` の
回数を 2 と固定する。壁時計には依存しない。

| 実装 | 結果 |
|---|---|
| 変更前（origin/develop `5ca319b763`） | RED（`left: 3, right: 2`） |
| 変更後 | GREEN |

### 実測（Host の適用処理）

| 条件 | 対象 SHA / version | host・OS | fixture・負荷 | n | p50 ms | p95 ms | 最悪 ms | 成功/失敗の内訳 | 外部 API 消費量 |
|---|---|---|---|---:|---:|---:|---:|---|---|
| control | origin/develop `5ca319b763` 相当（再検証で読み直す） | Apple M5 Max、macOS 27.2.1 | 下記 | 20 | 1183.1 | 1675.8 | 1720.5 | 20/0 | なし |
| treatment | control + 本変更 | 同上 | 同上 | 20 | 1115.8 | 1583.7 | 1645.9 | 20/0 | なし |

同じ測定の `projection_load`（1 回の適用の合計）:

| 条件 | 回数 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|---:|
| control | 3 | 20 | 123.7 | 166.0 | 176.3 |
| treatment | 2 | 20 | 84.6 | 120.9 | 127.9 |

- 測った区間は Host が呼ぶ適用処理（`host_apply` に当たる）で、P14 の経路全体ではない。
  gwtd 側の処理と bridge の往復を含まない。
- fixture は合成 projection で、`works.json` 70.0 MB（Work 2,701 件、inline event 約 47,000 件）。
  #8111 の合成 fixture と同じ件数だが、close proof に継承 identity を足していないため、
  保存は #8111 §5 の値より短い。実データでは測っていない。
- release build の同じ binary で、再検証の読み直しを切り替えて control と treatment を
  1 回ずつ交互に 22 巡実行し、最初の 2 巡を除いた。status を変えない summary の更新。
  切り替えと測定のコードは測定用の一時的なもので、配送していない。
- 負荷は未統制。他の agent の build が同時に動いており、測定前後の load average は 8〜25 だった。
  18 巡目以降は両条件とも遅くなっている（最悪値はこの区間）。
- p50 / p95 は nearest-rank。

適用全体は p50 で 67.3 ms（5.7%）短くなった。読み込みの差は p50 で 39.1 ms で、
残りの差は測定のばらつきの範囲にある。

## 3. 残る時間の所在

treatment の 1 回の適用の内訳（代表値）は、保存 約 700 ms、transaction marker 約 90 ms、
読み込み 約 85 ms（2 回）だった。残りは Session ledger と Git の検証などである。

- 保存と marker は `works.json` 全体の decode・hash・serialize で、Work の件数に比例する。
  #8111 の AC-2 が対象とし、close proof の段階 2（PR #8218）の後も保存だけでバジェットを超える
  （#8111 §6）。
- 読み込みの残り 2 回（対象の解決と transaction の開始）と、gwtd 側の 1 回は、
  `works.json` を全体で読む形のままでは外せない。
- このため P14 のバジェット達成は、#8111 の `works.json` の全体読み書きの変更を前提とする。
  その変更が配送された後に、経路全体の control / treatment を測り直して AC-1〜AC-4 を判定する。
