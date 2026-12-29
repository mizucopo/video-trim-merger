# Linux x86_64 の旧 ZIP 版から AppImage へ移行する

旧 ZIP 版からの切り替えは手動で行います。現行の AppImage には動画プレビュー用の GStreamer プラグインが同梱されているため、移行時にプラグインを追加したり、`GST_PLUGIN_PATH` を指定したりする必要はありません。

## AppImage に切り替える

1. 旧 ZIP 版を終了します。[導入ガイドの Linux 欄](installation.md#linux)で、WebKitGTK 4.1、GTK 3、FUSE 2、FFmpeg と ffprobe の準備を確認します。
2. [GitHub Releases](https://github.com/mizucopo/video-trim-merger/releases/latest) の **Assets** から `video-trim-merger-<version>-linux-x86_64.zip` をダウンロードします。ZIP を展開し、中の AppImage を `video-trim-merger.AppImage` にリネームします。
3. 端末で保存先に移動し、実行権限を付けて起動します。

   ```sh
   chmod +x video-trim-merger.AppImage
   ./video-trim-merger.AppImage
   ```

4. 動画を開いてプレビューを確認します。ショートカットを使っている場合は、起動先を新しい AppImage に変更します。

以降は [アプリ内更新](installation.md#アプリ内更新)を利用できます。

## 旧 ZIP 版を引き続き使う場合のみ

[旧 ZIP 版](https://github.com/mizucopo/video-trim-merger/blob/0.11.1/README.md#linux)（0.10.0〜0.11.1）では、動画プレビュー用の GStreamer プラグインを別途用意します。

1. Ubuntu 22.04 では次のパッケージをインストールします。動画の読み込みと書き出しには、FFmpeg と ffprobe も必要です。

   ```sh
   sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0 gstreamer1.0-plugins-good gstreamer1.0-libav curl unzip
   ```

2. アプリの ZIP を `unzip` で展開し、端末で展開先に移動します。Tauri のプラグインをダウンロードし、SHA-256 を照合します。

   ```sh
   mkdir -p gstreamer-1.0 &&
     curl -fL -o gstreamer-1.0/libgsttauriasset.so \
       https://github.com/tauri-apps/tauri-gstreamer-plugin/releases/download/gst-plugin-tauri-v0.0.2/libgsttauriasset-x86_64.so &&
     printf '%s  %s\n' 7e94585bd146e20022df4fee574f10967840bae9ded3b5099a13b182cdb0d2f8 \
       gstreamer-1.0/libgsttauriasset.so | sha256sum -c -
   ```

3. 照合に成功した場合のみ、展開先でプラグインの場所を指定して起動します。

   ```sh
   GST_PLUGIN_PATH="$PWD/gstreamer-1.0${GST_PLUGIN_PATH:+:$GST_PLUGIN_PATH}" ./video-trim-merger
   ```
