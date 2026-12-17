# Tauri 公式 Updater の導入

公開 GitHub.com リポジトリに安定版を配布する Tauri 2 アプリ向けです。Linux AMD64 と macOS ARM64 の Updater は必須です。インストールには利用者の確認が必要です。

## アプリごとの設定

1. `npm install` 後に、信頼できる端末で `npm run tauri -- signer generate -w ~/.tauri/PROJECT-updater.key` を実行します。別のアプリには別の鍵を作成します。既存アプリでは公開済みの版と同じ鍵を使います。Tauri Updater は Ed25519 鍵を使用します。Minisign 2.0.0 の既定で生成される SLH-DSA 鍵は非対応です。
2. `src-tauri/tauri.conf.json` の `plugins.updater` に `pubkey`（`.pub` の内容）、`endpoints: []`、`requireSignedVersion: true` を設定します。ライセンスは `bundle.resources` の `licenses/` に配置し、`use_tauri=true`、`release_type=tauri` で Copier を更新します。公開元は `mizucopo/video-trim-merger` に固定され、GitHub Actions の `GITHUB_REPOSITORY` と照合されます。
3. 公開リポジトリの Actions secrets に、秘密鍵ファイルの内容を `TAURI_SIGNING_PRIVATE_KEY`、設定したパスワードを `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` として登録します。秘密鍵・パスワードを Copier の回答、ソース、ログ、CI 成果物へ入れないでください。署名ステップは main を起点に検証した採番コミットを使います。生成先の PR では署名鍵を使いません。
4. npm と Cargo のロックファイルを更新します。既存アプリでは生成された `src-tauri/src/lib.rs` を参照し、Updater プラグイン、共通の状態とコマンドを既存の builder に登録します。手順は[共通ダイアログの組み込み](#共通ダイアログを組み込む)を参照してください。ベースの `src-tauri/tauri.conf.json` では `plugins.updater.endpoints` を空配列とし、`requireSignedVersion: true` を保持します。対象の安定版ビルドだけに署名付き配布設定と公開先が入ります。

## 安定版の配布物と導入方法

対象は `x86_64-unknown-linux-gnu`、`x86_64-pc-windows-msvc`、`aarch64-pc-windows-msvc`、`aarch64-apple-darwin` の4種類です。署名付き更新は Linux x86_64 と macOS ARM64 に提供します。

- **Windows x64** の ZIP は `<repository>-<version>-windows-x64.zip` です。展開して利用します。この ZIP はアプリ内更新に対応していないため、新版も手動で入れ替えてください。
- **Windows ARM64** の ZIP は `<repository>-<version>-windows-arm64.zip` です。展開して利用します。この ZIP はアプリ内更新に対応していないため、新版も手動で入れ替えてください。
- **macOS ARM64** の ZIP は `<repository>-<version>-macos-arm64.zip` です。展開した `.app` をインストールします。同じ `.app` から署名付き更新用の `.app.tar.gz` も作成し、公開します。
- **Linux x86_64** は `<repository>-<version>-linux-x86_64.AppImage` を配布と更新の両方に使います。初回は書き込み可能なディレクトリに保存し、実行権限を付けて起動してください。

### Linux x86_64 の AppImage

安定版の `latest.json` は `linux-x86_64` に AppImage のタグ付き URL と対応する `.sig` の内容を記録します。プレリリースと PR は署名も更新先も持たない AppImage で起動を確認します。[Tauri 公式のビルド形式](https://v2.tauri.app/plugin/updater/#building)

### macOS ARM64 の Homebrew Cask

安定版の ZIP を Cask で配布するには、[Homebrew Tap 通知](homebrew-tap-notification.md) に従って `mizucopo/homebrew-tap` への通知を有効にします。Cask と ZIP は同じアプリバンドルと安定版マニフェストを使います。実機での更新確認と対応版の公開後に、Tap 側で `auto_updates true` を設定します。

## リリースと鍵の運用

署名付き更新の対象ごとに更新ファイルと対応する `.sig` を公開します。採番コミット・タグ・署名に記録されたバージョンをそろえ、全対象の署名、バージョンおよびタグ付きダウンロード URL を検証したあとに `latest.json` を含む Release を公開します。アプリは `https://github.com/mizucopo/video-trim-merger/releases/latest/download/latest.json` を参照します。プレリリースでは更新用の署名とマニフェストを公開せず、この URL の配布先を切り替えません。

GitHub Release を Latest にする操作は共通ワークフローに任せてください。ドラフトの再実行では完成した配布物を保持し、未完了分を補います。macOS ZIP が未登録で再ビルドした場合は ZIP と更新アーカイブに同じアプリが入っていることを確認します。既存の正常な公開済み成果物は再アップロードしません。失敗した実行は [リリース手順](release.md) に沿って復旧してください。公開済み成果物の修復が必要な場合は、修正を反映した新しい版を公開します。

秘密鍵とパスワードの復元手段を、アプリごとにアクセスを制限した保管先に用意します。紛失、漏えい、失効時は署名と公開を停止し、Actions secrets を無効化または差し替えます。既に配布されたアプリは組み込まれた公開鍵を信頼するため、新しい鍵を含む版への手動再インストールを案内します。失効した秘密鍵での更新配布は行いません。

## macOS ARM64 の更新と起動確認

Tauri の更新署名は、取得したアーカイブと版が開発元の配布物に一致することの検証に使います。Developer ID Application 署名と Apple の公証は、macOS がアプリの起動を評価するための仕組みです。Apple の署名・公証を利用する場合は、配布物を Gatekeeper が受け入れることを確認します。OS 署名用の証明書と認証情報はアップデート鍵と別に管理します。

共通の `src-tauri/src/macos_app_update.rs` と、その中に埋め込む `src-tauri/src/macos_replace.jxa` が ad-hoc 署名のアプリを次の手順で更新します。独自の適用処理でも同じ手順を守ります。

1. 利用者が更新を選んだら、作業を安全に終えられることを再確認します。Tauri 公式 Updater で更新の署名と版を検証します。署名が不正な場合やインストールに失敗した場合は、旧版を保持して適用エラーを表示します。
2. macOS では、Tauri Updater が展開した新版バンドルに旧版の隔離属性が引き継がれない場合があります。インストール先と同じボリューム上に新版を準備し、新版用の隔離情報を macOS に設定してから、設置済みのバンドルを置き換えます。起動の許可は新版に対する利用者の判断に委ねます。隔離情報を設定できなければ置換を中止し、旧版を保持します。
3. 置換の成功後、旧プロセスを終了し、LaunchServices を通じて新版の起動を試します。macOS で起動が止まった場合は、新版が設置済みであることを案内し、利用者が配布元を確認したうえで該当アプリの起動を許可できるようにします。既定の再起動処理から実行ファイルを直接起動するフォールバックも、ad-hoc 版の適用経路から外します。Gatekeeper と TLS の検証は有効のまま使います。

### 管理者の承認と復旧

通常は一度の交換で設置します。アプリの隣に作業領域を作成できない場合は、同じボリュームの一時領域を使います。最終的な置換に権限が必要な場合だけ macOS が管理者の承認を求めます。承認後に設置先と新版を再確認します。拒否した場合や読み取り専用の場合は更新を中止します。アプリを終了し、管理者に公式リリースの macOS 用 ZIP から書き込み可能な場所へ手動でインストールするよう依頼してください。

交換に未対応のボリュームでは、旧版をアプリと同じ階層の `.tauri-rollback-*/previous.app` に退避し、新版の移動に失敗したら元に戻します。退避中に置換処理が異常終了した場合も、別のプロセスが退避した旧版と元の場所を確認して復元を試みます。途中で電源が切れたり、元の場所に別のファイルが作られたりして復元できない場合も退避先を残します。管理者はアプリを終了したうえで Finder で隠しファイルを表示し、旧版の識別子と版を確認してください。元の場所に別のファイルがあれば上書きせずに確認し、空いていれば旧版を元の名前に戻します。

### 実機での確認

- 一般ユーザーが書き込める場所と管理者が管理する場所で更新し、前者では承認なし、後者では承認後に更新できることを確認します。
- 承認を拒否した場合、準備後に設置先を変更した場合、読み取り専用の場所で試した場合は、旧版を保持し、再起動せずに手動更新の案内が表示されることを確認します。
- 更新後は `codesign --verify --deep --strict` と `xattr -p com.apple.quarantine` で署名と隔離情報を確認し、LaunchServices 経由の起動と利用者データの引き継ぎを確認します。

Apple Silicon で署名不正時の旧版保持、更新先の版と実行権限を確認します。置換の成否と、macOS の案内や起動の結果をそれぞれ記録してください。ZIP、署名付き更新アーカイブ、Tap 通知が同じ安定版でそろうことも確認します。

[Apple の公証ガイド](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution) · [Mac でアプリを安全に開く](https://support.apple.com/ja-jp/102445)

## 共通ダイアログを組み込む

1. `src-tauri/src/update_policy.rs` と `src-tauri/src/update_commands.rs` を取り込みます。`lib.rs` と同じ builder に `.manage(update_policy::UpdateGate::default())` を一度だけ登録します。既存の `generate_handler!` に `should_offer_update`、`skip_update`、`download_update`、`install_update` を追加し、生成例の OS 条件を保ちます。
2. `src-tauri/capabilities/updater.json` のプラグイン権限はメイン画面の `updater:allow-check` だけです。移行時は旧 `updater-install.json` と、直接インストールや再起動ができる権限を外してください。更新専用に使っていた Process プラグインも不要です。
3. `src/lib/updater.ts` の `startUpdater(isBusy)` をメイン画面のマウント後に一度呼び、戻り値の関数を作業状態が変わるたびに呼びます。`isBusy()` はアプリ側で定義し、下記の Rust 側の作業登録と併用します。

Linux x86_64 では `src-tauri/src/appimage.rs` も取り込みます。旧ダイアログ用の `download_appimage` と `install_appimage` は登録から外します。共通コマンドが署名と版を検証し、元の AppImage と同じファイルシステムに新版を準備して実行権限を引き継ぎ、同期後に元のパスに置き換えます。

起動時の確認はバックグラウンドで一度だけ行います。通信失敗、タイムアウト、更新なし、対象外のときは何も表示しません。作業中は案内を保留します。「更新して再起動」を選んだときだけダウンロードし、作業状態を再確認してから適用します。ダウンロード中に作業が始まった場合や Rust 側が適用を拒んだ場合は、作業終了後にもう一度「更新して再起動」を選んでください。

### 表示と翻訳を調整する

`src/lib/update-dialog.ts` が画面と操作を管理し、専用の `src/lib/update-dialog.css` を読み込みます。通常のボタンには影響しません。配色を合わせるには、アプリの CSS で `#app-update-dialog` に `--update-primary`、`--update-primary-hover`、`--update-primary-ink`、`--update-line`、`--update-surface` などを指定します。

日本語のみなら `startUpdater(isBusy)` のまま使えます。多言語アプリでは以下のように言語と翻訳関数を渡し、作業状態や言語が変わるたびに `refreshUpdater()` を呼びます。進捗と直前のエラーも再表示されます。

```ts
const refreshUpdater = startUpdater(isBusy, {
  getLocale,
  translate: t,
  formatError: (error) =>
    typeof error === "string"
      ? localizeBackendError(error)
      : t("アップデートを適用できませんでした。"),
});
```

`translate` には日本語の原文が渡されます。macOS の注意文では訳文の `{appName}` にアプリ名が入ります。既定は Copier の `tauri_product_name` です。`appName` で上書きでき、起動許可の案内が必要な場合だけ `macosLaunchApproval` を有効にできます。省略時は macOS で表示します。

### アプリ独自のコマンドから同じ画面を使う

アプリが更新候補を管理している場合は、表示対象の版が決まった時点で `src/lib/update-dialog.ts` の `createUpdateDialog` を一度呼びます。既存の更新確認と `startUpdater` を二重に起動しないでください。例えば、配布ページを開く機能があるアプリでは次のように渡します。

```ts
const refreshUpdater = createUpdateDialog({
  currentVersion,
  version,
  isBusy,
  macosLaunchApproval: false,
  primaryLabel: "リリースページを開く",
  async onPrimary() {
    await openReleasePage(version);
    return "dismiss";
  },
  onSkip: () => saveSkippedVersion(version),
  onDismiss: releaseOffer,
});
```

- 表示設定と戻り値の使い方は `startUpdater` と同じです。直接呼び出す場合の `appName` の既定は画面タイトルです。`onDismiss` は「あとで」、Esc、×、スキップ成功、主操作の `"dismiss"` で一度だけ実行します。作業中の一時的な非表示では候補を保持します。
- `onPrimary({ progress, interrupted })` では `progress("…")` で経過を伝えます。準備中に作業が始まった場合は `interrupted()` が真になります。適用前に確認し、作業が始まっていたら適用せずに戻って再操作を待ちます。適用の排他制御と署名検証は引き続きアプリ側で行います。
- 戻り値なしで操作を再開し、例外時はエラーを表示します。`"dismiss"` は画面を閉じ、`"closeOnly"` は手動再起動の案内などを残して閉じる操作だけを許可します。`"restarting"` は再起動まで全操作を無効にします。

## スキップ設定を引き継ぐ

現在の版より新しい安定版だけが候補です。「このバージョンはスキップ」を選ぶと、表示中の版を `app_local_data_dir()/skipped-update-version` に保存します。再起動後もその版だけを除外し、次の新版は案内します。初期フォーカスは「あとで」です。「あとで」・Esc・右上の × では設定を変更しません。保存や更新の処理中は閉じる操作も無効です。保存に失敗すると画面にエラーを表示し、再試行できます。

- Voice Live Comment と同じ形式のファイルはそのまま読みます。既存のアプリ識別子を維持し、別アプリには別の識別子と WebView のデータ領域を使ってください。
- 旧共通ダイアログの `localStorage` にある `tauri-updater.skipped-version` は、ファイルを読み取れない場合の予備として同じ WebView から参照します。次に明示的にスキップするとファイルに保存し、以後はそちらを優先します。移行のための初期化や旧キーの削除は不要です。

### 独自の更新画面で使う

公式プラグインの `check()` が返す `Update` を使う場合、`src/lib/update-preferences.ts` の `await shouldOfferUpdate(update)` が真のときだけ表示します。スキップボタンで `await skipUpdate(update)` を実行し、失敗時は画面を残してエラーを伝えます。案内が不要になったら `update.close()` で解放します。

Rust 側で候補を管理する場合も `UpdateOffer` を使えます。例えば Windows ではリリースページを案内し、Linux と macOS では署名付き更新を適用するアプリでも、版の判定と保存を共通化できます。旧ダイアログから移行する場合は画面から `legacySkippedVersion()` の戻り値を確認コマンドの `legacySkip` に渡します。旧設定がない場合は `None` で構いません。

```rust
use crate::update_policy::UpdateOffer;

// 確認コマンドで取得した候補を保持し、表示する版を返す。
let offer = UpdateOffer::new(&app, &candidate_version, legacy_skip.as_deref())?;
let version = offer.version().to_owned();
state.pending = Some(offer);
Some(version)
```

スキップ用の Rust コマンドでは同じ保留状態をロックします。`state.pending.as_ref().ok_or("候補がありません")?.skip(&displayed_version)?;` が成功したら `state.pending = None;` として画面を閉じます。閉じるだけの操作では候補を破棄します。配布ページの取得と表示、署名付き配布物の選択はアプリ側で行います。

## 作業と適用・再起動を排他制御する

同一プロセス内のすべての開始経路で、builder に登録した同じ `UpdateGate` を使います。画面、ショートカット、バックグラウンド処理のどこから始まる作業でも、開始前に `begin_work()` を呼びます。複数の作業を同時に登録でき、最後のガードが破棄されるまで更新を開始できません。

```rust
use crate::update_policy::UpdateGate;

#[tauri::command]
async fn export_video(gate: tauri::State<'_, UpdateGate>) -> Result<(), String> {
    let _work = gate.begin_work()?;
    export_until_finished().await
}
```

コマンドから別のタスクを起動するときはガードをそのタスクに移し、接続や書き出しが完全に終わるまで保持します。イベント処理では `app.state::<UpdateGate>()` から取得できます。更新中なら作業を始めず、呼び出し元にエラーを返します。

独自の適用コマンドでも、利用者の確認後に次の順序で処理します。アプリごとの終了可否はガードの取得後に確認してください。

```rust
let _update = gate.begin_update()?;
ensure_ready_to_exit()?;
install_verified_package()?;
app.restart()
```

作業中や他の更新中なら即座に失敗します。待機や自動再試行は行いません。適用と再起動を同じガードの中で行い、途中のエラーやキャンセルではガードを破棄します。同期処理を別スレッドに渡す場合は `install_update` と同様にガードも移動し、呼び出し側がキャンセルされても実行中の処理を保護します。

## 実機で確認する

署名付き更新を有効にした配布形式ごとに、旧版から新版への更新を実機で確認します。起動時の操作、オフライン無表示、新版の表示、作業中の保留、「あとで」・Esc・閉じる、再起動後も続く版単位のスキップ、次の新版の通知、署名不正時の維持を確認します。
