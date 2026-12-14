# リリース手順

GitHub Release は、main への push で GitHub Actions が作ります。手元の PC でインストーラをビルドしてアップロードしません。バージョン番号はこのワークフローでは上げません。

権限はリポジトリの `GITHUB_TOKEN` だけです。`contents: write` 以外は使いません。署名鍵やその他の secret はありません。コード署名もしません。32bit ビルドもしません。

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

同じ PR に `docs/release-notes/vX.Y.Z.md` を追加します。中身は「このバージョンの変更点」の箇条書きだけです。見出し、ダウンロード表、SHA-256 は書きません。例は [`docs/release-notes/v1.34.0.md`](release-notes/v1.34.0.md) です。

公開時の本文は [`scripts/release-notes.template.md`](../scripts/release-notes.template.md) に、バージョンと成果物の SHA-256（大文字）を埋めて作ります。テンプレートの固定文は v1.34.0 の Release に合わせています。

PR を出す前に、6 ファイルが一致するか確認します。

```bash
python3 scripts/release_tooling.py check
```

Windows では `py -3 scripts/release_tooling.py check` です。一致しないファイルは、見つかった値と `tauri.conf.json` の値を並べて失敗します。この時点ではタグも Release も作りません。

## main にマージしたあと

Release ワークフローが main への push で動きます。同時に 2 本は走りません。

- 6 ファイルが一致しない → 失敗します。公開しません。
- タグ `vX.Y.Z` が既にある → 成功のまま何もしません。バージョンを上げていない push は Release を作りません。いまの `1.34.0` にはタグがあるので、この手順を入れた PR をマージしても Release は出ません。
- タグが無く、変更点ファイルが無い、空、または箇条書きでない → 失敗します。タグを打つ前、公開する前に止まります。
- それ以外 → `windows-latest` で `scripts/package-release.ps1` を実行します。

公開される資産は次の 2 つだけです。

- `Argos-Setup-vX.Y.Z.exe`
- `Argos-vX.Y.Z-windows-x64.zip`（`LICENSE`、`NOTICE`、`THIRD_PARTY_LICENSES` を含む）

zip を確認したあと、その push のコミットに注釈付きタグ `vX.Y.Z` を打ち、下書きではない Release「Argos vX.Y.Z」を作ります。

`package-release.ps1` はビルド中に `src-tauri/Cargo.toml` を書き換え、終了時に元のバイト列へ戻します。ワークフローはその変更をコミットしません。戻っていない場合はタグを打ちません。

## 失敗したあとの再実行

タグがまだ無いとき（公開に失敗した場合は、ワークフローがタグを消します）は、Actions の Release で **Run workflow** します。

1. Branch は `main`
2. version に `X.Y.Z`（先頭の `v` はあってもなくてもよい）

main 以外では失敗します。指定したバージョンが 6 ファイルと違うときは失敗します。タグが既にあるときは失敗せず、何も公開しません。

## 手元でパッケージだけ作る

中身を見たいときだけ `npm run package` を使います。できたファイルを GitHub Release には載せません。
