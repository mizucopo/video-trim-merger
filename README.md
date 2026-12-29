# Video Trim Merger

選んだ動画の不要区間をカットし、1 本に結合する Linux・Windows・macOS 向けのデスクトップアプリです。レンズキャップ候補を探し、必要に応じて手動で区間を編集できます。安全に結合できる映像・音声は無劣化でコピーします。

![Video Trim Merger のメイン画面。左に動画一覧、右にプレビューと除外区間、下に結合順を表示](docs/images/main-screen.png)

現行フロントエンドを合成テスト映像に置き換えた隔離環境で撮影した画面です。

## インストール

[GitHub Releases の最新版](https://github.com/mizucopo/video-trim-merger/releases/latest) の Assets から環境に合う ZIP を選びます。

| 環境                | ZIP の末尾                          | 起動方法                                                      |
| ------------------- | ----------------------------------- | ------------------------------------------------------------- |
| Linux x86_64        | linux-x86_64.zip                    | 展開した AppImage を起動。WebKitGTK 4.1、GTK 3、FUSE 2 が必要 |
| Windows x64 / ARM64 | windows-x64.zip / windows-arm64.zip | 展開した .exe を開く。WebView2 Runtime が必要                 |
| Apple Silicon Mac   | macos-arm64.zip                     | 展開した .app を「アプリケーション」に移して開く              |

Apple Silicon Mac は Homebrew でも導入できます（FFmpeg と ffprobe は依存として自動導入）。

```sh
brew install --cask mizucopo/tap/video-trim-merger
```

ZIP 版では FFmpeg と ffprobe を別途用意します。対応ファイルシステム、設定と疎通テスト、更新の詳細は文書の「OS 別の導入と更新」を参照してください。

## 基本操作

1. 動画一覧に素材をドロップするか、フォルダを選択し、結合する動画にチェックします。
2. 必要なら不要区間を探し、プレビューで確認して修正します。
3. 結合順を確認し、除外区間を編集した場合は「除外区間を適用」を押します。
4. 「名前を付けて保存…」を押し、保存先とファイル名を指定します。
5. 必要な確認を済ませ、出力した MP4 を確認します。元動画は明示的に整理するまで残ります。

検索・書き出しの操作や安全性、GPU 支援と破損素材の取り扱いは「使い方」を参照してください。

## 文書

- [OS 別の導入と更新](docs/installation.md)
- [使い方](docs/usage.md)
- [開発環境と品質検証](docs/development.md)
- [エージェントの作業指針](AGENTS.md)
- [第三者ライセンス文書](docs/THIRD-PARTY-NOTICES.txt)
