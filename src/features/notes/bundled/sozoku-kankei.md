このノートは手順ノートです。相続関係図を頼まれたら、次を守ってください。

1. このノート全文を `read_note` で読む。手順ノート自体は `write_note` で上書きしない。
2. 戸籍・住民票・事件資料は `search_index` / `read_unit` / `look_image` で読む。資料に無い氏名・日付・続柄は作らず「要確認」と書く。利用者の個人名は書かず、必要なら「利用者」と書く。
3. 図は HTML を書き写さず、`create_html` にこのノートの id を `template_note_id`、下の JSON を `data` として渡す。`filename` は「相続関係図」などにする。
4. 出力は読みやすく整える。欠けた必須項目は図の側でエラーになるので、渡す前に JSON を揃える。

## JSON スキーマ

```json
{
  "title": "相続関係図",
  "decedent": "p1",
  "date": "作成日",
  "author": "利用者",
  "layout": "horizontal",
  "persons": [
    {
      "id": "p1",
      "name": "氏名（資料どおり。不明なら要確認）",
      "rel": "本人",
      "kind": "dec",
      "birth": "",
      "death": "",
      "addr": "",
      "honseki": "",
      "role": "",
      "of": "",
      "note": ""
    }
  ],
  "marriages": [
    { "id": "m1", "a": "p1", "b": "p2", "note": "", "single": false }
  ]
}
```

- `decedent` は被相続人の `persons.id`。
- `layout` は省略時または `"horizontal"` で横型（世代を左から右）。`"vertical"` で縦型（世代を上から下）。
- `kind` は `dec`（被相続人・太枠）、`ren`（相続放棄・灰色）、それ以外は通常。
- `of` は親の `id`。配列でもよい。
- `marriages.single` が true なら内縁などの点線。婚姻は二重線。
- 必須は `persons`（1人以上）と各人の `id`・`name`。

## 手順

1. 被相続人と相続人・関係者を資料から拾う。
2. 婚姻・親子・死亡・放棄を JSON にする。
3. `create_html` を `template_note_id` と `data` で呼ぶ。
4. 保存されたファイル名を回答に書く。

```html
<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="utf-8">
<title>相続関係図</title>
<style>
  @page { size: A4 landscape; margin: 10mm; }
  html, body { margin: 0; padding: 0; background: #fff; color: #111; }
  body { font-family: "Yu Mincho","游明朝","Noto Serif CJK JP",serif; }
  #err { display: none; margin: 16px; padding: 12px; border: 2px solid #a00; color: #a00; font-family: "Yu Gothic","游ゴシック","Noto Sans CJK JP",sans-serif; }
  #page { width: 277mm; min-height: 190mm; margin: 0 auto; position: relative; overflow: hidden; }
  header { padding: 4px 8px 8px; }
  h1 { font-size: 18px; margin: 0 0 4px; text-align: center; letter-spacing: 0.2em; }
  .meta { font-size: 11px; display: flex; justify-content: space-between; gap: 12px; }
  #stage { position: relative; transform-origin: top left; }
  svg.lines { position: absolute; left: 0; top: 0; overflow: visible; pointer-events: none; }
  .person { position: absolute; box-sizing: border-box; width: 132px; min-height: 72px; padding: 4px 6px; border: 1px solid #222; background: #fff; font-size: 11px; line-height: 1.35; }
  .person.dec { border: 3px solid #111; }
  .person.ren { background: #e6e6e6; color: #444; border-color: #888; }
  .person .nm { font-weight: 700; font-size: 13px; }
  .person .sub { color: #333; }
  @media print {
    body { background: #fff; }
    #page { width: auto; min-height: auto; }
  }
</style>
</head>
<body>
<div id="err"></div>
<div id="page">
  <header>
    <h1 id="ttl">相続関係図</h1>
    <div class="meta"><span id="left"></span><span id="right"></span></div>
  </header>
  <div id="stage"><svg class="lines" id="svg"></svg></div>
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
  if (!D || typeof D !== 'object') return fail('データがありません。persons を含む JSON を渡してください。');
  if (!Array.isArray(D.persons) || D.persons.length === 0) return fail('persons がありません。');
  var persons = D.persons;
  var byId = {};
  for (var i = 0; i < persons.length; i++) {
    var p = persons[i];
    if (!p || !p.id || !p.name) return fail('persons の各要素に id と name が必要です。');
    byId[p.id] = p;
  }
  var marriages = Array.isArray(D.marriages) ? D.marriages : [];
  var decedent = D.decedent || (persons.filter(function (x) { return x.kind === 'dec'; })[0] || {}).id;
  if (!decedent || !byId[decedent]) return fail('decedent（被相続人の id）が persons にありません。');

  function parentsOf(p) {
    if (!p || p.of == null || p.of === '') return [];
    return Array.isArray(p.of) ? p.of : [p.of];
  }
  var gen = {};
  gen[decedent] = 0;
  var changed = true, guard = 0;
  while (changed && guard++ < 50) {
    changed = false;
    marriages.forEach(function (m) {
      if (!m || !byId[m.a] || !byId[m.b]) return;
      if (gen[m.a] != null && gen[m.b] == null) { gen[m.b] = gen[m.a]; changed = true; }
      if (gen[m.b] != null && gen[m.a] == null) { gen[m.a] = gen[m.b]; changed = true; }
    });
    persons.forEach(function (p) {
      var ps = parentsOf(p);
      if (gen[p.id] == null && ps.length) {
        var g = null;
        ps.forEach(function (id) { if (gen[id] != null) g = g == null ? gen[id] + 1 : Math.max(g, gen[id] + 1); });
        if (g != null) { gen[p.id] = g; changed = true; }
      }
      if (gen[p.id] != null) {
        ps.forEach(function (id) {
          if (byId[id] && gen[id] == null) { gen[id] = gen[p.id] - 1; changed = true; }
        });
      }
    });
  }
  persons.forEach(function (p) { if (gen[p.id] == null) gen[p.id] = 0; });

  var vertical = D.layout === 'vertical';
  var gens = {};
  persons.forEach(function (p) {
    var g = gen[p.id];
    (gens[g] || (gens[g] = [])).push(p);
  });
  var keys = Object.keys(gens).map(Number).sort(function (a, b) { return a - b; });
  var boxW = 132, boxH = 78, gapX = 36, gapY = 48, originX = 16, originY = 8;
  var pos = {};
  keys.forEach(function (g, gi) {
    var row = gens[g];
    row.sort(function (a, b) {
      if (a.id === decedent) return -1;
      if (b.id === decedent) return 1;
      return String(a.name).localeCompare(String(b.name), 'ja');
    });
    row.forEach(function (p, pi) {
      var x, y;
      if (vertical) {
        x = originX + pi * (boxW + gapX);
        y = originY + gi * (boxH + gapY);
      } else {
        x = originX + gi * (boxW + gapX + 28);
        y = originY + pi * (boxH + gapY);
      }
      pos[p.id] = { x: x, y: y, cx: x + boxW / 2, cy: y + boxH / 2 };
    });
  });

  var stage = document.getElementById('stage');
  var svg = document.getElementById('svg');
  var maxX = 0, maxY = 0;
  persons.forEach(function (p) {
    var r = pos[p.id];
    maxX = Math.max(maxX, r.x + boxW);
    maxY = Math.max(maxY, r.y + boxH);
    var div = document.createElement('div');
    var kind = p.kind === 'dec' || p.id === decedent ? 'dec' : (p.kind === 'ren' || /放棄/.test(p.role || '') ? 'ren' : '');
    div.className = 'person' + (kind ? ' ' + kind : '');
    div.style.left = r.x + 'px';
    div.style.top = r.y + 'px';
    var lines = [];
    lines.push('<div class="nm"></div>');
    div.innerHTML = lines.join('');
    div.querySelector('.nm').textContent = p.name;
    function add(label, val) {
      if (!val) return;
      var s = document.createElement('div');
      s.className = 'sub';
      s.textContent = (label ? label : '') + val;
      div.appendChild(s);
    }
    add('', p.rel || '');
    add('生 ', p.birth || '');
    add('没 ', p.death || '');
    add('', p.role || '');
    add('', p.note || '');
    stage.appendChild(div);
  });

  function line(x1, y1, x2, y2, opt) {
    var el = document.createElementNS('http://www.w3.org/2000/svg', 'line');
    el.setAttribute('x1', x1); el.setAttribute('y1', y1);
    el.setAttribute('x2', x2); el.setAttribute('y2', y2);
    el.setAttribute('stroke', '#222');
    el.setAttribute('stroke-width', opt && opt.w ? opt.w : 1.4);
    if (opt && opt.dash) el.setAttribute('stroke-dasharray', '5 4');
    svg.appendChild(el);
  }
  marriages.forEach(function (m) {
    if (!m || !pos[m.a] || !pos[m.b]) return;
    var A = pos[m.a], B = pos[m.b];
    var dash = !!m.single;
    if (vertical) {
      var y = Math.min(A.y, B.y) + boxH + 8;
      line(A.cx, A.y + boxH, A.cx, y, { dash: dash });
      line(B.cx, B.y + boxH, B.cx, y, { dash: dash });
      line(A.cx, y, B.cx, y, { dash: dash, w: 1.4 });
      if (!dash) line(A.cx, y + 3, B.cx, y + 3, { w: 1.4 });
    } else {
      var x = Math.min(A.x, B.x) + boxW + 8;
      line(A.x + boxW, A.cy, x, A.cy, { dash: dash });
      line(B.x + boxW, B.cy, x, B.cy, { dash: dash });
      line(x, A.cy, x, B.cy, { dash: dash });
      if (!dash) line(x + 3, A.cy, x + 3, B.cy, { w: 1.4 });
    }
  });
  persons.forEach(function (p) {
    parentsOf(p).forEach(function (pid) {
      if (!pos[pid] || !pos[p.id]) return;
      var A = pos[pid], B = pos[p.id];
      if (vertical) {
        var mid = (A.y + boxH + B.y) / 2;
        line(A.cx, A.y + boxH, A.cx, mid);
        line(A.cx, mid, B.cx, mid);
        line(B.cx, mid, B.cx, B.y);
      } else {
        var mid = (A.x + boxW + B.x) / 2;
        line(A.x + boxW, A.cy, mid, A.cy);
        line(mid, A.cy, mid, B.cy);
        line(mid, B.cy, B.x, B.cy);
      }
    });
  });
  svg.setAttribute('width', maxX + 20);
  svg.setAttribute('height', maxY + 20);
  stage.style.width = (maxX + 20) + 'px';
  stage.style.height = (maxY + 20) + 'px';

  document.getElementById('ttl').textContent = D.title || '相続関係図';
  document.getElementById('left').textContent = (D.date ? '作成日 ' + D.date : '') ;
  document.getElementById('right').textContent = (D.author ? '作成者 ' + D.author : '作成者 利用者');

  function fit() {
    var page = document.getElementById('page');
    var sw = stage.scrollWidth || maxX, sh = stage.scrollHeight || maxY;
    var pw = page.clientWidth - 16, ph = Math.max(120, page.clientHeight - 56);
    var s = Math.min(1, pw / Math.max(sw, 1), ph / Math.max(sh, 1));
    stage.style.transform = 'scale(' + s + ')';
    stage.style.height = (sh * s) + 'px';
  }
  fit();
  window.addEventListener('resize', fit);
})();
</script>
</body>
</html>
```
