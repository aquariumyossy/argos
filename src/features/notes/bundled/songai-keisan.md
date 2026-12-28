このノートは手順ノートです。損害賠償・請求金額の計算書を頼まれたら、次を守ってください。

1. このノート全文を `read_note` で読む。手順ノート自体は `write_note` で上書きしない。
2. 事件資料は `search_index` / `read_unit` / `look_image` で読む。資料に無い金額・割合・日付は作らず「要確認」と書く。利用者の個人名は書かず「利用者」とする。
3. 計算書は HTML を書き写さず、`create_html` にこのノートの id を `template_note_id`、下の JSON を `data` として渡す。小計・過失相殺・合計はひな形が計算する。
4. 民事訴訟・交通事故の損害項目（積極損害、消極損害、慰謝料、過失相殺、既払金、弁護士費用、遅延損害金）に沿って整理する。金額は数値（円）。

## JSON スキーマ

```json
{
  "caseName": "事件名",
  "parties": "当事者",
  "asOf": "基準日",
  "date": "作成日",
  "positive": [{ "item": "治療費", "amount": 0, "note": "" }],
  "negative": [{ "item": "休業損害", "amount": 0, "note": "" }],
  "consolation": [{ "item": "入通院慰謝料", "amount": 0, "note": "" }],
  "faultPercent": 0,
  "paid": [{ "item": "既払金", "amount": 0, "note": "" }],
  "lawyerFee": 0,
  "delayFrom": "起算日",
  "delayRate": "利率",
  "note": "備考"
}
```

`faultPercent` は被害者側ではなく加害者側から見た控除割合ではなく、請求から控除する過失割合（％）。省略時は 0。

## 仕上げ確認

生成前:
- [ ] 積極損害・消極損害・慰謝料・既払金を資料の項目どおりに分けた
- [ ] 資料に無い金額・割合・日付は作らず「要確認」とした
- [ ] `faultPercent` は請求から控除する過失割合（％）である
- [ ] 金額は円の数値で渡した
- [ ] 利用者の個人名を書いていない

生成後:
- [ ] `output_file` で生成データを読み直し、渡した JSON と一致するか確認した
- [ ] 小計、過失相殺、既払金控除、最終請求金額の計算過程を資料と照合した
- [ ] 直すべき点は `edit_html` の `data` で直し、再度 `output_file` で確認した
- [ ] 解消できない疑問は最終回答に要確認として書いた

```html
<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="utf-8">
<title>損害賠償計算書</title>
<style>
  @page { size: A4 portrait; margin: 12mm; }
  body { margin: 0; color: #111; font-family: "Yu Mincho","游明朝","Noto Serif CJK JP",serif; }
  #err { display: none; margin: 16px; padding: 12px; border: 2px solid #a00; color: #a00; font-family: sans-serif; }
  h1 { text-align: center; font-size: 18px; letter-spacing: 0.2em; }
  h2 { font-size: 13px; margin: 10px 0 4px; }
  .meta { width: 100%; border-collapse: collapse; font-size: 12px; }
  .meta th, .meta td { border: 1px solid #333; padding: 3px 6px; text-align: left; }
  .meta th { width: 6em; background: #f3f3f3; }
  table.grid { width: 100%; border-collapse: collapse; font-size: 11px; font-family: "Yu Gothic","游ゴシック","Noto Sans CJK JP",sans-serif; }
  table.grid th, table.grid td { border: 1px solid #333; padding: 3px 5px; }
  table.grid th { background: #eee; }
  td.yen { text-align: right; }
  .sum, .grand { text-align: right; font-size: 12px; margin: 2px 0 6px; }
  .grand { font-size: 14px; margin-top: 10px; }
  @media print { body { margin: 0; } }
</style>
</head>
<body>
<div id="err"></div>
<div id="page">
  <h1>損害賠償・請求金額計算書</h1>
  <table class="meta">
    <tr><th>事件名</th><td id="caseName"></td><th>基準日</th><td id="asOf"></td></tr>
    <tr><th>当事者</th><td id="parties"></td><th>作成日</th><td id="date"></td></tr>
  </table>
  <div id="body"></div>
  <div class="grand" id="grand"></div>
  <p id="delay"></p>
  <p id="note"></p>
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
  function yen(n) {
    var x = Number(n);
    if (!isFinite(x)) return '要確認';
    return Math.round(x).toLocaleString('ja-JP') + '円';
  }
  function num(n) { var x = Number(n); return isFinite(x) ? x : 0; }
  function txt(v) { return v == null ? '' : String(v); }
  if (!D || typeof D !== 'object') return fail('データがありません。損害項目を含む JSON を渡してください。');
  document.getElementById('caseName').textContent = txt(D.caseName) || '要確認';
  document.getElementById('parties').textContent = txt(D.parties) || '要確認';
  document.getElementById('asOf').textContent = txt(D.asOf) || '要確認';
  document.getElementById('date').textContent = txt(D.date) || '要確認';

  function section(title, rows) {
    var wrap = document.getElementById('body');
    var h = document.createElement('h2'); h.textContent = title; wrap.appendChild(h);
    var table = document.createElement('table'); table.className = 'grid';
    table.innerHTML = '<thead><tr><th>項目</th><th>金額</th><th>備考</th></tr></thead>';
    var tb = document.createElement('tbody');
    var sum = 0;
    (rows || []).forEach(function (row) {
      var tr = document.createElement('tr');
      var a = document.createElement('td'); a.textContent = txt(row && row.item);
      var b = document.createElement('td'); b.className = 'yen'; b.textContent = yen(row && row.amount);
      var c = document.createElement('td'); c.textContent = txt(row && row.note);
      tr.appendChild(a); tr.appendChild(b); tr.appendChild(c); tb.appendChild(tr);
      sum += num(row && row.amount);
    });
    table.appendChild(tb); wrap.appendChild(table);
    var s = document.createElement('div'); s.className = 'sum'; s.textContent = '小計 ' + yen(sum);
    wrap.appendChild(s);
    return sum;
  }
  var p = section('積極損害（治療費・通院交通費・修理費・葬儀費用等）', D.positive);
  var n = section('消極損害（休業損害・逸失利益等）', D.negative);
  var c = section('慰謝料', D.consolation);
  var sub = p + n + c;
  var fault = num(D.faultPercent);
  var deduct = Math.round(sub * fault / 100);
  var after = sub - deduct;
  var paid = 0;
  (D.paid || []).forEach(function (row) { paid += num(row && row.amount); });
  section('既払金・損益相殺控除', D.paid);
  var lawyer = num(D.lawyerFee);
  var total = after - paid + lawyer;
  var wrap = document.getElementById('body');
  var extra = document.createElement('div'); extra.className = 'sum';
  extra.innerHTML = '損害小計 ' + yen(sub) + '<br>過失相殺 ' + fault + '％　控除額 ' + yen(deduct) + '<br>相殺後小計 ' + yen(after) + '<br>既払金等控除後 ' + yen(after - paid) + '<br>弁護士費用 ' + yen(lawyer);
  wrap.appendChild(extra);
  document.getElementById('grand').textContent = '最終請求金額合計 ' + yen(total);
  document.getElementById('delay').textContent = '遅延損害金　起算日 ' + (txt(D.delayFrom) || '要確認') + '　利率 ' + (txt(D.delayRate) || '要確認');
  document.getElementById('note').textContent = txt(D.note);
})();
</script>
</body>
</html>
```
