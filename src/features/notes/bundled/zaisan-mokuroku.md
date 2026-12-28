このノートは手順ノートです。財産目録・遺産目録を頼まれたら、次を守ってください。

1. このノート全文を `read_note` で読む。手順ノート自体は `write_note` で上書きしない。
2. 事件資料は `search_index` / `read_unit` / `look_image` で読む。資料に無い評価額・口座・地番は作らず「要確認」と書く。利用者の個人名は書かず「利用者」とする。対象者名は資料にある場合だけ書く。
3. 目録は HTML を書き写さず、`create_html` にこのノートの id を `template_note_id`、下の JSON を `data` として渡す。小計と合計はひな形が計算する。
4. 家庭裁判所の財産目録・遺産目録の区分（不動産、預貯金、有価証券、保険、動産、負債）に合わせる。金額は数値（円）で渡す。

## JSON スキーマ

```json
{
  "title": "財産目録",
  "asOf": "基準日",
  "date": "作成日",
  "author": "利用者",
  "subject": "対象者（資料にあるとき）",
  "realEstateLand": [
    { "location": "所在", "lot": "地番", "category": "地目", "area": "地積", "value": 0, "note": "" }
  ],
  "realEstateBuilding": [
    { "location": "所在", "number": "家屋番号", "kind": "種類", "structure": "構造", "area": "床面積", "value": 0, "note": "" }
  ],
  "cash": [
    { "bank": "金融機関", "branch": "支店", "kind": "種別", "account": "口座下桁", "balance": 0, "note": "" }
  ],
  "securities": [
    { "name": "銘柄", "qty": "数量", "value": 0, "note": "" }
  ],
  "insurance": [
    { "company": "保険会社", "policy": "証券番号", "beneficiary": "受取人", "value": 0, "note": "" }
  ],
  "movables": [
    { "item": "品目", "detail": "内容", "value": 0, "note": "" }
  ],
  "debts": [
    { "creditor": "債権者", "kind": "種別", "detail": "借入日・契約内容", "balance": 0, "note": "" }
  ]
}
```

`title` は「財産目録」または「遺産目録」。各配列は省略時は空。金額は数値。

## 仕上げ確認

生成前:
- [ ] 基準日時点の財産・負債だけを載せた
- [ ] 不動産、預貯金、有価証券、保険、動産、負債の区分が資料と合っている
- [ ] 所在・地番・口座・評価額など資料に無い項目は「要確認」または空にした
- [ ] 金額は円の数値で渡した
- [ ] 利用者の個人名を書いていない。対象者名は資料にあるときだけ書いた

生成後:
- [ ] `output_file` で生成データを読み直し、渡した JSON と一致するか確認した
- [ ] 小計・合計・差引が資料の金額と矛盾していない
- [ ] 直すべき点は `edit_html` の `data` で直し、再度 `output_file` で確認した
- [ ] 解消できない疑問は最終回答に要確認として書いた

```html
<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="utf-8">
<title>財産目録</title>
<style>
  @page { size: A4 portrait; margin: 12mm; }
  body { margin: 0; color: #111; font-family: "Yu Mincho","游明朝","Noto Serif CJK JP",serif; }
  #err { display: none; margin: 16px; padding: 12px; border: 2px solid #a00; color: #a00; font-family: sans-serif; }
  h1 { text-align: center; letter-spacing: 0.3em; font-size: 18px; margin: 0 0 8px; }
  h2 { font-size: 13px; margin: 12px 0 4px; border-bottom: 1px solid #333; }
  .meta { width: 100%; border-collapse: collapse; font-size: 12px; margin-bottom: 8px; }
  .meta th, .meta td { border: 1px solid #333; padding: 3px 6px; text-align: left; }
  .meta th { width: 6em; background: #f3f3f3; }
  table.grid { width: 100%; border-collapse: collapse; font-size: 11px; font-family: "Yu Gothic","游ゴシック","Noto Sans CJK JP",sans-serif; }
  table.grid th, table.grid td { border: 1px solid #333; padding: 3px 5px; vertical-align: top; }
  table.grid th { background: #eee; }
  td.yen, th.yen { text-align: right; white-space: nowrap; }
  .sum { text-align: right; font-size: 12px; margin: 2px 0 6px; }
  .grand { margin-top: 10px; font-size: 13px; }
  @media print { body { margin: 0; } }
</style>
</head>
<body>
<div id="err"></div>
<div id="page">
  <h1 id="ttl">財産目録</h1>
  <table class="meta">
    <tr><th>基準日</th><td id="asOf"></td><th>作成日</th><td id="date"></td></tr>
    <tr><th>作成者</th><td id="author"></td><th>対象者</th><td id="subject"></td></tr>
  </table>
  <div id="body"></div>
  <div class="grand" id="grand"></div>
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
  function txt(v) { return v == null || v === '' ? '' : String(v); }
  if (!D || typeof D !== 'object') return fail('データがありません。財産の区分を含む JSON を渡してください。');
  document.getElementById('ttl').textContent = D.title || '財産目録';
  document.getElementById('asOf').textContent = txt(D.asOf) || '要確認';
  document.getElementById('date').textContent = txt(D.date) || '要確認';
  document.getElementById('author').textContent = txt(D.author) || '利用者';
  document.getElementById('subject').textContent = txt(D.subject);

  function section(title, headers, rows, cells, amountKey) {
    var wrap = document.getElementById('body');
    var h = document.createElement('h2'); h.textContent = title; wrap.appendChild(h);
    var table = document.createElement('table'); table.className = 'grid';
    var thead = document.createElement('thead'); var tr = document.createElement('tr');
    headers.forEach(function (hd, i) {
      var th = document.createElement('th'); th.textContent = hd;
      if (i === headers.length - 2) th.className = 'yen';
      tr.appendChild(th);
    });
    thead.appendChild(tr); table.appendChild(thead);
    var tb = document.createElement('tbody');
    var sum = 0;
    (rows || []).forEach(function (row) {
      var r = document.createElement('tr');
      cells(row || {}).forEach(function (val, i, arr) {
        var td = document.createElement('td');
        td.textContent = val;
        if (i === arr.length - 2) td.className = 'yen';
        r.appendChild(td);
      });
      tb.appendChild(r);
      sum += num(row && row[amountKey]);
    });
    table.appendChild(tb); wrap.appendChild(table);
    var s = document.createElement('div'); s.className = 'sum'; s.textContent = '小計 ' + yen(sum);
    wrap.appendChild(s);
    return sum;
  }

  var land = section('1 不動産（土地）', ['所在','地番','地目','地積','評価額','備考'], D.realEstateLand, function (r) {
    return [txt(r.location), txt(r.lot), txt(r.category), txt(r.area), yen(r.value), txt(r.note)];
  }, 'value');
  var bld = section('1 不動産（建物）', ['所在','家屋番号','種類','構造','床面積','評価額','備考'], D.realEstateBuilding, function (r) {
    return [txt(r.location), txt(r.number), txt(r.kind), txt(r.structure), txt(r.area), yen(r.value), txt(r.note)];
  }, 'value');
  var cash = section('2 現金・預貯金', ['金融機関','支店','種別','口座','残高','備考'], D.cash, function (r) {
    return [txt(r.bank), txt(r.branch), txt(r.kind), txt(r.account), yen(r.balance), txt(r.note)];
  }, 'balance');
  var sec = section('3 有価証券・投資信託', ['銘柄','数量','評価額','備考'], D.securities, function (r) {
    return [txt(r.name), txt(r.qty), yen(r.value), txt(r.note)];
  }, 'value');
  var ins = section('4 生命保険・共済', ['保険会社','証券番号','受取人','返戻金等','備考'], D.insurance, function (r) {
    return [txt(r.company), txt(r.policy), txt(r.beneficiary), yen(r.value), txt(r.note)];
  }, 'value');
  var mov = section('5 動産・その他の積極財産', ['品目','内容','評価額','備考'], D.movables, function (r) {
    return [txt(r.item), txt(r.detail), yen(r.value), txt(r.note)];
  }, 'value');
  var debt = section('6 負債（消極財産）', ['債権者','種別','契約内容','残高','備考'], D.debts, function (r) {
    return [txt(r.creditor), txt(r.kind), txt(r.detail), yen(r.balance), txt(r.note)];
  }, 'balance');
  var plus = land + bld + cash + sec + ins + mov;
  document.getElementById('grand').innerHTML =
    '積極財産合計 ' + yen(plus) + '<br>消極財産（負債）合計 ' + yen(debt) + '<br>差引純資産額 ' + yen(plus - debt);
})();
</script>
</body>
</html>
```
