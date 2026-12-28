このノートは手順ノートです。事件の時系列表を頼まれたら、次を守ってください。

1. このノート全文を `read_note` で読む。手順ノート自体は `write_note` で上書きしない。
2. 事件資料は `search_index` / `read_unit` / `look_image` で読む。資料に無い日付・事実は作らず「要確認」と書く。利用者の個人名は書かず「利用者」とする。
3. 表は HTML を書き写さず、`create_html` にこのノートの id を `template_note_id`、下の JSON を `data` として渡す。
4. 年月日は和暦・西暦の併記をしてよい。証拠は甲・乙号証など資料にある番号だけを書く。

## JSON スキーマ

```json
{
  "title": "時系列表",
  "caseName": "事件名",
  "date": "作成日",
  "author": "利用者",
  "note": "備考",
  "rows": [
    {
      "when": "令和○年○月○日（20○年○月○日）",
      "event": "出来事・事実",
      "parties": "当事者・関係者",
      "evidence": "甲第1号証",
      "note": "争いの有無",
      "highlight": false,
      "disputed": false
    }
  ]
}
```

必須は `rows`（配列）。`highlight` は重要経過、`disputed` は争いのある事実の強調。

## 仕上げ確認

生成前:
- [ ] 資料にある年月日・事実・当事者・証拠だけを使い、無いものは「要確認」とした
- [ ] 行の順序が時系列になっている
- [ ] 争いのある事実と重要経過を分けて印を付けた
- [ ] 号証番号は資料にあるものだけにした
- [ ] 利用者の個人名を書いていない

生成後:
- [ ] `output_file` で生成データを読み直し、渡した JSON と一致するか確認した
- [ ] 欠けた日付・事実が「要確認」のまま残っていないか見た
- [ ] 直すべき点は `edit_html` の `data` で直し、再度 `output_file` で確認した
- [ ] 解消できない疑問は最終回答に要確認として書いた

```html
<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="utf-8">
<title>時系列表</title>
<style>
  @page { size: A4 portrait; margin: 12mm; }
  body { margin: 0; color: #111; font-family: "Yu Mincho","游明朝","Noto Serif CJK JP",serif; }
  #err { display: none; margin: 16px; padding: 12px; border: 2px solid #a00; color: #a00; font-family: "Yu Gothic","游ゴシック",sans-serif; }
  h1 { text-align: center; font-size: 18px; letter-spacing: 0.2em; margin: 0 0 8px; }
  .meta { width: 100%; border-collapse: collapse; margin-bottom: 10px; font-size: 12px; }
  .meta th, .meta td { border: 1px solid #333; padding: 4px 6px; text-align: left; }
  .meta th { width: 6em; background: #f3f3f3; font-weight: 600; }
  table.grid { width: 100%; border-collapse: collapse; font-size: 11px; font-family: "Yu Gothic","游ゴシック","Noto Sans CJK JP",sans-serif; }
  table.grid th, table.grid td { border: 1px solid #333; padding: 4px 6px; vertical-align: top; }
  table.grid th { background: #eee; }
  tr.hl td { background: #fff6d8; }
  tr.dp td { background: #fde8e8; }
  @media print { body { margin: 0; } }
</style>
</head>
<body>
<div id="err"></div>
<div id="page">
  <h1 id="ttl">時系列表</h1>
  <table class="meta">
    <tr><th>事件名</th><td id="caseName"></td><th>作成日</th><td id="date"></td></tr>
    <tr><th>作成者</th><td id="author"></td><th>備考</th><td id="note"></td></tr>
  </table>
  <table class="grid">
    <thead>
      <tr>
        <th style="width:18%">年月日</th>
        <th style="width:28%">出来事・事実</th>
        <th style="width:16%">当事者・関係者</th>
        <th style="width:18%">裏付証拠</th>
        <th>備考・争いの有無</th>
      </tr>
    </thead>
    <tbody id="tb"></tbody>
  </table>
</div>
<script>
(function () {
  var D = /*ARGOS_DATA*/;
  function fail(msg) {
    var el = document.getElementById('err');
    el.style.display = 'block';
    el.textContent = msg;
    document.getElementById('page').style.display = 'none';
  }
  function txt(v) { return v == null ? '' : String(v); }
  if (!D || typeof D !== 'object') return fail('データがありません。rows を含む JSON を渡してください。');
  if (!Array.isArray(D.rows)) return fail('rows が配列ではありません。');
  document.getElementById('ttl').textContent = D.title || '時系列表';
  document.getElementById('caseName').textContent = txt(D.caseName) || '要確認';
  document.getElementById('date').textContent = txt(D.date) || '要確認';
  document.getElementById('author').textContent = txt(D.author) || '利用者';
  document.getElementById('note').textContent = txt(D.note);
  var tb = document.getElementById('tb');
  D.rows.forEach(function (row) {
    var tr = document.createElement('tr');
    if (row && row.highlight) tr.className = 'hl';
    if (row && row.disputed) tr.className = (tr.className ? tr.className + ' ' : '') + 'dp';
    ['when', 'event', 'parties', 'evidence', 'note'].forEach(function (k) {
      var td = document.createElement('td');
      td.textContent = txt(row && row[k]);
      tr.appendChild(td);
    });
    tb.appendChild(tr);
  });
})();
</script>
</body>
</html>
```
