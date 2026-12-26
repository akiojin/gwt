# gwt の GUI に React の画面を追加する

[React 移行仕様](../specs/gui/gui-react-rendering-migration.md) に沿って、既存画面の一部を React が管理する「島」に置き換える手順です。最小の例は、ワークスペースの読み込み失敗を表示し、再試行を受け付ける通知です。

## 通知を例に描画の流れを追う

1. [受信側](../crates/gwt/web/workspace-state-notice.js) は通知を受け取ると、ストアの `update` で状態を置き換えます。受信処理から DOM を書き換えたり、コンポーネントへ直接イベントを転送したりしません。
2. [WorkspaceStateNotice](../crates/gwt/web-react/src/surfaces/WorkspaceStateNotice.jsx) は通知を購読し、値がなければ `null`、あれば警告と Retry ボタンを返します。
3. Retry は `send` で再読み込みを要求します。クリックだけで警告を消すと、再試行にも失敗したときに原因を追えません。通知の表示はストアの値に従います。

## 新しい島を登録する

1. `crates/gwt/web-react/src/surfaces/` に JSX ファイルを作り、ストアと操作用コールバックを props で受け取ります。既存の状態が使える場合は同じストアを渡し、描画用のコピーを持たせません。
2. [島の一覧](../crates/gwt/web-react/src/islands/index.js) にコンポーネントを import し、`islands` に一意の名前で登録します。通知の登録名は `workspace-state-notice` です。
3. `crates/gwt/web/` 側から `./react/islands.js` の `createIslandContainer(parent)` で専用の要素を作り、`mountIsland(name, container, props)` を一度呼びます。既存の兄弟要素はコンテナの外に残します。
4. 状態変更はストアに書き込みます。ストア自体や操作用コールバックを差し替える場合は、マウント時の戻り値の `update(next)` に次の props 一式を渡します。画面を破棄するときはコンテナを外す前に `unmount()` を呼びます。
   ページの島は、すべて [1つの React の根](../crates/gwt/web-react/src/islands/PageRoot.jsx) から描かれます。島が置かれる要素はページ側が持ち、1つの島の失敗はその島だけを空にして報告されます。画面ごとに `createRoot` を呼ばないでください。
5. 置き換えた描画関数と描画専用の購読を削除します。ほかに利用者がいる処理は残します。許可リストは空になったので、新しい画面は最初から React で作ります。

## 購読のタイミングを選ぶ

[useStoreSelector](../crates/gwt/web-react/src/store/useStoreSelector.js) の第 2 引数は、状態から表示に必要な値を選ぶ関数です。モジュール直下で定義するか、引数に依存する場合はメモ化して、レンダーごとに購読し直すのを避けます。選択結果の比較には `Object.is` が使われるため、内容が同じでも毎回新しい配列やオブジェクトを返すと再描画されます。

- 操作直後に反映する値には `useStoreSelector(store, select)` を使います。
- フレーム単位にまとめられる値には通知と同じ `useStoreSelector(store, selectNotice, { frame: true })` を使います。テストでは予約したフレームを進めてから表示を検査します。

## 外部ライブラリが DOM を操作するとき

[MountPoint](../crates/gwt/web-react/src/hosts/MountPoint.jsx) は、ほかの画面が自分を置く場所を渡す小さなホストです。React は空の要素とその ref を管理し、渡された側はその内側だけを使います。同じ子要素を JSX からも描画すると次の更新で内容が失われます。

端末のように内部状態を持つ部品では、初期化とデータ更新を分けます。マウント時にインスタンスを作って ref に保持し、更新時はその API に差分を渡します。解除関数でイベント購読とインスタンスを解放します。再描画のたびにキーを変えたり、本文の例のように子要素を置き換えたりすると、選択範囲やスクロール位置が失われます。

## バンドルを再生成して検査する

Node.js 22、npm、Bun を用意し、リポジトリのルートから実行します。描画契約のテストは専用のスクリプトが一時ディレクトリに acorn などをインストールします。生成した `crates/gwt/web/react/islands.js` は Rust バイナリに埋め込まれるので、ソースと同じコミットに含めます。Rust だけを組み立てる人は Node を用意しなくて構いません。

生成物は、ソース1ファイルにつき1つの読める塊を、パスの順に並べたものです。塊の中身はそのソースだけで決まるので、別々のソースを変えた枝は、生成物でもぶつからずに合わさります。ぶつかった時（同じソースを変えた時や、並びの同じ場所に新しいファイルを足した時）は、ソースを直してから作り直します。生成物の中身を手で合わせる必要はありません。

```sh
npm ci --prefix crates/gwt/web-react --ignore-scripts
node crates/gwt/web-react/build.mjs
node --test crates/gwt/web-react/__tests__/use-store-selector.test.mjs
bash scripts/run-node-tests-with-linkedom.sh crates/gwt/web/__tests__/pull-render-contract.test.mjs
node scripts/check-frontend-deps.mjs
bash scripts/check-frontend-build.sh
```

対象画面の既存テストで初回表示、更新、操作、破棄を確認します。GUI 変更時は対象の Playwright テストを `verify.run` の `headed_e2e_commands` にも指定し、実 Chromium の dark と light で表示と操作を確認します。コンソールエラーとページエラーがともに 0 件であることを記録します。

### 検査が失敗したら

- **ビルドの不一致**。最後のスクリプトは一時領域で 2 回ビルドします。両者が一致して手元の生成物だけ違う場合は上記の先頭 2 コマンドで再生成し、差分を確認します。2 回の結果が異なる場合は生成処理への時刻や絶対パスの混入を調べます。
- **描画の違反**。報告されたファイルの DOM 操作を JSX または専用ホストに移します。`scripts/react-migration-allowlist.json` に移行済みの面を戻さず、古い項目が指摘された場合は削除します。
- **依存関係の違反**。検査が示した依存名とロックファイルの差分を照合し、ポリシーを満たす版に更新するか不要な依存を外します。再インストール後にバンドルと検査結果の両方を確認します。
