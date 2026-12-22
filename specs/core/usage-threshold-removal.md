---
id: usage-threshold-removal
title: usage_threshold_percent の撤去（GUI / JSON 操作 / 観測面 / prefs）
area: core
version: 2
revision: 1
status: current
depends_on:
  - launch-profile-candidate-pool
issues:
  - 4922
supersedes_issues:
  - 4922
---

# usage_threshold_percent の撤去（GUI / JSON 操作 / 観測面 / prefs）

> 転記注記: 原典は Issue #4922 の本文格納型 SPEC（spec=本文、plan=コメント ID 5955390647）。原典は FR を持たず対象列挙と AC-1〜AC-6 で構成されるため、転記時に FR-001〜FR-008 を付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。原典 AC-1〜AC-6 を AC-001〜AC-006 へ対応づけた（原典のチェック欄は持ち越さない。原典では全件チェック済み）。本文末尾の tasks 成果物と配送精算記録は転記対象外。状態注記: Issue は完了クローズ（配送は #5628 が owner、PR #5718 で着地）。

## 目的と対象範囲

\#4908 の裁定（ユーザー指示 2026-10-02:「閾値とか不要でレートリミットがかかった時点で切り替えて下さい」）により、provider 切り替えは使用率のしきい値ではなく拒否の観測そのもので起きるようになった。`select_launch_profile` から `usage`／`threshold_percent` 引数が削除され、しきい値による降格と `limit_reached` 除外が無くなるため、`usage_threshold_percent` はどこからも読まれない設定になる。本仕様は、その死んだ設定を GUI・JSON 操作・観測面・prefs の全表面から撤去し、「設定できるが何も起きない」面を利用者に誤認させないことを定める。撤去対象は次の 4 面である。

```text
GUI            Settings の「Usage threshold (%)」入力欄
JSON operation issue.monitor.profiles.set の params.usage_threshold_percent
観測面          issue.monitor.status / issue.monitor.profiles の usage_threshold_percent
保存            prefs の launch_usage_threshold 系キー
```

## 対象外

- provider ごとの使用率の表示（`provider_usage`）。#4908 で追加され観測として有用なので残す
- 切り替えロジックそのもの（#4908 の範囲。本仕様は #4908 の PR が着地してから着手する。着地前に消すと、まだ生きている経路を壊す）
- SPEC #2970 の usage 表示の再設計

## 用語

- **旧キー**: prefs に残っている `launch_usage_threshold` 系のキー。読み飛ばしの対象であり、移行のためのディスク書き換えは行わない
- **理由つき拒否**: 撤去済みパラメータを受け取ったとき、受理して黙って捨てるのではなく、理由を返して拒否する扱い

## 振る舞い

- Settings に「Usage threshold (%)」の入力欄は存在しない。保存済みの値があっても描画されない。
- `issue.monitor.profiles.set` に `usage_threshold_percent` を渡すと、理由つきで拒否される。
- `issue.monitor.status` と `issue.monitor.profiles` の応答に `usage_threshold_percent` フィールドは無い。
- prefs に残っている旧キーは読み飛ばされ、起動も保存も失敗しない。移行のためのディスク書き換えは行わない。
- provider ごとの使用率表示（`provider_usage`）は従来どおり観測できる。
- Settings は、provider のレートリミット拒否が起きたら次の候補へ切り替えることを説明する（#5628 amendment）。

## 機能要件

- **FR-001**: GUI の Settings から「Usage threshold (%)」入力欄を撤去する。保存済みの値があっても描画しない（元は ID なし、転記時に付番。原典 AC-1 の規範内容）。
- **FR-002**: `issue.monitor.profiles.set` の `usage_threshold_percent` は、無視するのではなく理由つきで拒否する（受理して黙って捨てない）（元は ID なし、転記時に付番。原典 AC-2 の規範内容）。
- **FR-003**: `issue.monitor.status` と `issue.monitor.profiles` の応答から `usage_threshold_percent` フィールドを外す（元は ID なし、転記時に付番。原典 AC-3 の規範内容）。
- **FR-004**: prefs に残っている旧キーは読み飛ばし、起動も保存も失敗させない。移行のためのディスク書き換えは行わない（元は ID なし、転記時に付番。原典 AC-4 の規範内容）。
- **FR-005**: provider ごとの使用率表示（`provider_usage`）は撤去の巻き添えで消さない（元は ID なし、転記時に付番。原典 AC-5 の規範内容）。
- **FR-006**: 「しきい値で切り替えが守られる」と読める記述を docs / README / GUI 文言から消す（元は ID なし、転記時に付番。原典 AC-6 の規範内容）。
- **FR-007**: 旧形式の frontend event `issue_monitor_profiles_set` と旧 daemon frames は読み取り互換を保つ。しきい値が供給されても無視し、適用も保存もしない（元は ID なし、転記時に付番。原典の #5628 amendment）。
- **FR-008**: 本 amendment は #3914（launch-profile-candidate-pool）の FR-002／009／010／011 と AC-6／8／9 に残るしきい値の UI／保存の文言を supersede する（元は ID なし、転記時に付番。原典の #5628 amendment）。
- **FR-009**: Old prefs keys are ignored on read and absent on the next ordinary save; no eager migration rewrite is performed（元は ID なし、転記時に付番。原典の #5628 amendment）。

## 受け入れ基準

- **AC-001**: GUI の Settings に「Usage threshold (%)」の入力欄が存在しない。保存済みの値があっても描画されない（検証方法：原典 AC-1）。
- **AC-002**: `issue.monitor.profiles.set` に `usage_threshold_percent` を渡すと、無視されるのではなく理由つきで拒否される（受理して黙って捨てない）（検証方法：原典 AC-2）。
- **AC-003**: `issue.monitor.status` と `issue.monitor.profiles` の応答に `usage_threshold_percent` フィールドが無い（検証方法：原典 AC-3）。
- **AC-004**: prefs に残っている旧キーは読み飛ばされ、起動も保存も失敗しない。移行のためのディスク書き換えは行わない（検証方法：原典 AC-4）。
- **AC-005**: provider ごとの使用率表示（`provider_usage`）は従来どおり観測できる。撤去の巻き添えで消えていない（検証方法：原典 AC-5）。
- **AC-006**: 「しきい値で切り替えが守られる」と読める記述が docs / README / GUI 文言から消えている（検証方法：原典 AC-6）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- launch-profile-candidate-pool（#3914。しきい値による候補選択の旧契約を持ち、本仕様の amendment がその文言の一部を supersede する）

前提 Issue: #4908（拒否ベース受付への切替。本仕様はその PR の着地後に着手する）。配送 owner は #5628。

## 設計

原典の進め方: 依存の確認（#4908 の PR が develop に入っていること）→ 読み手の棚卸し → 撤去（GUI 入力欄 → JSON operation の param → 観測面のフィールド → prefs の読み）→ 旧値の扱い（読み飛ばし、ディスクは書き換えない）→ 文言の除去。配送時の最小方針（#5628）: 廃止済みの内部フィールドは、コードベース全体の fixture 構築へ波及させず、serde の互換フィールドとしてだけ残す。配送証跡: PR #5718 が 2026-10-18 に develop へマージされ、AC-1／4／6 は旧 prefs と旧 frontend 入力を持つ隔離 checkout GUI でも実測された。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4922 から転記（#8148 第13弾）。転記時に FR-001〜FR-008 を付番。
- v2 r1（2026-12-08、#8149）：原典（Issue #4922 の本文、spec 節）と箇条単位で照合し、仕様のどの行にも当たらなかった原典の箇条 1 件（#5628 amendment の旧 prefs キーの扱い）を FR-009 として原文のまま追加した。差し替え 0 件。
