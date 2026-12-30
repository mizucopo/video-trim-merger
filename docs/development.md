# 開発環境と品質検証

## ソースから起動

macOS では Node.js 26 LTS（[.node-version](../.node-version)）、Rust stable、Xcode Command Line Tools、FFmpeg（`ffprobe` と `libx264` を含む）が必要です。

```sh
brew install ffmpeg
npm ci
npm run tauri dev
```

macOS のアプリバンドルは `npm run tauri -- build --bundles app` で作成できます。

Linux でソースからビルドする場合は、Tauri のビルド環境に加えて ALSA の開発パッケージ（Ubuntu では `libasound2-dev`）が必要です。

### アプリアイコンの再生成

原本は `src-tauri/icons/app-icon.svg` です。編集後、`npm ci` を済ませたリポジトリのルートで、Tauri のバンドル設定が参照する6ファイルを更新します。

```sh
icon_dir=$(mktemp -d)
npm run tauri -- icon src-tauri/icons/app-icon.svg --output "$icon_dir" &&
  cp "$icon_dir/32x32.png" "$icon_dir/128x128.png" "$icon_dir/128x128@2x.png" \
    "$icon_dir/icon.icns" "$icon_dir/icon.ico" "$icon_dir/icon.png" src-tauri/icons/
```

## 検証

```sh
npm run check
cargo test --manifest-path src-tauri/Cargo.toml --lib -- --include-ignored
```

後者は `libx264` と `libx265` を含む FFmpeg を使い、合成した素材の無劣化結合、4K と 1080p の部分変換、短い音声トラックの補正、映像と音声の同期、HDR と回転情報の保持を検証します。

GPU のある環境で、CPU への切り替えを許さずに実際のハードウェア変換を確認するには、次のテストを実行します。回転を含む素材を同じ編集内容で CPU でも書き出し、映像の表示時刻と長さ、音声の時刻とデータの一致を検証し、映像の類似度（SSIM）の平均と最小値を表示します。通常の追加テストでは、GPU が使えない環境でも CPU で同じ編集内容を書き出せることを確認します。

```sh
VIDEO_TRIM_TEST_REQUIRE_GPU=1 cargo test --manifest-path src-tauri/Cargo.toml --lib gpu_export_preserves_approved_timeline_and_audio -- --ignored --nocapture
```

Windows で HEVC の NVENC を検証するには、GPU が空いているときに次のコマンドを実行します。合成素材をアプリの保存処理に通し、CPU と GPU の処理時間、残した全フレームの SHA256、コピー区間、音声、画素が異なる場合の CPU への切り替えを確認します。独立した切り口は試験でのみ最大 2 本を並列に処理し、順序、キャンセル、エラー時の停止を確認します。通常の保存では 1 本ずつ処理します。

```sh
VIDEO_TRIM_TEST_REQUIRE_HEVC_NVENC=1 cargo test --locked --manifest-path src-tauri/Cargo.toml --lib -- --ignored --nocapture --test-threads=1 hevc_nvenc_export independent_hevc_cuts
```

macOS ARM64 では CI 固定版の 8.1.3-Jellyfin と Homebrew 版 9.1 で追加テストを確認しています。別の組み合わせを試すには、テスト専用の `VIDEO_TRIM_TEST_FFMPEG_DIR` に `ffmpeg` と `ffprobe` が入ったディレクトリを指定します。

```sh
VIDEO_TRIM_TEST_FFMPEG_DIR="$(dirname "$(command -v ffmpeg)")" \
  NATIVE_PR_TARGET=aarch64-apple-darwin bash scripts/native-pr-hook.sh after
```

各配布ファイルには第三者ライセンス文書を同梱しています。配布依存のロックファイルを変更する際は、対象バージョンのライセンスと通知も更新してください。第三者ライセンス文書は README の文書索引から確認できます。

## 関連文書

- [言語ツールと製品設定の境界](language-configuration.md)
- [Tauri GUI の共通部品](tauri-gui.md)
  - [認証情報の保管](tauri-credentials.md)
- [セキュリティ検査](security-checks.md)
- [Tauri 配布とネイティブ品質検証](native-distribution-configuration.md)
  - [ネイティブ PR 検証](native-pr-checks.md)
- [採番・公開の設定と復旧](release.md)
  - [Homebrew Tap への通知](homebrew-tap-notification.md)
