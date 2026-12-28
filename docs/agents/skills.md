# Codex の共通開発スキル

[プロジェクトの指示](../../AGENTS.md)と依頼の範囲を確認し、次の入口を選びます。スキルを選んだだけで書き込みの許可は増えません。

- [`$mz-commit`](../../.agents/skills/mz-commit/SKILL.md) はコミットだけを行います。ステージ済みだけなら `no-stage` を指定します。
- [`$mz-create-pr`](../../.agents/skills/mz-create-pr/SKILL.md) は既存コミットから PR を作り、作成結果の確認で終了します。
- [`$mz-apply-copier-template`](../../.agents/skills/mz-apply-copier-template/SKILL.md) は新規生成、調査、手元だけの適用に使います。調査では生成先を変更しません。
- [`$mzz-apply-copier-pr`](../../.agents/skills/mzz-apply-copier-pr/SKILL.md) は採用先の定例更新に使います。レビューで見つかった問題は原因に応じて上流か採用先の Issue で追跡し、その場で追加修正しません。
- [`$mzz-finish-pr`](../../.agents/skills/mzz-finish-pr/SKILL.md) は通常の実装、Issue 対応、レビュー修正に使います。テンプレート本体の変更もこちらです。

同名の個人版と併用中は、自動選択の順序に依存せず、選択画面でリポジトリ版を明示します。場所を識別できない場合は上記の相対パスを指定し、実際に読んだファイルがこのリポジトリのものか確認します。合成手順の各ステップも、選択したファイルからの相対リンクをたどります。参照先が欠けていたら別の版で補わず、Copier の適用状態を確認します。

共通ファイルは Copier で一式を更新します。固有の指示は [プロジェクト設定](../../.codex/project.md) に、独自のスキルは共通ファイルと重ならないパスに置きます。
