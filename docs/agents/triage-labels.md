# Issue と PR の共通ラベル

[共通8種類の定義](labels.tsv)の「用途」で付与先を確認します。GitHub 上の名前空間は共通です。同期は定義の追加だけで、既存の Issue や PR にラベルを付けたり、実装方式を推測して振り替えたりしません。

## 実装方式ラベル

所有者が `implementation:cloud`（専用の Codex Cloud 環境）、`implementation:local`（所有者の PC の隔離ワークツリー）、`implementation:manual`（手動対応）から一つを指定します。実装方式ラベルなしも手動対応です。

## 着手保留

[自動着手の判定](issue-tracker.md)では次の順に確認します。

1. `blocked` が最優先です。実装方式にかかわらず、手動でも[解除手順](issue-tracker.md)以外には着手しません。
2. 移行中の `needs-info`、`needs-triage`、`ready-for-human`、`wontfix` など、未解決・人の判断待ち・対応しない分類が一つでもあれば自動着手しません。
3. `implementation:manual` があれば旧ラベルや他の実装方式と併存しても手動対応を優先し、自動着手しません。実装方式ラベルが複数なら保留します。Issue 起票や `ready-for-agent` 単独では自動着手しません。自動対象の候補は Cloud または Local のどちらか一つだけが指定された場合に限ります。
4. 保留の解除後は、残っている方式だけで再開せず、[解除後の許可](issue-tracker.md)を確認します。

## PR の分類

公開の要否と `release:*` の選択は取得した base の [CONTRIBUTING.md](../../CONTRIBUTING.md) に従います。`dependencies` は依存更新の識別専用です。Issue 用ラベルや依存更新のラベルを公開分類に数えません。

Dependabot の自動処理では GitHub 上の正規の発行者とアプリを照合し、同一リポジトリの `dependabot/` ブランチから既定ブランチへの PR か確認します。ラベル・タイトル・ブランチ名だけで信用しません。確認できなければ保留します。ラベルの有無で CI・外部レビュー・マージの条件を緩めません。

## 段階的な移行

旧分類は読み取り専用として扱います。`needs-triage` は分類待ち、`needs-info` は追加情報待ち、`ready-for-human` は人の判断・実装待ち、`wontfix` は対応しない判断です。`ready-for-agent` は情報が揃ったという記録に限ります。旧分類の削除や同期も新しい実装許可にはなりません。

1. 所有者の非アーカイブ・非 fork リポジトリを、Copier 管理外も含め全ページ列挙します。各リポジトリで全ラベル、Open と終了済みの Issue・PR、ラベル変更履歴、ワークフロー・スキル・文書・予定済みタスク・外部連携の参照を調べます。対象 URL、旧分類、付与・解除者と日時、理由、未解決の保留と解除条件をアクセス範囲を保って記録します。未確認分があれば整理を保留します。
2. 新規の分類は本文・コメント・終了理由に記録します。`bug`、`enhancement`、`documentation`、`accessibility`、`duplicate`、`invalid`、`question`、`good first issue`、`help wanted` などの旧分類は新たに付けません。`wayfinder:*`、`codex`、`assign-to-jules`、`Review effort 4/5` も利用元と停止・移行順を確認します。旧スキルからの分類指示を実装許可に読み替えません。
3. 下記の同期で不足分を補います。旧分類は残したまま、ガイドと参照元を順次更新します。未解決の情報待ち・判断待ちは、所有者と理由・解除条件を確認して [着手保留](issue-tracker.md)で保護できるまで旧ラベルによる停止を維持します。対応しない判断を勝手に覆しません。
4. `dependencies` の存在を確認してから、Dependabot の全 `package-ecosystem` で `labels: ["dependencies"]` を指定します。管理外の設定も個別に確認します。更新条件・セキュリティ更新を維持し、更新 PR で `docker`、`github_actions`、`go`、`javascript`、`python:uv`、`rust` などの既定ラベルが再生成されないことを確認します。
5. 削除すると過去の表示も変わります。全件を再調査し、履歴の保全、未解決の保留、旧参照の移行、既存の自動処理と手動マージの条件を確認します。削除は所有者の別途承認を得た整理作業に限ります。

## 下流リポジトリへの同期

Copier は GitHub 上のラベルを作成しません。作成権限と承認がある場合だけ、対象のホスト・リポジトリと信頼できる定義8件を確認し、生成先のルートで実行します。`host` と `repo` は実際の作成先に置き換えます。

```sh
set -eu
host=github.com
repo=OWNER/REPO
names=$(gh api --hostname "$host" --paginate "repos/$repo/labels" --jq '.[].name')
while IFS="$(printf '\t')" read -r scope name description; do
    case "$scope" in
        用途) continue ;;
        Issue|PR) ;;
        *) exit 1 ;;
    esac
    if printf '%s\n' "$names" | grep -Fxiq -- "$name"; then
        continue
    else
        test "$?" = 1 || exit 1
    fi
    gh label create "$name" --repo "$host/$repo" --description "$description" </dev/null
done < docs/agents/labels.tsv
```

全ページを読み戻し、各名称が1件ずつで、既存の色・説明や付与状態が保持されていることを確認します。大文字小文字だけが異なる名前も重複作成しません。表記や意味が異なる場合は自動変更せず、利用前に所有者に確認します。失敗時は対象・権限・作成済みの範囲を確認してから先頭から再実行します。
