# OS 別の導入と更新

## ダウンロードと起動

Apple Silicon（M シリーズ）の Mac では、[Homebrew でインストール](#macos)できます。

ZIP を使う場合は、[GitHub Releases の最新安定版](https://github.com/mizucopo/video-trim-merger/releases/latest)の **Assets** から、お使いの環境に合うファイルを取得してください。**Source code** にはアプリが入っていません。

| 対象                                          | 配布ファイル                                    |
| --------------------------------------------- | ----------------------------------------------- |
| [Linux x86_64](#linux)                        | `video-trim-merger-<version>-linux-x86_64.zip`  |
| [Windows x64](#windows)                       | `video-trim-merger-<version>-windows-x64.zip`   |
| [Windows ARM64](#windows)                     | `video-trim-merger-<version>-windows-arm64.zip` |
| [Mac（Apple Silicon）](#zipapple-silicon-mac) | `video-trim-merger-<version>-macos-arm64.zip`   |

### macOS

#### Homebrew（Apple Silicon Mac）

[Homebrew](https://brew.sh/ja/) を用意し、ターミナルで次のコマンドを実行します。`mizucopo/tap` を追加済みなら 2 行目だけでインストールできます。

```sh
brew tap mizucopo/tap
brew install --cask mizucopo/tap/video-trim-merger
```

信頼の確認を求められたら、[配布元の Cask](https://github.com/mizucopo/homebrew-tap/blob/main/Casks/video-trim-merger.rb) を確認し、表示された `brew trust` の案内に従ってください。

FFmpeg（ffprobe を含む）は Cask の依存関係として自動でインストールされます。別途インストールせずに[初回起動](#初回起動)に進めます。

#### ZIP（Apple Silicon Mac）

1. 動画の読み込みと書き出しに必要な FFmpeg を Homebrew でインストールします。`brew install ffmpeg` で `ffprobe` と H.264 エンコーダー（`libx264`）も利用できます。
2. ZIP を展開し、`Video Trim Merger.app` を「アプリケーション」フォルダに移します。

#### 初回起動

Finder の「アプリケーション」フォルダから `Video Trim Merger.app` を開きます。

Homebrew 版も ZIP 版もアドホック署名で、Apple の公証を受けていません。開発元を確認できず起動が止まったら、上記の Cask または GitHub Releases から入手したことを確認してください。改ざんされていないと確信できる場合に限り、[Apple の案内](https://support.apple.com/ja-jp/102445)に従い、システム設定の「プライバシーとセキュリティ」で「このまま開く」を選びます。

初期設定では `/opt/homebrew/bin`、`/usr/local/bin`、`PATH` の順に FFmpeg と ffprobe を探します。見つからない場合や別の配布版を使う場合は、右上の歯車から [設定 → 動画処理](#動画処理の設定と疎通テスト)を開き、同じ配布版の `ffmpeg` と `ffprobe` を指定して、各欄のプラグで **疎通テスト** を実行します。

Homebrew 版の両ファイルは `brew --prefix ffmpeg` が返すパスの下の `bin` にあります。ファイル選択画面では **⌘⇧G** でフォルダの場所を入力できます。

動画をそのまま結合するには、**動画一覧** に動画をドロップし、2 本以上にチェックを入れて **名前を付けて保存…** を押します。不要な区間をカットする手順は「[利用ガイド](usage.md)」を参照してください。

#### Homebrew での更新

Homebrew でインストールした場合は、アプリを終了してからターミナルで次のコマンドを実行します。

```sh
brew update
brew upgrade --cask mizucopo/tap/video-trim-merger
```

### Linux

Linux x86_64 版は Ubuntu 22.04 でビルドしています。デスクトップ環境で、WebKitGTK 4.1、GTK 3、FUSE 2 を用意します。Ubuntu 22.04 では次のコマンドでインストールできます。

```sh
sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0 libfuse2
```

1. `libx264` を含む FFmpeg と ffprobe を用意します。CI では FFmpeg 8.1 系を使用しています。Ubuntu 22.04 標準の FFmpeg 4.4 には一部の書き出し処理で使うオプションがないため、[FFmpeg Builds の Releases](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases) の `linux64-gpl` の 8.1 系を利用できます。
2. ZIP を展開し、中の AppImage を `video-trim-merger.AppImage` にリネームします。動画プレビュー用の GStreamer プラグインは同梱されています。
3. 端末で保存先に移動して起動します。

   ```sh
   chmod +x video-trim-merger.AppImage
   ./video-trim-merger.AppImage
   ```

自動検出では `/opt/homebrew/bin`、`/usr/local/bin`、`PATH` の順に探します。別の場所に展開した場合は、[設定の「動画処理」](#動画処理の設定と疎通テスト)で実行権限のある `ffmpeg` と `ffprobe` を指定してください。

動画の保存先には、ハードリンクをサポートする Linux のファイルシステム（ext4 など）を用意し、新しいファイル名を指定してください。

旧 ZIP 版からの切り替えは関連文書の移行ガイドを参照してください。

### Windows

1. [FFmpeg Builds の Releases](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/tag/latest) から、x64 なら `win64-gpl`、ARM64 なら `winarm64-gpl` の ZIP を選んで展開します。GPL ビルドには動画の再エンコードに使う H.264 エンコーダー（`libx264`）が含まれます。
2. アプリの ZIP を展開し、`video-trim-merger.exe` を開きます。WebView2 Runtime が入っていない場合は、[Microsoft の配布ページ](https://developer.microsoft.com/ja-jp/microsoft-edge/webview2/#download)から Evergreen Runtime をインストールします。
3. [設定の「動画処理」](#動画処理の設定と疎通テスト)で、展開した `bin` 内の `ffmpeg.exe` と `ffprobe.exe` を選びます。すでに `Path` に `bin` の絶対パスを登録してあれば、両方とも空欄で自動検出できます。

動画の読み込みと保存には NTFS のフォルダを使用してください。上書き確認中にファイルの情報が変わるのを防ぐため、保存ダイアログは保存先を Windows の「最近使った項目」に追加しません。

### 動画処理の設定と疎通テスト

右上の歯車から **設定 → 動画処理** を開きます。各欄で **参照…** を押すか、実行ファイルの絶対パスを入力します。空白があるパスも引用符なしで入力してください。指定したファイルを実行するため、信頼できる配布元のものを選んでください。

- 変更は自動保存され、再起動後も復元されます。空欄に戻した項目だけ自動検出します。指定したファイルが見つからない場合や起動できない場合は、別のファイルに切り替わりません。
- 各欄の右端にある **プラグ** を押すと、実際に使うファイルを起動してバージョンを表示します。もう一方の実行に失敗した場合やバージョンが異なる場合は警告が出ます。同じ配布版の組み合わせにそろえてください。
- **ffmpeg** のテストでは、短い合成映像を使って各方式での変換も試し、利用できる方式と失敗理由を表示します。FFmpeg が正常に起動できても、GPU 支援を利用できない場合があります。その場合、H.264 の再エンコードには CPU を使います。
- どちらかのパスを変更すると両方の表示を消し、GPU 支援を再確認します。保存済みのオン・オフは維持されます。

### アプリ内更新

旧 macOS・Linux 版で新しいリリースを検出できない場合は、関連文書の「更新画面と配布 ZIP の保存」を参照してください。

Windows・macOS・Linux で起動時に新しい安定版を確認します。**設定** の右下にあるバージョンをクリックするか、Tab で選んで Enter または Space を押すと、スキップした版も含めて確認できます。

ZIP 版は **ダウンロード** を押して保存先を選び、保存した ZIP を手動で展開して入れ替えます。**あとで** を選ぶと次回起動時に再確認し、**このバージョンはスキップ** を選ぶと次の新版まで通知を止めます。更新画面の詳細も関連文書で確認できます。

## 関連文書

- [旧 ZIP 版から AppImage への移行ガイド](linux-zip-migration.md)
- [更新画面と配布 ZIP の保存](tauri-updater.md)
