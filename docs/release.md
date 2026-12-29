# 採番・公開

## 設定

- squash merge を使う。方式別公開方針、分類基準と投稿者・メンテナーの手順は [CONTRIBUTING.md](../CONTRIBUTING.md#リリース分類) に従う。通常のテスト・lint は公開の選択にかかわらず実行する。
- 手動公開では main branch を指定する。main 以外の branch・tag を指定すると、checkout・認証設定・採番の前に失敗し、main を指定する案内を表示する。
- 標準 GITHUB_TOKEN に contents:write と pull-requests:read を許す。main とタグへの直接 push を許す repository 設定を使う。force push は不要。PR 必須等の設定で拒否される場合は設定を確認し、workflow 側で保護を回避しない。
- バージョンの取得元、ロックファイル、公開タグは `.github/release.json` の `version` と `publication` に宣言する。
- [更新画面で取得する配布 ZIP と旧版からの移行手順](tauri-updater.md) を確認する。安定版の公開後に [Homebrew Tap へ通知](homebrew-tap-notification.md) するための設定も確認する。

Tauri の配布ジョブは起動時の main コミットから検証スクリプトを読み込む。その run の候補 SHA・候補 ref（削除後は確定タグ）・main の first-parent 履歴を確認してから、採番コミットへ切り替える。配布ワークフローの共有 Actions キャッシュは `cache-mode: none` で読み書きともに無効にする。品質検証とビルドにはリポジトリの読み取り権限を与え、Git 認証情報は checkout 後に残さない。

## 通常の流れ

PR 品質 CI → squash merge → 最新 main から採番して候補 SHA を固定 → 同じ Actions run でビルド・検証 → 競合を再確認 → 検証済み commit と正式タグを atomic push → 検証済み成果物を公開。

公開 workflow 全体は release-main の concurrency group に入り、queue:max、cancel-in-progress:false で直列化する。実行定義・script・設定が待機中に変わった場合は、その変更の新しい run に任せる。開始時点の最新 main の履歴を新しい順に確認し、前回採番以後で最後にマージされた PR 一つを選ぶ。どの方式でも、その PR の分類で公開の可否を判断する。main 上の commit と PR のマージイベントの対応で選び、作成日時・PR 番号・run の待機順をマージ順の代用にしない。未マージ PR、別 branch へのマージ、採番 commit は新しい公開の対象 PR にしない。

公開の可否は [CONTRIBUTING.md](../CONTRIBUTING.md#リリース分類) の方針に従う。マージイベントの証拠が取得できない場合は、古い PR の分類へ戻らず停止する。公開対象は現在の main 全体とする。

選んだ PR のマージイベント、記録された base SHA、main の first-parent 履歴、各 commit を取り込んだ PR の GitHub API 応答で、main に一つの commit として取り込まれたことを検証する。元 PR が複数 commit でも、通常の squash merge は受け入れる。merge commit と、base 以後の main に同じ PR の中間 commit がある複数 commit の rebase merge は、採番・公開の前に停止する。base の証拠や API 照会が不明な場合も停止する。

履歴の関連 PR は GraphQL で 50 commit ずつまとめて取得し、PR 接続のページ送りも確認する。古い base から commit ごとに REST リクエストを発行しない。GraphQL のエラー・部分応答・取得不能も公開前に停止する。

記録された base は、別 PR や直接 push による main 更新より古いことがあるため、base 以後の総 commit 数だけでは判定しない。base 以前の関連 commit と過去 PR の取り込み方を再検証したり、過去 PR の分類を集計したりしない。一つの commit だけを取り込む rebase と squash はこの証拠では区別できず、一つの main commit として受け入れる。GitHub のマージ方法は squash を選ぶ。

初回は新公開設定を導入した commit の親以後を対象とする。最初のラベル付き PR のマージ後、設定した初期 version を基準に方式ごとの規則で採番する。設定導入前の過去 PR や新規 repository の root commit は公開の対象にしない。main への通常変更は squash-merged PR で行う。

SemVer 0.x の major は 1.0.0。prerelease patch は末尾数値を増やし、channel・core・安定版への変更は明示 version を必要とする。明示 version は分類に必要な更新幅以上の下限指定。

SemVer の core を増やす場合、その core の prerelease も明示できる。例えば 0.2.3 から patch は 0.2.4-rc.1、minor は 0.3.0-rc.1、major は 1.0.0-rc.1 を開始できる。既存 prerelease の patch は次の番号以上を必要とし、同じ番号や前の番号への巻き戻しは拒否する。

Git タグ、draft を含む GitHub Release が未使用であることを確認する。衝突は次の番号へ進むが、認証・通信・照会の失敗を未作成と扱わない。採番時は設定に従ってバージョン情報を更新し、既存のロックファイルの該当項目を同期する。

採番 commit は元の main を親とし、番号、タグ、対象の PR 一つ、元の SHA、run ID、前回採番の基準を trailer に記録する。候補を `refs/heads/automation/release-candidates/<run-id>` に保存し、再実行時も同じ SHA を取得する。候補 ref の作成・削除と実行履歴の読み取り（actions:read）が必要になる。main とタグを一度に push する。確定時に main または採番の基準が変わったり、予定していた Git タグが使われたり、同じタグの Release が作られたりした場合は停止する。後続の run が最新 main から採番・検証する。保護設定や認証の拒否でも停止する。

後続 job は採番 commit の SHA を checkout する。GITHUB_SHA は元イベントの SHA のままなので、公開対象には使わない。タグ作成による別 workflow の起動を待たず、同じ run の後続 job で完結させる。

必要な検証がすべて成功してから Release を公開する。GitHub Latest は最新の完成済み安定版 Release にだけ更新する。prerelease は Latest の照会・昇格対象外で、初回公開でも Latest を変更しない。過去に通常 Release として公開された prerelease も採番記録から除外する。prerelease は Tap 通知の対象外。

Release 作成応答の ID を後続の処理へ引き継ぐため、作成直後の一覧反映を待たずに完了できる。再実行時は全ページの一覧から既存 Release と重複を確認する。アップロード済みの正常な配布物は保持する。

Release の分類は採番済みの SemVer で決める。build metadata は分類に影響しない。例えば `1.2.3-r1` は prerelease になる。

共通 `release.py` は公開済み Release の tag・ID・`prerelease` の型と公開計画との一致を確認してから再利用する。不一致では公開内容を変更せず停止する。採番記録と実際の公開状態を確認し、運用者が metadata を正しい計画へ修正してから元 run を再実行する。stable が `prerelease: true` のままだと Latest 候補から外れる。draft の分類は配布完了時に計画へ揃える。

## GitHub Release の表示

共通公開ワークフローは GitHub の自動生成ノートを使う。同じ系列（対象タグの first-parent 履歴、同じ安定版・プレリリース区分）にある直前の公開済み Release を Full Changelog の比較元にする。以前の Tauri タグ採番では採番 commit の親を系列判定に使う。初回はタグまでの履歴を表示する。GitHub が別系列を自動で比較元に選んだ場合は、同じ自動生成 API でそれ以前の履歴を補い、タグまでの変更をまとめる。ドラフトを公開する直前に比較元を確定する。

変更 PR がない場合も What's Changed と Full Changelog を表示する。添付した配布物は GitHub の Assets に表示される。

## 配布案内

### Tauri 配布

Linux x86_64、Windows x64・ARM64、macOS ARM64 の4環境でビルドと起動検証を行う。採番コミットは `main` に反映する。旧方式でタグに保存済みの採番記録は次回の採番に使うため保持する。

配布物は `<repository>-<version>-<platform>.zip` 形式の製品 ZIP 4本。Linux の `<repository>-<version>-linux-x86_64.zip` には AppImage が入る。GitHub が自動表示する Source code 2件は配布数に含めない。各 native runner が ZIP を展開してアプリを起動し、4環境で検証に成功してから同じ Release に公開する。起動後 5 秒以内に終了した場合は build job が失敗し、公開へ進まない。WebView の起動完了を検証する場合は [製品スクリプト](native-distribution-configuration.md) を `tests/gui-smoke.sh` に配置する。

正式タグ発行時に元の run ID、リポジトリ名、対象 platform、prerelease の有無をタグの注釈に保存する。`Tauri Release Monitor` は main 上で 30 分ごとに動き、元 run が停止してもタグに対応する非 draft の Release と各配布物のアップロード完了を確認する。過去のタグは当時の注釈に従って旧形式の配布物も照合する。意図した prerelease は安定版への昇格なしで完了する。監視は注釈付き正式タグから始まる。タグ発行前に止まったビルドは元の Actions run で確認する。

実行中または採番不要の run は通知しない。元 run の失敗が確定した時点、またはタグ発行後 1 時間を過ぎても公開完了を確認できない時点で、タグ、欠けた配布物、元 run へのリンクをリポジトリの Issue に記録する。同じタグと同じ公開状態・不足する配布物の組み合わせには Issue を一件だけ作るため、リポジトリで Issues を利用できる必要がある。

安定版を GitHub Latest にする前に、`promote-latest` が公開された ZIP 4本の名前と GitHub Releases API の SHA-256 を正式タグの検証記録と照合する。更新画面からのダウンロードでも同じ SHA-256 を使う。

main の履歴で最新の公開済み安定版は、配布物が揃った後も GitHub Latest を確認する。元 run が終了し、Latest が旧版のままか未設定なら、通知直前に再確認して対象タグ、確認した Latest、元 run へのリンクを Issue に記録する。待機中・実行中や後続の安定版が Latest の場合は通知しない。同じ対象タグと Latest の組み合わせには一度だけ通知する。監視は Latest や公開済みの配布物を変更しない。元 run の `promote-latest` を確認し、必要なら失敗ジョブを再実行する。

安定版が未公開または draft の場合は、同じリポジトリの後続安定版も調べる。main の first-parent 履歴で元の採番ソースを含む新しい版が公開され、元タグの配布対象をすべてカバーし、後続版に必要な配布物が揃っていれば、旧版の再試行と新規 Issue の作成を省略する。監視ログには旧タグの公開状態、不足する配布物、元 run の結果と試行回数、復旧先のタグを記録する。既存の Issue は履歴として残る。

GitHub の注釈でホストランナー未割当と確認でき、失敗したジョブが一つも実行を開始していない場合は、元 run の失敗ジョブと依存ジョブを一度だけ再実行する。元 run 全体のキャンセル、原因不明のジョブ停止、製品テストの失敗、公開済み Release は自動再実行の対象外。自動復旧後も公開未完了なら Issue を作る。手動復旧では Issue のリンクから元 run を開き、原因を確認して失敗ジョブを再実行する。

## 失敗と復旧

公開・配布と必要な昇格・Tap 通知が成功したら、直列化した最後の `cleanup-candidate` がその run の候補ブランチだけを削除する。ほかの実行が候補を使用中の場合や、SHA が競合したり履歴を確認できなかったりする場合は削除しない。失敗時は原因を確認して元 run の失敗ジョブを再実行する。

削除後は全体再実行なら元の cleanup ジョブ名に記録した採番 SHA とタグオブジェクト ID、個別再実行なら引き継いだ出力を照合し、確定タグから同じ版とコミットを使う。候補も確定記録も確認できなければ再採番しない。過去の試行がすべて採番前に失敗したと確認できれば元 run で再試行できる。

更新前の run は旧定義を再利用する。旧ジョブが候補を要求して停止した場合に限り、元 run の出力と注釈付きタグの実コミット（`git rev-parse "refs/tags/$tag^{commit}"`）、採番記録の Run・Tag・Version・Source と main の履歴を照合する。元の SHA が一意で参照が存在せず、利用中の処理もないと確認できた場合だけ、`ref=refs/heads/automation/release-candidates/$run_id` として `git push --force-with-lease="$ref:" origin "$sha:$ref"` でその 1 件を復旧し、元 run を再実行する。タグを動かしたり、過去の候補を一括で再作成したりしない。

採番前のコミットと PR の関連付け照会が HTTP 502・503・504 または通信タイムアウトになった場合は、1 秒、2 秒の間隔で最大 2 回再試行する。失敗が続く場合は問い合わせを小分けにする。一時障害が通算 12 回に達した場合や、最初の障害から追加照会を 100 回行っても必要な情報が揃わない場合は、採番前に停止する。ログには試行の結果を記録する。main に更新済みのワークフローなどがあり、採番前の古い run が公開を見送る場合は、見送りの理由を別のログに記録する。

| 状態                               | 操作                                                                                                                                                                     |
| ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| 指定した分類の不正・設定・権限不足 | 示された PR ラベル・設定を修正して元 run を再実行                                                                                                                        |
| squash の検証失敗                  | 取り込み履歴・PR base・API を確認。複数 commit の rebase や merge commit の後は、新しい squash PR で必要な修正を取り込み、方式別公開方針に従い現在の main 全体を公開する |
| main 更新による競合                | 発行前に停止。後続の main push または対応する手動実行で、新しい候補を採番・検証                                                                                          |
| push 応答が不明                    | remote の採番記録とタグを確認し、既に成功していれば同じ commit を再利用                                                                                                  |
| build・検証失敗                    | 原因を確認。元 run の再実行は同じ番号・ソース。製品修正は新 PR・新番号                                                                                                   |
| 配布の途中で失敗                   | 元 run を再実行し、同じ commit の不足分だけ継続                                                                                                                          |
| 公開済み状態の不整合               | 上書きせず停止。原因と実際の公開状態を確認                                                                                                                               |
| 古い run の再実行                  | 公開は復旧できるが、新しい完成済み Release の latest を巻き戻さない                                                                                                      |

正式タグ発行前は候補だけを保存する。元 run を再実行すると同じ候補を検証し、確定時に競合があれば停止する。発行後は正式タグを保持し、同じ SHA と版で未完了の公開処理を再開する。再実行できる期間は、Actions の実行履歴と成果物がすべて残っている期間に限られる。前回採番以後に新しいマージ済み PR がない通常 dispatch は新しい release を作らない。

Copier update では最新構成へ一度に切り替え、旧採番・公開 workflow と旧 required check を整理する。二重公開を避け、既存 run の停止と実設定の変更は利用 repository の導入作業として行う。旧方式の run を新方式で復旧する互換処理は用意しない。
