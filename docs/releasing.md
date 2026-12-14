# リリース手順

GitHub Release は、main への push で GitHub Actions が作ります。手元の PC でインストーラをビルドしてアップロードしません。バージョン番号はこのワークフローでは上げません。

トークンはリポジトリの `GITHUB_TOKEN` だけです。ワークフロー全体の既定は `contents: read` です。Windows のビルドジョブも内容の書き込みはできず、成果物のアップロードに必要な `actions: write` だけを追加します。`contents: write` は公開ジョブだけが持ち、タグの作成と Release の公開のステップにだけ渡します。署名鍵やその他の secret はありません。コード署名もしません。32bit ビルドもしません。

## バージョンを上げる PR

次の 6 ファイルを、同じ `X.Y.Z` にします。

| ファイル | 場所 |
|----------|------|
| `package.json` | `version` |
| `package-lock.json` | 先頭の `version` と `packages[""].version` |
| `src-tauri/Cargo.toml` | `[package]` の `version` |
| `src-tauri/Cargo.lock` | `source` の無い package `argos` の `version` |
| `src-tauri/tauri.conf.json` | `version` |
| `src/features/settings/Settings.tsx` | `APP_VERSION` |

同じ PR に `docs/release-notes/vX.Y.Z.md` を追加します。中身は「このバージョンの変更点」の箇条書きです。行頭が `- ` の項目と、その下にインデントした折り返し行だけを書きます。見出し、ダウンロード表、SHA-256 は書きません。例は [`docs/release-notes/v1.34.0.md`](release-notes/v1.34.0.md) です。

公開時の本文は [`scripts/release-notes.template.md`](../scripts/release-notes.template.md) に、バージョンと成果物の SHA-256（大文字）を埋めて作ります。テンプレートの固定文は v1.34.0 の Release に合わせています。

PR を出す前に、6 ファイルが一致するか確認します。

```bash
python3 scripts/release_tooling.py check
```

Windows では `py -3 scripts/release_tooling.py check` です。一致しないファイルは、見つかった値と `tauri.conf.json` の値を並べて失敗します。この時点ではタグも Release も作りません。

## main にマージしたあと

Release ワークフローが main への push で動きます。Windows のビルドの前に、書き込みトークンで下書き Release が残っていないかだけを確認します。残っていればそこで失敗します。その下書きは自動では消さないので、GitHub の Releases 画面から削除してからやり直します。ビルドでは `npm test`、`npm run build`、`cargo test --locked` の順に実行し、そのあと `scripts/package-release.ps1` を動かします。`npm run build` は `src-tauri/tauri.conf.json` の `frontendDist`（`../dist`）を作るために必要です。

- 6 ファイルが一致しない → 失敗します。公開しません。
- タグ `vX.Y.Z` があり、下書きではない Release に `Argos-Setup-vX.Y.Z.exe` と `Argos-vX.Y.Z-windows-x64.zip` の 2 つだけが、どちらも空でない状態で載っている → 成功のまま何もしません。いまの `1.34.0` はこの状態なので、この手順を入れた PR をマージしても Release は出ません。
- タグだけがある、Release が下書きのまま、資産が 2 つでない、名前が違う、サイズが 0 → 失敗します。既にあるタグや Release は消しません。
- タグも Release も無く、変更点ファイルが無い、空、または箇条書きでない → 失敗します。タグを打つ前、公開する前に止まります。
- それ以外 → ビルドして公開します。

公開は次の順です。下書きの Release を作り、2 つのファイルをアップロードし、名前・個数・サイズを確認します。確認できたあとで、その push のコミットに注釈付きタグ `vX.Y.Z` を打ち、下書きを公開します。そのバージョンが既存の公開 Release より新しいときだけ latest にします。

zip のルートに `LICENSE`、`NOTICE`、`THIRD_PARTY_LICENSES` があることも確認します。サブフォルダにあるだけでは足りません。

`package-release.ps1` はビルド中に `src-tauri/Cargo.toml` を書き換え、終了時に元のバイト列へ戻します。ワークフローはその変更をコミットしません。戻っていない場合は公開しません。

連続してバージョンを上げると、実行中のリリースの後ろで待っている実行は、さらに新しい push が来た時点でキャンセルされます。間のバージョンは Release されないことがあります。そのバージョンがまだ main の先頭なら、下の手順でやり直せます。

## 失敗したあとの再実行

Actions の Release で **Run workflow** します。

1. Branch は `main`。`workflow_dispatch` は、その時点の main の先頭コミットにタグを打ちます。過去のコミットは選べません。
2. version に `X.Y.Z`（先頭の `v` はあってもなくてもよい）。6 ファイルのバージョンと一致している必要があります。
3. ビルドだけ確認したいときは dry_run をオンにします。タグも Release も作りません。

main 以外では失敗します。タグと、2 つの資産を持つ公開済み Release が既にあるときは失敗せず、何も公開しません。タグだけ残っているなど公開が完了していないときは失敗し、その既存のタグや Release は自動では消しません。

この実行が作った下書きは、公開の API が失敗したあとでも、まだ下書きであると読み直せたときだけ削除を試みます。読み直せないとき、または既に公開されているときは消しません。この実行が push したタグも、その下書きを消すときだけ削除を試みます。削除に失敗したときはログに ERROR と出ます。消えたことは保証しません。公開まで終わった Release は、その後の確認が一時的に失敗しても消しません。

## 手元でパッケージだけ作る

中身を見たいときだけ `npm run package` を使います。できたファイルを GitHub Release には載せません。
