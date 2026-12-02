# Rust・Tauri の共通品質・配布設定

通常の品質ゲートと公開条件は既定値のまま変わりません。コードやワークフローを複製せず、必要な機能を Copier の回答で選んでください。

## Rust の品質ゲート

- `rust_quality_ffmpeg: true` は Linux の品質ゲートに FFmpeg と ffprobe を追加します。
- `rust_quality_unittest: true` は `tests/` の Python 標準 unittest を追加します。アプリ向け Python 設定は不要です。
- `rust_quality_gate: project` は製品テスト入口の `sh tests/check.sh` を呼びます。既定 `cargo` は共通の fmt / Clippy / test です。製品テストは製品リポジトリに置き、共通チェックを緩めないでください。

## 製品スモーク付き Rust ネイティブ PR

- `rust_quality_locked: true` は共通 Clippy とテストにも `--locked` を付けます。
- `rust_quality_build_release: true` は Linux 品質ゲートに `cargo build --release --locked` を追加します。Linux 以外の追加 quality job と重複させません。
- `use_gh_actions_native_pr: true` と `rust_native_pr_packaged_smoke` を指定すると、Rust 配布の `distribution-targets` と `native-distribution` を共通化します。既存の Cargo version を使って共通 builder が1度だけ配布アーカイブを作成し、製品スモークが通った成果物だけを保持します。
- スモークは Python 3.14 で `--target TARGET --output DIRECTORY --verify-existing` を受け取り、作成済みアーカイブを読み取るテストです。`tests/` または `.github/scripts/` 内の Python ファイルを `rust_native_pr_packaged_smoke` で指定します。公開側も同じ契約を提供する構成では、同一の製品テストファイルを使えます。一般 native hook とは併用しません。

## 証跡付き Rust CLI 配布

`use_rust: true`、`use_gh_actions_release: true` で `rust_verified_distribution` に空でない mapping を指定します。これは PR の4種までのネイティブ配布検証を含むため、簡易 `use_gh_actions_native_pr` と併用しません。ターゲットは `rust_release_targets` を使い、PR と Release で揃えます。公開ラベルや main での採番方式は共通版の既存ルールを維持します。

| 設定                 | 契約                                                                                                                                |
| -------------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| `compatibility`      | `standard`（既定）または `linux-glibc-2.35-macos-14-static-msvc`（Ubuntu 22.04、macOS 15 ランナー上で 14 向け、Windows static CRT） |
| `license_check`      | `sh scripts/…`。ロック済み配布依存のライセンス確認。PR と配布ビルドより先に実行                                                     |
| `setup_posix`        | `sh scripts/… "$RUNNER_TEMP/ffmpeg"`。Linux/macOS で追加の動画ツールを用意し `bin/` を PATH に登録                                  |
| `setup_windows`      | `scripts/….ps1 -Prefix …`。Windows の対応ツールを用意                                                                               |
| `stage`              | 共通ビルダーが `RUST_RELEASE_STAGE_DIR`、`RUST_RELEASE_TARGET`、`RUST_RELEASE_TAG` を渡す。製品固有の配布ファイルを追加             |
| `smoke_archive`      | `sh scripts/… TARGET ARCHIVE`。公開をせず製品固有の実行時・実データ検査                                                             |
| `verify_artifacts`   | `python -I scripts/… verify DIRECTORY VERSION COMMIT`。共通の対象・由来・checksum 検査に製品固有の配布証跡検査を追加                |
| `windows_test`       | Windows で `tests/distribution.sh` と指定 Cargo integration test を先に実行                                                         |
| `windows_arm_repeat` | Windows ARM に限り `{target: "integration-test", name: "test_name"}` で指定のテストを3回実行                                        |

公開時は番号 commit とタグ、全ネイティブ成果物、各アーカイブの checksum と必要な証跡を確認します。既存のアップロード済みファイルとバイトが違う場合は停止し、上書きしません。途中失敗で残った空の draft プレースホルダーだけを再検証の上で取り除けます。公開と Latest 昇格の前に、アップロード済みファイルをダウンロードして再検証します。

## Tauri の配布ライセンス・NOTICE

`tauri_distribution_licenses` はリポジトリ相対の `.txt` / `.md` ファイルのリストです。Linux と Windows の ZIP には実行ファイルと並べて同梱します。macOS は `Contents/Resources/licenses/` の同名ファイルをソースと照合します。実際のライセンス内容は製品が管理し、同名の内容が異なるファイルは指定できません。

## Tauri の配布 ZIP と起動検証

Linux x86_64 は Ubuntu 22.04 runner でビルドした ELF を ZIP に収録します。利用環境には WebKitGTK 4.1、GTK 3、アプリが使うシステムライブラリが必要です。Linux の CI は Xvfb 上で起動します。

`tauri_distribution_smoke_script` は `scripts/` または `tests/` にある LF 改行の Bash スクリプトです。`TARGET EXECUTABLE ZIP` を引数として受け取ります。`EXECUTABLE` は検証用に展開したアプリの実行ファイルで、macOS では `.app` 内にあります。製品が WebView の起動を知らせる場合は、このスクリプトで通知を待ち、起動失敗やタイムアウトを非ゼロ終了にします。起動したプロセスは成功・失敗時ともにスクリプトで終了させてください。指定すると、ZIP を作るネイティブ PR と公開前配布の両方で実行します。Windows では Git Bash を使います。

`use_native_pr_hook=true` はネイティブ PR の各 runner で製品の準備と品質ゲートを実行します。`tauri_release_native_hook=true` を選ぶと公開前にも同じ hook を実行します。`before` で FFmpeg 等の外部ツールを準備し、後続のステップにも必要な環境は `GITHUB_PATH` または `GITHUB_ENV` で引き継ぎます。`after` でライセンス、Rust コアの locked テストなどを実行できます。
