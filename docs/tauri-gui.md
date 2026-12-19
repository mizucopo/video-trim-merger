# Tauri GUI ガイド

[Voice Live Comment 7.0.0 の設定画面](https://github.com/mizucopo/voice-live-comment/blob/7.0.0/src/styles.css#L776-L822) に合わせて、共通部品が設定枠とスクロールを管理します。作業画面の構成や保存方法は各アプリで決めます。

## 見本を試す

生成先で `npm install`、`npm run dev` を実行し、[音声変換の見本](http://localhost:1420/src/examples/tauri-gui.html) を開きます。`src/examples/tauri-gui.html` と `src/examples/tauri-gui.ts` は開発用です。変換と疎通は模擬動作で、ファイル処理や外部通信は行いません。実際の API キーは入力しないでください。

右上の歯車から同じウィンドウ内で設定を開きます。設定枠は幅 688px で、ドラッグで変更できません。ウィンドウを狭めると左右 16px を残して縮みます。× と Esc のどちらでもメインに戻れます。

- [短い設定](http://localhost:1420/src/examples/tauri-gui.html) では最後の区画のすぐ下、右端に `v1.2.3` が表示されます。
- [長い設定](http://localhost:1420/src/examples/tauri-gui.html?long-settings) を高さ 600px 程度で開き、先頭と最下部を比べます。白いヘッダーの「設定」と × は同じ位置に残り、`v1.2.3` は末尾までスクロールすると右下に現れます。幅 320px でも確認します。「入力ファイル」以降はスクロール確認用のダミー項目です。
- [設定なし](http://localhost:1420/src/examples/tauri-gui.html?no-settings) では歯車がなく、メインの右下にだけバージョンを表示します。

### 操作の確認

1. 「進捗をパーセントで表示」を変更し、保存ボタンなしで表示が変わることを確認します。ブラウザを終了し、同じプロファイルと URL で開き直して設定が残ることを確かめます。見本が `localStorage` に保存するのはこの設定だけです。
2. ネイビーの丸に白い「！」が付いた補足にマウスを載せ、次にマウスを外して Tab でフォーカスします。同じ補足文が出ます。右隣のプラグにも疎通テストの操作名とツールチップがあります。
3. キーは常にマスクされます。空欄の通常枠から `abc` を入力し、赤枠で「未確認」→プラグを押して「確認中」→赤枠のまま失敗理由を確認します。`demo` に変更して再試行すると成功して通常枠に戻ります。変更すると未確認の赤枠、消すと通常枠です。`demo` のテスト開始から 1.5 秒以内に変更し、元に戻しても以前の結果は反映されません。
4. 「変換を開始」後、設定を開いて Esc を押すと設定だけが閉じます。次の Esc で中止確認が開きます。「続ける」か Esc で処理が続き、再度開いて「中止する」を選んだときだけ中止します。確認中に処理が完了した場合は確認も閉じます。

## アプリに組み込む

`use_tauri=true` で公開方式にかかわらず `src/lib/tauri-gui.ts` と `src/lib/tauri-gui.css` を Copier で配布します。部品の import で CSS も読み込まれます。アプリ側の要素と処理を渡し、既存の歯車や設定枠、Esc 処理との二重登録を避けます。

```ts
import { getVersion } from "@tauri-apps/api/app";
import { createApiKeyField, mountGui } from "./lib/tauri-gui.js";

const field = createApiKeyField({
  id: "service-key",
  label: "API キー",
  help: "サービスの管理画面で発行したキーを入力します。",
  test: testConnection,
});
settings.append(field.element);
field.input.addEventListener("input", () => saveCredential(field.input.value));
const gui = mountGui({ main, header, settings, version: await getVersion() });
```

- `main` と右上の操作を置く `header` に `gui-main`、`gui-header` を使います。`settings` には 1 区画なら `<section class="gui-section">`、複数なら各区画をまとめた `<div class="gui-sections">` を渡します。共通部品がヘッダーと末尾のバージョンを追加するので、設定枠の CSS 上書きや独自のスクロール領域は不要です。`settings` を省略すると歯車は付きません。
- 値の復元、変更時の自動保存、保存失敗の通知、認証情報の保管（生成先の `docs/tauri-credentials.md`）はアプリが担当します。
- `test` は成功時に `null`、失敗時にキーを含まない具体的な理由を返す非同期関数です。アプリから入力値を変更するときは `field.setValue(value)`、そのキーの成功を確認済みのときだけ第 2 引数に `true` を渡します。接続先変更時も `setValue` で未確認に戻します。
- 中断可能な間だけ `gui.setStopAction(stopJob)` を設定し、成功・失敗・中止のいずれでも終了時に `gui.setStopAction(undefined)` を呼びます。中止ボタンは `gui.confirmStop` に接続します。ダイアログは `showModal()` を使い、Esc は最前面の `cancel` だけに任せます。画面の破棄時には `gui.dispose()` を呼びます。
- 必要な補足だけを `createHelp(補足文)` で見出しの横に置きます。警告やエラー用アイコンとは区別します。機能固有の色には意味がある場合だけ独自色を使い、状態を必ず文言でも示します。

## 文字と配色

同じ役割にはアプリ側でも以下の CSS 変数やクラスを使い、値を直接指定しません。rem はルートの文字サイズ（見本では 16px）を基準にします。

| 用途                                       | 変数                                                             | 値                              |
| ------------------------------------------ | ---------------------------------------------------------------- | ------------------------------- |
| 画面タイトル、見出し                       | `--gui-title`、`--gui-heading`                                   | 22px、17px                      |
| 本文、ラベル・ボタン、補足・バージョン     | `--gui-body`、`--gui-control`、`--gui-note`                      | 16px、16px、14px                |
| 余白、項目間隔、設定幅                     | `--gui-space`、`--gui-gap`、`--gui-settings-width`               | 16px、8px、688px                |
| 設定の区画間隔、左右の余白、× ボタンの一辺 | `--gui-settings-gap`、`--gui-settings-inset`、`--gui-close-size` | 0.85rem、1.15rem、2.65rem       |
| アイコンボタン、図柄、補足の丸             | `--gui-icon-button`、`--gui-icon`、`--gui-help-size`             | 42px、20px、18px                |
| 背景、区画                                 | `--gui-background`、`--gui-surface`                              | `#fff`、`#f5f8fc`               |
| 本文、補足、無効                           | `--gui-text`、`--gui-muted`、`--gui-disabled`                    | `#17253a`、`#52657c`、`#596b80` |
| 区切り線、操作枠、キーの赤枠               | `--gui-line`、`--gui-control-line`、`--gui-invalid`              | `#d2deee`、`#71839b`、`#c32b36` |
| 主操作・フォーカス、主操作のホバー         | `--gui-primary`・`--gui-focus`、`--gui-primary-hover`            | `#1758b4`、`#124892`            |
| 成功、警告、エラー・中止                   | `--gui-success`、`--gui-warning`、`--gui-error`                  | `#176844`、`#80530c`、`#a3212b` |
| 補足の丸、塗りの上の文字・記号             | `--gui-help`、`--gui-on-color`                                   | `#253b57`、`#fff`               |

相対輝度から求めたコントラスト比は白・区画上の文字で最低 5.13 対 1、主操作と中止の白文字で最低 6.79 対 1、補足の白い「！」で 11.40 対 1 です。`--gui-control-line` の操作枠は最低 3.64 対 1、フォーカスは最低 6.38 対 1 です。閉じるボタンは濃い × で示し、薄い枠線は装飾に限ります。
