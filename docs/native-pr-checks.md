# ネイティブ PR 検証

Linux 品質ジョブに加えて、対象 OS ごとに配布物を自動検証します。PR と手動実行に対応し、
読み取り権限のみで動作します。Release・タグ・レジストリは更新しません。

対象は `tauri_release_targets` です。Windows x64 / ARM64、macOS ARM64
が初期値です。Linux x86_64 を追加で選択できます。既存の Linux 品質ジョブも動作します。
コミット済みの `package-lock.json` と `src-tauri/Cargo.lock` を用意し、
`npm ci`、frontend build、`cargo clippy --locked` と `cargo test --locked` でネイティブの Rust 回帰を検証します。
配布物を作り、ZIP から展開したアプリまたは Linux の AppImage を起動してから
検証用 artifact を保持します。公開を有効にした場合も同じ対象を使います。

## 製品固有の拡張

プロジェクトに `scripts/native-pr-hook.sh` があると、各対象の検証で
`before` と `after` を引数に各1回実行します。
LF 改行を使い、Git for Windows の Bash でも実行できるようにします。共通の runner 準備・
検査・検証 artifact の処理は workflow に残し、FFmpeg、ライセンス確認、
診断および追加データなど製品固有の処理を hook に入れます。
`NATIVE_PR_TARGET`、Rust の `after` では `NATIVE_PR_ARTIFACT_DIR` が参照できます。
いずれかの hook の失敗も CI を失敗させます。
Tauri 配布でも hook を使う場合は `scripts/native-release-hook.sh` を配置します。各 build runner で `after` が成功してから配布物を作ります。
配布物を検証する PR と hook を有効にした公開では、Linux 共通品質ジョブも `before` を呼びます。
`tests/gui-smoke.sh` の引数と同梱ファイルの指定は [共通配布設定](native-distribution-configuration.md) を参照してください。
認証情報、公開、production リソースへの書き込みを hook に含めません。

## 既存 PR CI から移行

1. 現行の検査・必須チェック名と固有の配布要件を記録します。
2. 作業ブランチで Copier を更新し、対象 OS とフックの有無を確認します。
   既存の `rust-quality-checks` / `tauri-quality-checks` ジョブ名は変わりません。
3. ネイティブ runner の実行結果を確認し、旧ワークフローと同じ検証範囲を
   確認してから重複を削除します。旧ネイティブジョブを必須チェックとして
   登録済みなら、先にマトリクス展開後の新しいチェック名を確認し、
   プロジェクトの管理者がブランチ保護を移行します。
   Copier はブランチ保護を変更しません。
