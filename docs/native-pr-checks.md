# ネイティブ PR 検証

Linux 品質ジョブに加えて、対象 OS ごとに配布物を自動検証します。PR と手動実行に対応し、
読み取り権限のみで動作します。Release・タグ・レジストリは更新しません。

対象は Linux x86_64、Windows x64 / ARM64、macOS ARM64 の4環境です。
既存の Linux 品質ジョブも動作します。
コミット済みの `package-lock.json` と `src-tauri/Cargo.lock` を用意し、
`npm ci`、frontend build、`cargo clippy --locked` と `cargo test --locked` でネイティブの Rust 回帰を検証します。
各環境で配布 ZIP を作成し、展開したアプリの起動を確認してから
ZIP を検証用 artifact として保持します。公開を有効にした場合も同じ対象を使います。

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

### Windows の CI で固定版 FFmpeg を使う

必要な製品だけが `scripts/native-pr-hook.sh` の `before` から呼び出します。Copier 更新後、既存の Windows 向け取得処理を次の例で置き換えます。フックの冒頭で `set -euo pipefail` を指定し、取得や検証の失敗を CI に伝えてください。

```bash
if [[ ${NATIVE_PR_TARGET:?} == *-pc-windows-msvc ]]; then
  native_bin=$(python -I .github/scripts/install-native-ffmpeg.py \
    --build n8.1.3-1018-g945159fc5b-gpl-8.1 \
    --encoders libx264 aac)
  bin=$(cygpath -u "$native_bin")
  export PATH="$bin:$PATH"
fi
```

- この例は [FFmpeg-Builds の静的 GPL ビルド](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/tag/autobuild-2026-11-30-12-45) を使います。`--build` は必須で、上記の固定版のみ選択できます。別の版・ライセンス・ビルド方式が必要なら製品独自の処理を維持してください。
- `--encoders` に必要な名前をすべて列挙します。たとえば `--encoders libx264 libx264rgb libx265 aac alac` なら5つすべてが必要です。省略時も両ツールの起動と版を検査します。
- GitHub Actions の Windows x64・ARM64 で Python 3.11 以上と Windows 標準の curl を使います。ターゲットとランナーの一致、固定 ZIP の SHA-256、両方の実行ファイルの CPU 種別を確認してから起動します。失敗したら既存の FFmpeg に切り替えずに終了します。
- 検証後に `GITHUB_PATH` に登録するため、後続ステップだけで使う場合は Python コマンドを直接実行できます。上の例は同じステップでも使えるように、標準出力の Windows パスを Git Bash 用に変換します。
- ZIP は展開後に削除します。成功時は `RUNNER_TEMP` の専用ディレクトリに2ファイルだけを残し、失敗時はディレクトリごと削除します。配布用のステージングやアプリのリソースには追加しません。

Linux・macOS の準備、`after` の検査、公開用フックの呼び出し条件は製品側で維持します。移行 PR で両 Windows ランナーの起動、既存テスト、配布 ZIP の内容を確認してください。

## 既存 PR CI から移行

1. 現行の検査・必須チェック名と固有の配布要件を記録します。
2. 作業ブランチで Copier を更新し、対象 OS とフックの有無を確認します。
   既存の `rust-quality-checks` / `tauri-quality-checks` ジョブ名は変わりません。
3. ネイティブ runner の実行結果を確認し、旧ワークフローと同じ検証範囲を
   確認してから重複を削除します。旧ネイティブジョブを必須チェックとして
   登録済みなら、先にマトリクス展開後の新しいチェック名を確認し、
   プロジェクトの管理者がブランチ保護を移行します。
   Copier はブランチ保護を変更しません。
