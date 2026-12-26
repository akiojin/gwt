# gwt の設計の決まり

gwt を直す時に守る設計の技法と、してはいけない形の一覧。gwt は、担当を始める時にこの一覧を渡し、取り込む前の独立レビューでもこの一覧で点検する（仕様: [design-phase-agent](../specs/monitor/design-phase-agent.md) の FR-010〜FR-016）。

- 見出しの番号（DC-1 など）が項目の名前。見出しのすぐ下の段落が決まりで、残りは説明。
- 守れない時は、Issue の「設計判断」の節に、番号と理由と代わりの案を先に書く。
- 決まりを変える時は、この文書の変更も同じ PR に入れる。
- 項目を読むには `design.catalog.read`、Issue の設計が足りているかを見るには `design.check` を使う。

### DC-1: 画面は1つの状態から描く

画面は1つの状態から描き、受信や操作は状態だけを変える。描く所は、状態を読みに行く。

Playbook: state-model

- 禁止: socket で受けた値を、その場で DOM に書く。同じ状態を2か所に持ち、手でそろえる。
- 良い例: `crates/gwt/web/ui-state-store.js` の `createUiStateStore`。
- 機械の検査: `crates/gwt/web/__tests__/pull-render-contract.test.mjs`（仕様 [frontend-shared-state-model](../specs/core/frontend-shared-state-model.md) の FR-006）。

### DC-2: 外の世界は渡してもらう

ファイル、GitHub、プロセス、時刻、環境変数、HOME は、渡された境界を通して使う。core の中から直接は触らない。

Playbook: ports-and-adapters

- 禁止: core で環境変数や HOME を直接読む。試験から本物の HOME に書く（#4072、#5339）。
- 良い例: `crates/gwt-github/src/client.rs` の `IssueClient` と、試験用の `crates/gwt-github/src/client/fake.rs`。時刻を引数で受ける `crates/gwt-decisions/src/work.rs`。
- 機械の検査: `crates/gwt-core/tests/test_hygiene_test.rs`。今ある読み取りは `domain_env_baseline.txt` に数を書き、減らすだけにする。

### DC-3: 部品は下の層だけを使う

crate は、自分より下の層の crate だけを使う。下から、決まりと形式、gwt-core、外の道具1つずつ、gwt-agent、gwt の順。

- 禁止: gwt-core から GitHub、Git、画面の crate を使う。同じ層の crate どうしが使い合う。
- 良い例: `crates/gwt-decisions`。決めることだけを持ち、ほかの crate を使わない。
- 機械の検査: `crates/gwt-core/tests/crate_layers_test.rs`。

### DC-4: 保存する物の持ち主は1つ

保存する物は、1つのモジュールだけが読み書きする。形式、鍵、古い形からの移し替えも、そこが持つ。

Playbook: persistence-boundary

- 禁止: 別の所で同じファイルを読み解く。読めないファイルを空とみなして、空で上書きする。
- 良い例: `crates/gwt-records/src/store.rs`、`crates/gwt/web/notification-storage.js`。

### DC-5: 始まりと終わりがある物は、状態を1つの型にする

始まり、待ち、失敗、終わりのある物は、状態を1つの型で持つ。変えてよいかは1か所で決め、だめな時は理由を返す。

Playbook: state-machine

- 禁止: いくつもの真偽値の組み合わせで状態を表す。ボタンごとに、押してよいかを書く。
- 良い例: `crates/gwt-decisions/src/work.rs` の `Phase`。

### DC-6: 失敗は伝え、やり直しは限る

失敗は、何をしていた時かを付けて返す。やり直すのは、時間がたてば直る失敗だけ。待つ時間を伸ばし、回数の上限で止めて、人に見える形にする。同じ操作が2回届いても、結果は1回分にする。

Playbook: idempotent-commands

- 禁止: 失敗を黙って捨てる。上限の無いやり直し。やり直すたびに新しい操作の番号を作る。
- 良い例: `crates/gwt-core/src/project_execution_policy.rs` の `operation_id`、`crates/gwt-lanes/src/errand.rs`。

### DC-7: 増える物には上限を付ける

記録、履歴、キュー、控えには、数か大きさの上限を付け、入らない分をどうするかを決めて伝える。人が作った物は、断りなく消さない。

Playbook: bounded-buffers

- 禁止: 増えるだけのファイルや配列。変わるたびに、増えていくファイルを全部読み直す。
- 良い例: `crates/gwt-core/src/logging/writer.rs`、`crates/gwt/web/notification-center.js` の `maxRetained`。

### DC-8: 知らせの抜けに気づく

状態を知らせで送る時は、増えるだけの番号を付ける。受ける側は、古い番号を捨て、抜けを見つけたら全部を読み直す。

Playbook: event-resync

- 禁止: 知らせが必ず順に届くことを当てにする。変わっていない値を、決まった間隔で送り直す。
- 良い例: `crates/gwt/web/project-execution-policy-model.js`、`crates/gwt/src/mobile_transport.rs` の `MobileResync`。
