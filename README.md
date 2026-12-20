# Video Trim Merger

選んだ動画の不要区間をカットし、1本に結合する Linux・Windows・macOS 向けデスクトップ GUI です。

## ダウンロードと起動

[GitHub Releases](https://github.com/mizucopo/video-trim-merger/releases) の **Assets** から、お使いの環境に合う配布ファイルを取得してください。古いリリースには macOS 版のみのものがあります。

| 対象                              | 配布ファイル                                    |
| --------------------------------- | ----------------------------------------------- |
| Linux x86_64                      | `video-trim-merger-<version>-linux-x86_64.zip`  |
| Windows x64                       | `video-trim-merger-<version>-windows-x64.zip`   |
| Windows ARM64                     | `video-trim-merger-<version>-windows-arm64.zip` |
| Apple Silicon（M シリーズ）の Mac | `video-trim-merger-<version>-macos-arm64.zip`   |

### Linux

Linux x86_64 版は Ubuntu 22.04 でビルドしています。デスクトップ環境で、WebKitGTK 4.1、GTK 3、FUSE 2 を用意します。Ubuntu 22.04 では次のコマンドでインストールできます。

```sh
sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0 libfuse2
```

1. `libx264` を含む FFmpeg と ffprobe をインストールし、`PATH` に追加します。CI では FFmpeg 8.1 系を使用しています。Ubuntu 22.04 標準の FFmpeg 4.4 には一部の書き出し処理で使うオプションがないため、`linux64-gpl` の 8.1 系を利用できます。[FFmpeg Builds の Releases](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases)
2. ZIP を展開し、中の AppImage を `video-trim-merger.AppImage` にリネームします。動画プレビュー用の GStreamer プラグインは同梱されています。
3. 端末で保存先に移動して起動します。

   ```sh
   chmod +x video-trim-merger.AppImage
   ./video-trim-merger.AppImage
   ```

動画の保存先には、ハードリンクをサポートする Linux のファイルシステム（ext4 など）を用意し、新しいファイル名を指定してください。

[旧 ZIP 版から AppImage への移行ガイド](docs/linux-zip-migration.md)

### Windows

1. [FFmpeg Builds の Releases](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/tag/latest) から、x64 なら `win64-gpl`、ARM64 なら `winarm64-gpl` の ZIP を選んで展開します。GPL ビルドには動画の再エンコードに使う H.264 エンコーダー（`libx264`）が含まれます。
2. `ffmpeg.exe` と `ffprobe.exe` のある `bin` フォルダを、Windows の環境変数設定でユーザーの `Path` に追加します。新しく開いた PowerShell で `ffmpeg -version` と `ffprobe -version` が実行できることを確認します。
3. アプリの ZIP を展開し、`video-trim-merger.exe` を開きます。WebView2 Runtime が入っていない場合は、[Microsoft の配布ページ](https://developer.microsoft.com/ja-jp/microsoft-edge/webview2/#download)から Evergreen Runtime をインストールします。

動画の読み込みと保存には NTFS のフォルダを使用してください。上書き確認中にファイルの情報が変わるのを防ぐため、保存ダイアログは保存先を Windows の「最近使った項目」に追加しません。

### macOS

1. 動画の読み込みと書き出しに必要な FFmpeg を Homebrew でインストールします。`brew install ffmpeg` で `ffprobe` と H.264 エンコーダー（`libx264`）も利用できます。
2. ZIP を展開し、`Video Trim Merger.app` を「アプリケーション」フォルダに移してから開きます。

FFmpeg と ffprobe は同じ配布版の組み合わせで使ってください。Homebrew 版 9.1 で作成した MP4 では、AAC 音声の最後のパケットに再生対象外のサンプルが含まれることがあります。ffprobe が示す破棄サンプル数と音声トラックの終端を超えた分が一致するときだけ、その分を除いて同期を判定します。確認できない場合は、再エンコードの承認を求めるか、書き出しを中止します。

配布版はアドホック署名で、Apple の公証を受けていません。macOS が初回起動を止めた場合は、上記の Releases から取得したことを確認し、システム設定の「プライバシーとセキュリティ」で「このまま開く」を選びます。[Apple の起動手順](https://support.apple.com/ja-jp/102445)

### アプリ内更新

**旧 macOS・Linux 版は新しい配布方式のリリースを検出できません。** 初回は [最新安定版の Assets](https://github.com/mizucopo/video-trim-merger/releases/latest) から上表の製品 ZIP を取得し、新しいフォルダに展開します。編集内容を保存して旧版を終了し、各 OS の起動手順に沿って新版に入れ替えてください。Homebrew Cask で導入した場合は引き続き Homebrew で更新できます。

移行後は Windows・macOS・Linux で起動時に新しい安定版を確認します。**ZIP をダウンロード** を押して保存先を選び、保存した ZIP を手動で展開して入れ替えます。**あとで** を選ぶと次回起動時に再確認し、**このバージョンはスキップ** を選ぶと次の新版まで通知を止めます。[更新画面の使い方](docs/tauri-updater.md)

## ソースから起動

macOS では Node.js 26 LTS（[.node-version](.node-version)）、Rust stable、Xcode Command Line Tools、FFmpeg（`ffprobe` と `libx264` を含む）が必要です。

```sh
brew install ffmpeg
npm ci
npm run tauri dev
```

macOS のアプリバンドルは `npm run tauri -- build --bundles app` で作成できます。

### アプリアイコンの再生成

原本は `src-tauri/icons/app-icon.svg` です。編集後、`npm ci` を済ませたリポジトリのルートで、Tauri のバンドル設定が参照する6ファイルを更新します。

```sh
icon_dir=$(mktemp -d)
npm run tauri -- icon src-tauri/icons/app-icon.svg --output "$icon_dir" &&
  cp "$icon_dir/32x32.png" "$icon_dir/128x128.png" "$icon_dir/128x128@2x.png" \
    "$icon_dir/icon.icns" "$icon_dir/icon.ico" "$icon_dir/icon.png" src-tauri/icons/
```

## 動画を結合する

1. **動画一覧** に動画をドラッグ＆ドロップするか、**フォルダを選択** して、結合に使う素材をチェックします。フォルダを選ぶとサブフォルダ内も検索します。動画は複数まとめてドロップでき、未チェックで末尾に追加されます。元ファイル、既存のチェック、編集中の除外区間はそのままです。登録済みの動画は重複して追加されません。フォルダや読み込めないファイルが混ざっているときは、追加できなかったものだけファイル名と理由を表示します。**閉じる** または **Esc** で編集に戻れます。撮影日時には動画内のメタデータを使い、不明な場合は「撮影日不明」と表示します。
2. 必要に応じて **選択したN本から不要な区間を探す** を押します。急に切り替わる、暗く模様の乏しい安定した区間をレンズキャップ候補として表示します。候補を再生し、区間の端をドラッグするか秒数を調整して確認します。手ブレなどは **区間を追加**で指定できます。再生倍率と音量はプレビューだけに適用されます。スピーカーを押すとミュートと解除を切り替えられます。
3. 必要に応じて **結合順**をドラッグで変更します。除外区間を追加・変更・削除したら **除外区間を適用** を押します。未適用の編集がある状態で保存を押すと、適用を促す案内が表示されます。1本だけ選んだ場合は、除外区間を設定し、適用後に残る区間があるときに保存できます。2本以上を選んでいて除外区間を編集していなければ、そのまま保存できます。
4. 右上の **設定** で **GPU支援を使う** を確認できます。初期設定では、動作確認に成功した環境でオンになります。**名前を付けて保存**を押し、OS 標準の保存ダイアログでフォルダとファイル名を指定します。最初に開くのは動画の検索に選んだフォルダです。ドロップだけで追加した場合は、結合順で最初に使う動画のフォルダが開きます。初期名にはチェックした素材の最も早い撮影日を使い、撮影日がすべて不明なら `merged.mp4` を提案します。同名があるときは空き番号を付けます。
5. そのまま連結できる映像と音声は無劣化でコピーします。正確な切断や形式差により変換が必要な場合は、対象の素材・トラックと変換設定を確認して承認します。始点と途中の時刻が揃った音声が末尾でわずかに短い場合は、そのトラックの不足分を無音で補います。部分変換の結果を検証できず再エンコードの範囲を広げる場合は、理由を表示して改めて承認を求めます。検証済みの MP4 には採用・除外・未処理区間の編集記録が入り、書き出し完了画面でも確認できます。
6. macOS の書き出し完了画面では、**動画を確認する** で保存した MP4 を既定のプレイヤーで開けます。既定の選択は **元動画を残す** です。**ゴミ箱に移す** を選ぶと、表示された元動画だけをゴミ箱へ移します。移せなかった場合はファイル名と理由を表示します。Linux と Windows では、書き出し完了画面に表示された保存先から MP4 を開けます。

不要区間のスキャンや書き出しの準備・連結・再エンコード中に **Esc** を押すと、処理の中止を確認できます。確認画面で **続ける** を選ぶか、もう一度 **Esc** を押すと処理が続きます。**中止する** を選んだ後も、同じ選択と除外区間でやり直せます。**出力を確定中** と表示されている間は保存の完了を待ちます。

macOS と Windows では、上書きを OS 標準の保存ダイアログで確認します。上書きできるのは、本アプリの編集記録で書き出しを確認できる未選択のファイルです。原本と同じファイルを指す保存先も検査します。確認したファイルが変わったり、保存先に同名ファイルが新しくできたりした場合は、保存を中止して保存先の選び直しを案内します。上書きの最中に保存先が外部から変更され、元の名前へ戻せない場合は待避したファイルの場所をエラーに表示します。上書き処理中にアプリが終了した場合も、保存先の `.video-trim-*` フォルダにある `previous.mp4` から復元できます。

HEVC の MP4 を 1 本だけ編集するとき、映像をそのままコピーできる切り位置なら、音声だけを変換できます。フレーム境界で切り、先頭がキーフレームから外れる場合は、次にコピーを再開できる位置までの最長 2 秒を CPU（libx265、CRF 18）で変換します。対象はフレームの並べ替えがない固定フレームレートの SDR・Main 映像です。変換範囲を確認画面と編集記録に示し、出力は HEVC（hev1）になります。再生には hev1 に対応したプレーヤーを使ってください。切り位置や再生・シークを検証できない場合は、理由を表示して全体変換の確認に戻ります。

音声は採用区間ごとに連続性を確認します。MP4 の音声サイズ表に極端に大きな値が 1 件あり、途中で読み出しが止まった場合は、後続の AAC 音声を元の時刻で回収できるか調べます。対象は独立したチャンク位置と時刻を確認できる 48 kHz の AAC LC（モノラルまたはステレオ）です。元のファイルは書き換えません。復号不能な 1 パケットだけが欠ける場合は、その採用部分を無音で補う前に対象時刻を表示します。後続の元音声を確認できない場合は全体変換でも保存を中止します。破損部分を除外してから再度お試しください。

HDR、360 度・立体映像、追加トラックなどは、必要な情報の保持を検証できる場合に書き出せます。変換が必要で、情報を保持できない素材はエラーを表示します。`.insv` の取り込み、ステッチ、重複映像の探索・比較は対象外です。

### GPU 支援の対象と確認方法

起動時に FFmpeg で短い合成映像の変換を試します。初期設定では、利用できればオン、利用できなければオフになります。確認中や利用できないときも保存でき、映像の再エンコードには CPU を使います。

**設定** で **GPU支援を使う** を切り替えると自動で保存され、再起動後も手動の選択が優先されます。旧版で保存したオフも維持します。オンのまま一時的に GPU が使えなくなっても、設定は変わりません。**Esc** または右上の **×** で編集に戻れます。

書き出しでは無劣化コピーを優先し、映像を H.264 に再エンコードする区間でだけ GPU を使います。検索・読み込み・プレビュー・音声処理には使いません。変換を承認する前に、実際の解像度・フレームレート・画質設定で利用できる方式をもう一度確認します。

| OS      | ハードウェアエンコーダーの候補                                 |
| ------- | -------------------------------------------------------------- |
| macOS   | VideoToolbox                                                   |
| Windows | NVENC、Quick Sync Video、AMF、Media Foundation（ハードウェア） |
| Linux   | NVENC、Quick Sync Video、VA-API（`/dev/dri/renderD128`）       |

方式によって画質とファイルサイズは変わります。対応するエンコーダーがない場合や、GPU 処理に失敗した場合、コピーする映像と設定が一致しない場合などは、同じ区間を CPU（libx264、CRF 18）で処理します。キャンセルや保存先のエラーでは再試行しません。実際の方式と CPU に切り替えた理由は完了画面で確認できます。映像を変換した場合は編集記録にも残ります。

### 編集記録の読み出し

編集記録は MP4 の `comment` タグに JSON で保存されます。書き出し後に読み出すこともできます。

```sh
ffprobe -v error -show_entries format_tags=comment -of default=nw=1:nk=1 '結合結果.mp4'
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

macOS ARM64 では CI 固定版の 8.1.3-Jellyfin と Homebrew 版 9.1 で追加テストを確認しています。別の組み合わせを試すには、テスト専用の `VIDEO_TRIM_TEST_FFMPEG_DIR` に `ffmpeg` と `ffprobe` が入ったディレクトリを指定します。

```sh
VIDEO_TRIM_TEST_FFMPEG_DIR="$(dirname "$(command -v ffmpeg)")" \
  NATIVE_PR_TARGET=aarch64-apple-darwin bash scripts/native-pr-hook.sh after
```

各配布ファイルには第三者ライセンス文書を同梱しています。配布依存のロックファイルを変更する際は、対象バージョンのライセンスと通知も更新してください。[第三者ライセンス文書](docs/THIRD-PARTY-NOTICES.txt)
