このノートは手順ノートです。当事者・関係者の相関図を頼まれたら、次を守ってください。

1. このノート全文を `read_note` で読む。手順ノート自体は `write_note` で上書きしない。
2. 事件資料は `search_index` / `read_unit` / `look_image` で読む。資料に無い関係は作らず「要確認」と書く。利用者の個人名は書かず「利用者」とする。
3. 図は HTML を書き写さず、`create_html` にこのノートの id を `template_note_id`、下の JSON を `data` として渡す。配置はひな形が自動で行う。
4. 民事・会社・刑事のいずれでも、箱は個人・法人・団体、線は契約・金銭・親族・取引などを表す。

## JSON スキーマ

```json
{
  "title": "当事者・関係者相関図",
  "date": "作成日",
  "note": "備考",
  "nodes": [
    { "id": "n1", "name": "表示名", "role": "立場", "note": "短い属性" }
  ],
  "edges": [
    { "from": "n1", "to": "n2", "label": "契約関係" }
  ]
}
```

必須は `nodes`（1件以上、各 `id` と `name`）と `edges`（配列。空でも可）。`from` / `to` は node の id。

## 仕上げ確認

生成前:
- [ ] 資料にある当事者・関係者だけを箱にした
- [ ] 資料に無い関係は作らず「要確認」とした
- [ ] `nodes` の `id` が重複していない
- [ ] `edges` の `from` / `to` がすべて `nodes.id` を指している
- [ ] 利用者の個人名を書いていない

生成後:
- [ ] `output_file` で生成データを読み直し、渡した JSON と一致するか確認した
- [ ] 箱と線の対応が資料の関係と食い違っていない
- [ ] 直すべき点は `edit_html` の `data` で直し、再度 `output_file` で確認した
- [ ] 解消できない疑問は最終回答に要確認として書いた

```html
<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="utf-8">
<title>相関図</title>
<style>
  @page { size: A4 landscape; margin: 10mm; }
  body { margin: 0; color: #111; font-family: "Yu Gothic","游ゴシック","Noto Sans CJK JP",sans-serif; }
  #err { display: none; margin: 16px; padding: 12px; border: 2px solid #a00; color: #a00; }
  #page { width: 277mm; min-height: 190mm; margin: 0 auto; overflow: hidden; }
  h1 { text-align: center; font-size: 18px; margin: 4px 0; font-family: "Yu Mincho","游明朝","Noto Serif CJK JP",serif; }
  .meta { font-size: 11px; display: flex; justify-content: space-between; padding: 0 8px 6px; }
  #stage { position: relative; transform-origin: top left; }
  svg { position: absolute; left: 0; top: 0; overflow: visible; }
  .node { position: absolute; box-sizing: border-box; width: 140px; min-height: 64px; padding: 6px; border: 1.5px solid #222; background: #fff; font-size: 12px; }
  .node .nm { font-weight: 700; }
  .node .sub { font-size: 11px; color: #333; }
  @media print { #page { width: auto; } }
</style>
</head>
<body>
<div id="err"></div>
<div id="page">
  <h1 id="ttl">当事者・関係者相関図</h1>
  <div class="meta"><span id="date"></span><span id="note"></span></div>
  <div id="stage"><svg id="svg"></svg></div>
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
  if (!D || typeof D !== 'object') return fail('データがありません。nodes と edges を含む JSON を渡してください。');
  if (!Array.isArray(D.nodes) || D.nodes.length === 0) return fail('nodes がありません。');
  if (!Array.isArray(D.edges)) return fail('edges が配列ではありません。');
  var nodes = D.nodes, edges = D.edges, byId = {};
  nodes.forEach(function (n) {
    if (!n || !n.id || !n.name) return fail('nodes の各要素に id と name が必要です。');
    byId[n.id] = n;
  });
  var cols = Math.ceil(Math.sqrt(nodes.length));
  var boxW = 140, boxH = 70, gapX = 70, gapY = 56;
  var pos = {};
  nodes.forEach(function (n, i) {
    var c = i % cols, r = Math.floor(i / cols);
    var x = 20 + c * (boxW + gapX), y = 16 + r * (boxH + gapY);
    pos[n.id] = { x: x, y: y, cx: x + boxW / 2, cy: y + boxH / 2 };
  });
  var stage = document.getElementById('stage');
  var svg = document.getElementById('svg');
  var maxX = 0, maxY = 0;
  nodes.forEach(function (n) {
    var p = pos[n.id];
    maxX = Math.max(maxX, p.x + boxW); maxY = Math.max(maxY, p.y + boxH);
    var div = document.createElement('div');
    div.className = 'node';
    div.style.left = p.x + 'px'; div.style.top = p.y + 'px';
    var nm = document.createElement('div'); nm.className = 'nm'; nm.textContent = n.name; div.appendChild(nm);
    if (n.role) { var r = document.createElement('div'); r.className = 'sub'; r.textContent = n.role; div.appendChild(r); }
    if (n.note) { var t = document.createElement('div'); t.className = 'sub'; t.textContent = n.note; div.appendChild(t); }
    stage.appendChild(div);
  });
  function addLine(x1, y1, x2, y2) {
    var el = document.createElementNS('http://www.w3.org/2000/svg', 'line');
    el.setAttribute('x1', x1); el.setAttribute('y1', y1); el.setAttribute('x2', x2); el.setAttribute('y2', y2);
    el.setAttribute('stroke', '#222'); el.setAttribute('stroke-width', '1.4');
    el.setAttribute('marker-end', 'url(#arr)');
    svg.appendChild(el);
  }
  var defs = document.createElementNS('http://www.w3.org/2000/svg', 'defs');
  defs.innerHTML = '<marker id="arr" markerWidth="8" markerHeight="8" refX="7" refY="4" orient="auto"><path d="M0,0 L8,4 L0,8 z" fill="#222"/></marker>';
  svg.appendChild(defs);
  edges.forEach(function (e) {
    if (!e || !pos[e.from] || !pos[e.to]) return;
    var A = pos[e.from], B = pos[e.to];
    addLine(A.cx, A.cy, B.cx, B.cy);
    if (e.label) {
      var tx = document.createElementNS('http://www.w3.org/2000/svg', 'text');
      tx.setAttribute('x', (A.cx + B.cx) / 2); tx.setAttribute('y', (A.cy + B.cy) / 2 - 4);
      tx.setAttribute('font-size', '11'); tx.setAttribute('text-anchor', 'middle');
      tx.textContent = e.label;
      svg.appendChild(tx);
    }
  });
  svg.setAttribute('width', maxX + 24); svg.setAttribute('height', maxY + 24);
  stage.style.width = (maxX + 24) + 'px'; stage.style.height = (maxY + 24) + 'px';
  document.getElementById('ttl').textContent = D.title || '当事者・関係者相関図';
  document.getElementById('date').textContent = D.date ? '作成日 ' + D.date : '';
  document.getElementById('note').textContent = D.note || '';
  function fit() {
    var page = document.getElementById('page');
    var sw = stage.scrollWidth, sh = stage.scrollHeight;
    var s = Math.min(1, (page.clientWidth - 12) / Math.max(sw, 1), (page.clientHeight - 48) / Math.max(sh, 1));
    stage.style.transform = 'scale(' + s + ')';
  }
  fit();
  window.addEventListener('resize', fit);
})();
</script>
</body>
</html>
```
