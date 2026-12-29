# 書き出しの工程別計測

## ログの場所

保存先を選ぶと、アプリのログフォルダに直近の書き出しの `export-timing.log` が作成されます。素材名、パス、エラー本文は記録しません。ログを書き込めなくても処理は続きます。

- macOS は `~/Library/Logs/dev.mizu.video-trim-merger/`
- Windows は `%LOCALAPPDATA%\dev.mizu.video-trim-merger\logs\`
- Linux は `${XDG_DATA_HOME:-~/.local/share}/dev.mizu.video-trim-merger/logs/`

`stage` は工程、`method` と `audio` は処理方式、`elapsed_us` は実際にかかった時間（マイクロ秒）です。破損診断・全体変換・最終復号検査では `decoder` に映像の復号方式を記録します。`complete=false` はその工程が失敗または中止されたことを示します。再試行も同じファイルに残ります。

## 工程の見方

次の場所にある `export-timing.log` を開きます。各行は工程を終えた順に並びます。たとえば、次の行は 2 区間の破損診断が合わせて約 0.19 秒で終わったことを示します。

```text
stage=diagnosis method=ffprobe_pair audio=- elapsed_us=188443 decoder=cpu complete=true
```

| stage                                | 計測対象                                                                                                                                                           |
| ------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `diagnosis`                          | 元映像の厳密な復号と PTS 照合。1 区間は `ffprobe`、2 区間同時は `ffprobe_pair`                                                                                     |
| `packet_scan`                        | パケット走査。ハッシュ付きは 1 本で `sha256`、2 本同時で `sha256_pair`。時刻などの走査だけなら `plain`                                                             |
| `splice` / `partial`                 | 切り口とコピー再開後の映像処理 / 区間ファイルの作成。映像は `copy` または実行したエンコーダー名。音声の方式がトラックごとに違う場合は `mixed`                      |
| `full_encode`                        | 全体変換の区間ごとのエンコード                                                                                                                                     |
| `mux`                                | コピーと結合を同時に行う `concat_copy`、単独の `direct_copy`、区間処理後の `concat_staged`、全体変換後の `concat_encoded`、つなぎ目の事前検証用の `preflight_copy` |
| `preflight_decode` / `boundary_seek` | つなぎ目の連続再生検査 / 事前検証のシークまたは出力の結合位置と末尾のシーク                                                                                        |
| `final_verify`                       | 出力のパケットや編集記録の照合、全体の復号、音声同期など、方式ごとの最終検証。出力の境界シークは別計測                                                             |
| `final_decode`                       | 最終検証のうち、FFmpeg による映像と全音声トラックの復号、対象映像のフレーム数照合                                                                                  |
| `render_attempt`                     | 直接コピー、区間処理、全体変換の各試行。GPU から CPU に切り替えた場合は試行ごとに 1 行                                                                             |

`render_attempt` はその試行中の各工程を含みます。`final_verify` も検証中の `packet_scan` と `final_decode` を含むため、全行を足すと重複します。各工程の完了は保存成功を意味しません。保存先の選択、承認待ち、検証後のファイル設置は計測に含めていません。

`decoder` は `diagnosis`、`full_encode`、`final_decode` の映像の復号方式です。その他の工程では `-` です。たとえば `stage=full_encode method=h264_videotoolbox` で `decoder=cpu` なら、CPU で復号し、VideoToolbox でエンコードしています。失敗した行では試みた方式を示します。

Windows で GPU 支援による全体変換を行うときは、NVENC には NVDEC（`decoder=cuda`）、AMD Radeon の AMF には `decoder=amf`、Intel Arc などの Quick Sync Video には `decoder=qsv` を優先します。復号に失敗すると、同じ `method` で `decoder=d3d11va` を試し、これも失敗すると `decoder=cpu` に戻ります。Media Foundation は D3D11VA から開始します。macOS は VideoToolbox（`decoder=videotoolbox`）から CPU に切り替えます。GPU 支援がオフの場合や入力が対象外なら最初から `decoder=cpu` です。

採用区間のフレームの時間基準・整数 PTS・枚数が CPU 診断と一致しない場合は、未完了の `full_encode` の後に同じ `method` で直接 `decoder=cpu` の行が続きます。フレームレート補正や末尾の補完より前に時刻を取り出し、映像の欠落を見逃さないようにします。`diagnosis` と `final_decode` は常に CPU です。

通常の全体変換で選ばれた復号方式と診断・最終検証のログを実機で確認するには、Windows または macOS で次を実行します。

```sh
VIDEO_TRIM_TEST_REQUIRE_DECODE_BACKEND=1 VIDEO_TRIM_TEST_REQUIRE_GPU=1 cargo test --locked --manifest-path src-tauri/Cargo.toml --lib normal_export_selects_decoder_after_diagnosis -- --ignored --nocapture
```

## ハードウェア復号の比較

全体変換への導入前に Apple M6、macOS、FFmpeg 9.1 で測った結果です。短い合成素材では、正規化の復号を VideoToolbox に切り替えると、どの組み合わせでも書き出し時間が延びました。CPU の負荷と処理時間は別々に評価してください。

| 入力  | エンコーダー      | 正規化の CPU → VideoToolbox 復号 (ms) | 診断開始から最終検証まで (ms) |
| ----- | ----------------- | ------------------------------------: | ----------------------------: |
| H.264 | libx264           |                             653 → 788 |                   1250 → 1383 |
| HEVC  | libx264           |                             797 → 916 |                   1433 → 1643 |
| H.264 | h264_videotoolbox |                             607 → 701 |                   1271 → 1386 |
| HEVC  | h264_videotoolbox |                             613 → 682 |                   1365 → 1568 |

映像は 1920 × 1080、30 fps、6 秒、GOP 30、B フレームなし、BT.709、8-bit 4:2:0、音声は 48 kHz AAC です。先頭 0.2 秒を除く同じ編集を全体変換で比較しました。各方式 1 回のウォームアップ後、実行順を入れ替えて各 3 回測定した中央値です。事前の方式比較（1 素材あたり約 2.3 秒）、エンコーダーの選択と事後の出力比較は表に含みません。この表には長時間素材や Windows・Linux での測定値は含めていません。

### 実機での再現

リポジトリのルートで実行します。macOS では VideoToolbox、Windows・Linux では既定で CUDA 経由の NVDEC を試します。2 行目はエンコードにも GPU を使い、Windows では選ばれたエンコーダーに対応する復号方式を試します。

```sh
VIDEO_TRIM_TEST_REQUIRE_DECODE_BACKEND=1 cargo test --locked --manifest-path src-tauri/Cargo.toml --lib compare_hardware_decode -- --ignored --nocapture
VIDEO_TRIM_TEST_REQUIRE_DECODE_BACKEND=1 VIDEO_TRIM_TEST_REQUIRE_GPU=1 cargo test --locked --manifest-path src-tauri/Cargo.toml --lib compare_hardware_decode -- --ignored --nocapture
```

Windows で特定の復号方式を必須にして比較するには、`compare_hardware_decode` で `VIDEO_TRIM_TEST_REQUIRE_DECODE_BACKEND` の値を `amf`、`qsv`、`cuda`、`d3d11va` のいずれかにします。次は Radeon を使う PowerShell の例です。Intel Arc では `amf` を `qsv` に置き換えます。

```powershell
$env:VIDEO_TRIM_TEST_REQUIRE_DECODE_BACKEND = "amf"
try {
    cargo test --locked --manifest-path src-tauri/Cargo.toml --lib compare_hardware_decode -- --ignored --nocapture
} finally {
    Remove-Item Env:VIDEO_TRIM_TEST_REQUIRE_DECODE_BACKEND
}
```

- FFmpeg にデバイス上のフレーム形式を指定し、`hwdownload` で取り出します。必須モードでは指定の復号経路が使えないときや CPU と一致しないときにテストが失敗します。通常の追加テストでは小さい映像で CPU への切り替えも確認します。
- 色変換やフレームレート補正の前に、厳密な ffprobe のパケット・フレームと FFmpeg の復号結果を比較します。時間基準、整数 PTS、長さ、全フレームの画素の SHA256 を照合します。出力は映像の表示時刻と長さ、音声の時刻・長さ・スキップ数・SHA256 を照合し、libx264 では映像パケットの SHA256 も比較します。
- 破損した参照フレームは後続の復号にも影響します。別の合成素材で H.264 の 80 番目のパケット後半を壊すと、CPU は 180 フレームを出力し、VideoToolbox は 79 フレームで停止しました。直接コピーは事前診断を省くため、最終検証を含めて CPU の検査を残します。HDR、回転情報付き、非対応形式もハードウェア復号の比較対象から外します。

### macOS でのデコーダーの確認範囲

`decoder=videotoolbox` で確認できるのは FFmpeg が使った復号経路です。[FFmpeg 9.1 の指定](https://github.com/FFmpeg/FFmpeg/blob/n9.1/libavcodec/videotoolbox.c#L782-L789)では HEVC で VideoToolbox 内部のソフトウェア復号が許容されます。テストは [Apple のセッション属性](https://developer.apple.com/documentation/videotoolbox/kvtdecompressionpropertykey_usinghardwareacceleratedvideodecoder)を直接取得していません。

この Mac では別途、1080p の合成動画を FFmpeg で復号中に `ioreg -r -c AppleAVDUserClient -l -w 0` の `ClientPID` と FFmpeg の PID を照合しました。H.264・HEVC ともに VideoToolbox 経由のときだけ専用デコーダーへの接続を確認しました。これは別試行での観測で、表の全試行・全フレームのハードウェア使用を保証するものではありません。

## 診断の並列数を決めた根拠

ffprobe 9.1 のスレッド数未指定時は実測で CPU 約 1 コア分でした。合成した 1080p の H.264 素材 10 秒では、単体の ffprobe の中央値が未指定で 349 ms、1 スレッドで 351 ms、2 で 201 ms、4 で 125 ms でした。一方、キーフレームの後半を壊すと 2・4 スレッドで次のフレームの PTS が余分に現れる例があり、HEVC でも検査区間の終端付近で復号結果が変わりました。デコーダーの設定を維持し、独立した ffprobe の呼び出しだけを最大 2 件まで並行して実行します。

利用可能な論理 CPU が 4 以上で、連続する検査区間がともに 4 秒以上のときに限ります。復号用の画像、パケット表、読み取り負荷を抑えるため、各素材は 3840 × 2160 相当の画素数、100 万フレーム、平均 64 Mbps を上限とし、不明な項目がある場合は直列で処理します。採用範囲の前後 2 秒を含めて重なる区間は従来どおり統合します。1 区間を途中で分割しません。

### 合成素材による比較

Apple M6、メモリ 32 GB、macOS、FFmpeg 9.1。映像は `testsrc2` の 1920 × 1080、30 fps、10 秒、B フレームなし、GOP 30、音声は 48 kHz の AAC。直列と変更後の実行順を入れ替えて各 3 回測定した診断時間の中央値です。2 区間では 2.5 ～ 7.5 秒を手動除外し、前後の余白を含めて 0 ～ 4.5 秒と 5.5 ～ 10 秒を検査しました。

| 素材              | 内蔵 SSD 直列 → 変更後 (ms) | 外付け SSD 直列 → 変更後 (ms) |
| ----------------- | --------------------------: | ----------------------------: |
| H.264 1 本 1 区間 |                   340 → 341 |                     344 → 343 |
| H.264 1 本 2 区間 |                   345 → 188 |                     351 → 188 |
| H.264 2 本        |                   689 → 357 |                     696 → 357 |
| HEVC 1 本 1 区間  |                   525 → 520 |                     525 → 524 |
| HEVC 1 本 2 区間  |                   516 → 282 |                     520 → 282 |
| HEVC 2 本         |                  1050 → 544 |                    1057 → 545 |

内蔵 SSD で、同じ H.264 素材から合計 4.2 秒を残す全体変換のテストでも比較しました。診断開始から最終検証までの参考値（各 1 回）は、1 本の先頭と末尾をつなぐ場合に libx264 で 1210 → 1046 ms、VideoToolbox で 1481 → 1288 ms。2 本から各 2.1 秒を残す場合に libx264 で 1226 → 1065 ms、VideoToolbox で 1418 → 1271 ms でした。各ケースで映像の表示時刻と長さ、音声の時刻、長さ、スキップ数とハッシュの一致を確認しました。

短い合成素材を繰り返し読むため、OS のファイルキャッシュが効く条件での測定です。長時間素材、HDD やネットワーク経由の読み込み、他の CPU・GPU での速度は未確認です。

## 元映像のパケット走査

無劣化コピーから区間処理に移るときは、同じ書き出しで取得した元映像のパケットを引き継ぎます。引き継いだ素材には 2 回目の `packet_scan` がありません。ファイル ID、サイズ、更新日時と変更時刻、採用区間、トラック、ffprobe の実体・版・引数が一致し、SHA256、時刻、パケット数を確認できた場合に限ります。破損の自動除外や診断の欠落があれば再走査し、選択時から元ファイルが変わった場合は書き出しを止めます。保持するのは合計 100 万パケットまでです。元映像の復号による破損検査と、出力の検証は別に実行します。

macOS、FFmpeg 9.1 で H.264 の合成素材 2 本（各 320 × 180、25 fps、4 秒、音声なし）を用意し、2 本目の先頭 0.04 秒を除外しました。`scans_each_source_once_when_the_last_cut_prevents_copy` でコピー開始から区間処理の承認待ちまでを測ると、元映像の走査は 4 回から 2 回、ウォームアップ後 10 回の中央値は 102.4 ms から 96.9 ms になりました。版の再確認と破損診断を含みます。

コピー中は先の素材で処理方法が変わることがあるので、順番に読みます。区間処理の準備では、利用可能な論理 CPU が 4 以上で、連続する別々の素材がともに 80 MiB 以下と分かり、両方に走査が必要な場合に最大 2 本を同時に読みます。入力順は維持します。

H.264 と 48 kHz AAC の MP4 を 2 本ずつ使い、ffprobe の起動から SHA256 付きの出力読み取りまでを直列と 2 並列で交互に測定しました。ウォームアップ後各 12 回の中央値は、合計 1.90 MB で 40.7 → 21.7 ms、合計 139.05 MB で 499.2 → 266.4 ms でした。全試行でパケット、PTS/DTS、ハッシュとストリーム情報の出力は一致しました。ローカルのファイルキャッシュが効いた状態で、Rust 側の解析時間は含みません。低速ディスクやネットワーク経由での効果は未確認です。
