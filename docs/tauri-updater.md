# 更新画面から配布 ZIP を保存する

## 手動で更新を確認する

設定内容の末尾の右下（設定がない場合はメイン画面の右下）にある現在のバージョンにマウスを重ねると「新しいバージョンを確認」と表示され、離すと消えます。クリックするか、Tab で選んで Enter または Space を押します。

- 新しい安定版がない場合は「最新版を使用しています」と現在のバージョンを通知します。
- 更新がある場合は、スキップした版も含めて起動時と同じ更新画面を開きます。「ダウンロード」を選ぶまで ZIP は取得しません。
- 通信や版の確認に失敗した場合は「バージョンを確認できませんでした」と通知します。時間をおいてもう一度お試しください。

作業中や別の確認画面が開いている間に届いた結果は、作業や確認が終わってから一度だけ表示します。通知は「OK」か Esc で閉じます。背後の設定は開いたままです。

## 更新画面の操作

Windows・macOS・Linux で操作は共通です。[Tauri GUI ガイド](tauri-gui.md#アプリの更新)に従い、右上に × は置きません。フッターには次の順でボタンを並べます。狭い画面では同じ順で縦に並びます。

- 左端の「あとで」は通常色で、最初にフォーカスが当たります。通常表示中の Esc も同じく、ダウンロードもスキップもせずに更新画面だけを閉じます。
- 「ダウンロード」のすぐ左にある通常色の「このバージョンはスキップ」は、表示中の版だけを次回からの案内対象から外します。
- 右端の青い「ダウンロード」を選ぶと、OS 標準の「名前を付けて保存」ダイアログが開きます。

実行環境に合う最新安定版の ZIP 名が入力され、利用できる場合は「ダウンロード」フォルダが開きます。保存先とファイル名は変更できます。保存が完了すると画面に保存先が表示されます。ブラウザーは開きません。現在のアプリと設定はそのままです。展開・インストール・置換・再起動は利用者が行います。

## 旧版から初めて移行する利用者へ

旧 macOS・Linux 版は、従来の更新用マニフェストを参照するため、新方式のリリースを検出できません。最初の一度は、次の手順で手動更新してください。

1. [最新安定版の Assets](https://github.com/mizucopo/video-trim-merger/releases/latest) から、自分の環境に合う製品 ZIP を取得します。`<version>` は同じリリースの版です。GitHub が自動表示する Source code 2件には、ビルド済みアプリは含まれません。
2. ZIP を新しいフォルダに展開します。作業を保存して旧版を終了し、Windows では `.exe`、macOS では `.app`、Linux では実行権限のある `.AppImage` を起動します。
3. 新しい版が起動し、設定を引き継いだことを確認します。次の安定版からはアプリの更新画面で ZIP を取得できます。

- **Linux x86_64** (`x86_64-unknown-linux-gnu`) では `video-trim-merger-<version>-linux-x86_64.zip` を使います。
- **Windows x64** (`x86_64-pc-windows-msvc`) では `video-trim-merger-<version>-windows-x64.zip` を使います。
- **Windows ARM64** (`aarch64-pc-windows-msvc`) では `video-trim-merger-<version>-windows-arm64.zip` を使います。
- **macOS ARM64** (`aarch64-apple-darwin`) では `video-trim-merger-<version>-macos-arm64.zip` を使います。

macOS ARM64 の Homebrew Cask も同じ製品 ZIP を使います。Cask で導入した場合は引き続き Homebrew から更新できます。[Tap への通知と確認](homebrew-tap-notification.md)は配布側の設定です。

## 共通ダイアログを組み込む

`use_tauri=true` と `release_type=tauri` で共通処理を生成します。配布ワークフローは実行先が GitHub.com の `mizucopo/video-trim-merger` と一致しなければ停止します。新規アプリには次の設定が入っています。既存アプリでは Copier 更新後に接続箇所を確認してください。

1. `src-tauri/Cargo.toml` に `tauri-plugin-dialog = "2"` を追加し、Tauri のビルダーに `.plugin(tauri_plugin_dialog::init())` を一度だけ登録します。既存の登録があればそのまま使います。保存ダイアログは Rust から開くため、WebView にファイル書き込み権限を付ける必要はありません。
2. `src-tauri/src/lib.rs` で `mod update_commands;` と `mod update_policy;` を宣言します。`src-tauri/src/update_commands.rs` の `update_commands::check_update`、`update_commands::skip_update`、`update_commands::download_update` を全 OS で既存の `tauri::generate_handler!` に登録します。
3. ラベルが `main` の画面で、既存の `mountGui` の戻り値を `src/lib/updater.ts` の `startUpdater` に渡します。従来の `startUpdater(isBusy)` は起動時の確認だけを行うので、呼び出しを下記の形に変更します。登録は一度だけです。キャンセルに使う `core:resources:allow-close` は既定の `core:default` に含まれます。
4. 多言語アプリでは次のように表示言語と翻訳関数を渡します。言語変更時にも `refreshUpdater()` を呼びます。配色は `#app-update-dialog` の `--update-primary`、`--update-line`、`--update-surface` などで調整できます。

```ts
import { getVersion } from "@tauri-apps/api/app";
import { mountGui } from "./lib/tauri-gui.js";
import { startUpdater } from "./lib/updater.js";

const gui = mountGui({ main, header, settings, version: await getVersion(), translate: t });
const refreshUpdater = startUpdater(isBusy, { gui, getLocale, translate: t });
```

作業中や別の確認画面が開いている間は `isBusy()` が `true` を返すようにします。作業の開始・終了時と確認画面の `close` イベントで `refreshUpdater()` を呼びます。`isBusy()` が `false` に戻った時点で、保留していた通知または更新画面を再通信せずに表示します。手動確認を始めた設定画面は開いたまま結果を表示できるようにします。

生成時の見本は `getVersion()` で現在の版を取得します。WebView から版を取得できない場合も、起動時の更新確認は行います。

### 更新候補とスキップ設定

起動時と手動確認のどちらも、公開リポジトリ `mizucopo/video-trim-merger` の GitHub Releases API で `/releases/latest` を確認します。`src-tauri/src/update_policy.rs` は現在の版より新しい安定版だけを候補にします。取得失敗や安定版として解釈できないタグは確認失敗として扱います。起動時は確認失敗や新版なしの通知を出しません。

起動時の確認中に手動確認した場合は、同じ通信の結果を手動確認に使います。連打しても通信や更新画面は重複しません。手動確認では起動時のスキップ判定だけを適用しません。スキップした版が引き続き最新の更新候補なら、同じ画面からダウンロードできます。手動確認や画面を閉じる操作で保存済みの設定は解除されません。

「このバージョンはスキップ」を選ぶと、表示中の版を `app_local_data_dir()/skipped-update-version` に保存します。次の新版は再び案内します。既存のアプリ識別子を維持してください。ファイルを読めない場合は同じ WebView の `localStorage` にある旧設定 `tauri-updater.skipped-version` を参照します。「あとで」やダウンロードではこの設定を変更しません。

### 保存と失敗時の動作

保存先を決めた後に最新安定版と表示中の版をもう一度照合し、その版の対象 ZIP だけを取得します。別の OS・アーキテクチャ、古い版、Source code への切り替えは行いません。GitHub Releases API の `size` と `digest`（SHA-256）を照合してから ZIP を保存します。

- 保存先の選択をキャンセルすると、ZIP を取得せず、補足メッセージも表示せずに更新画面に戻ります。「ダウンロード」からもう一度保存先を選べます。
- ダウンロード中は「キャンセル」か Esc で中止できます。スキップ設定の保存中はボタンと Esc を無効にします。
- 拡張子のない名前には `.zip` を補います。別の拡張子や同名の既存ファイルを指定した場合は保存しません。別の名前か場所を選んでください。
- 該当 ZIP の欠落、通信や書き込みの失敗、検証エラー、キャンセルの際は完了を表示せず、未完了ファイルを製品 ZIP として残しません。

Windows ではエミュレーションで起動していてもホストのアーキテクチャを使います。Windows は ZIP の `Zone.Identifier`、macOS は隔離属性にダウンロード元を記録します。保存先がこれらの記録に対応していない場合は保存を中止します。OS のセキュリティ設定は変更しません。

## 配布側で旧方式を廃止する

- 新方式の初回公開までに、製品 README に上記の手動更新手順を載せます。旧版が使う `latest.json`、macOS の `.app.tar.gz`、macOS と Linux の旧更新用 `.sig` は製品 ZIP の検証には使いません。移行時点でこれらの生成と添付を終了します。Linux の AppImage は ZIP 内にだけ収録します。過去の Release とアセットは保持します。
- 旧 Updater プラグインと専用権限、インストールコマンド、置換・再起動処理、`UpdateGate` の登録と呼び出し、アプリ独自の更新処理を削除します。プロジェクト固有の依存を保ったまま npm と Cargo のロックファイルを更新し、`npm run check` を実行します。
- 旧プラグイン経由で有効だった macOS のシステムプロキシ設定を引き継ぐため、`src-tauri/Cargo.toml` の macOS 用依存で `reqwest` の `system-proxy` を有効にします。すでに製品側で追加した場合は同じ節の `reqwest` を1行にまとめます。Windows などの通信経路を変えないよう、共通の依存には追加せず、アプリが個別に指定した `.no_proxy()` も維持します。
- `src-tauri/tauri.conf.json` は既存プロジェクトで Copier が上書きしないため、製品側で旧設定を整理します。移行前の main の `.github/scripts/check-template-policy.py` が公開鍵を要求する場合だけ、移行 PR では未使用の `plugins.updater` を保持し、マージ後の次の PR で削除します。新しい配布ワークフローは旧更新専用の署名鍵を使いません。
- [配布検証](native-distribution-configuration.md)で Linux の AppImage とライセンスの同梱を確認します。製品用の `tests/gui-smoke.sh` は Linux でも第 2 引数で展開済み実行ファイル、第 3 引数で配布 ZIP を受け取ります。

## 配布結果を確認する

1. [公開ワークフロー](release.md)の対象タグと Latest を確認し、同じ Release に上記の製品 ZIP 4本だけが添付されていることを照合します。
2. 各対応環境で、この共通画面を備えた一つ前の版またはテスト用の旧バージョンからダウンロードします。ダイアログのキャンセル後に別名での保存を試します。選んだ保存先とファイル名、サイズ、SHA-256 を照合し、実行中のアプリ、インストール先、設定に変更がないことを確認します。保存した ZIP は別の場所に展開して起動します。
3. テスト環境で該当 ZIP がない場合、通信断、保存失敗、検証エラー、キャンセルも試し、誤った完了表示や不完全な ZIP が残らないことを確認します。
4. Tap 側の Cask が同じ版の macOS ARM64 用 ZIP を取得でき、URL と SHA-256 が一致することを確認します。
