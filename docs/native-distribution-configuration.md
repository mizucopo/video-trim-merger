# Rust・Tauri の共通品質・配布設定

## Tauri の配布ライセンス・NOTICE

`tauri_distribution_licenses` はリポジトリ相対の `.txt` / `.md` ファイルのリストです。Linux と Windows の ZIP には実行ファイルと並べて同梱します。macOS は `Contents/Resources/licenses/` の同名ファイルをソースと照合します。実際のライセンス内容は製品が管理し、同名の内容が異なるファイルは指定できません。

## Tauri の配布物と起動検証

Linux x86_64 は Ubuntu 22.04 runner でビルドします。既定では ELF を ZIP に収録します。Linux を Updater 対象に含めると AppImage を直接配布し、内蔵の `licenses/` をソースと照合します。利用環境には WebKitGTK 4.1、GTK 3、アプリが使うシステムライブラリが必要です。Linux の CI は Xvfb 上で起動します。

`tests/gui-smoke.sh` は標準起動確認に続けて実行する LF 改行の Bash スクリプトです。`TARGET EXECUTABLE DISTRIBUTION` を引数として受け取ります。AppImage の場合は第 2・第 3 引数の両方が同じ AppImage のパスです。ZIP の場合は第 3 引数が ZIP のパスです。`EXECUTABLE` は展開したアプリの実行ファイルで、macOS では `.app` 内にあります。製品が WebView の起動を知らせる場合は、このスクリプトで通知を待ち、起動失敗やタイムアウトを非ゼロ終了にします。起動したプロセスは成功・失敗時ともにスクリプトで終了させてください。配置すると、ネイティブ PR と公開前配布の両方で実行します。Windows では Git Bash を使います。

ネイティブ PR の各 runner は `scripts/native-pr-hook.sh` があれば製品の準備と品質ゲートを実行します。公開前に実行する hook は `scripts/native-release-hook.sh` に配置します。`before` で FFmpeg 等の外部ツールを準備し、後続のステップにも必要な環境は `GITHUB_PATH` または `GITHUB_ENV` で引き継ぎます。`after` でライセンス、Rust コアの locked テストなどを実行できます。
