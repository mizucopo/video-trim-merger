# Rust・Tauri の共通品質・配布設定

## Tauri の配布ライセンス・NOTICE

ライセンスは `src-tauri/tauri.conf.json` の `bundle.resources` で `licenses/` に配置します。たとえば `bundle.resources` に `{"../licenses/NOTICE.txt": "licenses/NOTICE.txt"}` を指定します。ファイル名は `.txt` または `.md` とし、大文字・小文字を区別せず一意にします。ビルドのフックで生成するファイルも対象です。Windows では実行ファイルの隣、Linux では AppImage 内、macOS では `.app` 内に同梱し、ZIP 展開後に元の内容と照合します。

## Tauri の配布物と起動検証

Linux x86_64 は Ubuntu 22.04 runner でビルドします。PR と公開の両方で AppImage を ZIP に収録します。利用環境には WebKitGTK 4.1、GTK 3、アプリが使うシステムライブラリが必要です。Linux の CI は Xvfb 上で起動します。

`tests/gui-smoke.sh` は標準起動確認に続けて実行する LF 改行の Bash スクリプトです。`TARGET EXECUTABLE DISTRIBUTION` を引数として受け取ります。第 1 引数は Rust ターゲット、第 2 引数は展開した実行ファイル、第 3 引数は配布 ZIP のパスです。Linux では展開した AppImage が第 2 引数です。macOS では `.app` 内の実行ファイルを渡します。製品が WebView の起動を知らせる場合は、このスクリプトで通知を待ち、起動失敗やタイムアウトを非ゼロ終了にします。起動したプロセスは成功・失敗時ともにスクリプトで終了させてください。配置すると、ネイティブ PR と公開前配布の両方で実行します。Windows では Git Bash を使います。

ネイティブ PR の各 runner は `scripts/native-pr-hook.sh` があれば製品の準備と品質ゲートを実行します。公開前に実行する hook は `scripts/native-release-hook.sh` に配置します。`before` で FFmpeg 等の外部ツールを準備し、後続のステップにも必要な環境は `GITHUB_PATH` または `GITHUB_ENV` で引き継ぎます。`after` でライセンス、Rust コアの locked テストなどを実行できます。
