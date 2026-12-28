このノートは手順ノートです。相続関係図を頼まれたら、次を守ってください。

1. このノート全文を `read_note` で読む。手順ノート自体は `write_note` で上書きしない。
2. 戸籍・住民票・事件資料は `search_index` / `read_unit` / `look_image` で読む。資料に無い氏名・日付・続柄は作らず「要確認」と書く。利用者の個人名は書かず「利用者」とする。
3. 図は HTML を書き写さず、`create_html` にこのノートの id を `template_note_id`、下の JSON を `data` として渡す。`filename` は「相続関係図」などにする。
4. 出力は読みやすく整える。欠けた必須項目や参照切れは図の側でエラーになるので、渡す前に JSON を揃える。

## 相続開始時を基準にする

相続人は、被相続人の死亡（相続開始）の時点で決まる。作業はその時点を基準にする。

1. **出生から死亡までの戸籍**を確認する。被相続人について、出生から死亡までの連続した戸籍（除籍・改製原を含む）を読み、婚姻・離婚・養子縁組・離縁・認知・死亡の記載を落とさない。配偶者・子・直系尊属・兄弟姉妹についても、相続開始時に生存していたか、先に死亡していたかを戸籍で確かめる。
2. **相続人の範囲と順位**を次の順で見る。
   - 配偶者は常に相続人になる。相続開始時に婚姻が続いていたかを確認する。離婚後の元配偶者は相続人ではない。内縁は相続人ではない。
   - 第1順位は子（およびその代襲者）。実子・養子・嫡出でない子を区別せず、資料にある子を拾う。
   - 第1順位がいないときに第2順位の直系尊属（親、いなければ祖父母など）。
   - 第1・第2順位がいないときに第3順位の兄弟姉妹（およびその代襲者）。
3. **代襲相続と数次相続を混同しない。**
   - 代襲相続は、相続人が被相続人より先に死亡していた（または相続欠格・廃除）ときに、その者の子が代わって相続する制度である。
   - 相続放棄をした者の子は代襲しない。放棄者は初めから相続人でなかったものとみなされる。
   - 兄弟姉妹の代襲は甥・姪までで止まる。甥姪の子（又甥・又姪）までは代襲しない。
   - 数次相続は、被相続人の死亡後に相続人が死亡し、その相続人の相続がさらに開始する場合である。代襲相続ではない。図では死亡の前後関係が分かるように `death` を書く。
4. 養子は養親の相続人になる。特別養子は実方との親族関係が終了する。普通養子は実方の相続権も残るので、資料にある範囲で両方を落とさない。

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

既存の項目名（`title`、`decedent`、`date`、`author`、`layout`、`persons[]`、`marriages[]`）はそのまま使う。必須は `persons`（1人以上）、各人の `id`・`name`、および `decedent`。

### 項目の意味

- `decedent` は被相続人の `persons.id`。図の起点になる。欠けている、または `persons` に無い id なら図はエラーになる。
- `layout` は省略時または `"horizontal"` で横型（世代を左から右）。`"vertical"` で縦型（世代を上から下）。
- `id` は図の中で一意にする。重複するとエラーになる。
- `of` は親の `id`。文字列でも配列でもよい。両親が分かるときは `"of": ["p6", "p7"]` のように両方書く。親の id が `persons` に無いとエラーになる。親子が循環してもエラーになる。
- `marriages` は婚姻・内縁などの組合せ。`a` と `b` は `persons.id`。
  - 婚姻中・離婚済みの法律婚は `single` を省略するか `false`。線は二重線。
  - 離婚は婚姻の線を残し、`note` に「離婚」と日付が資料にあれば書く。
  - 再婚は、同じ人を含む婚姻を複数書く。
  - 内縁など婚姻届のない関係は `"single": true`。線は点線。相続人にはならない。
  - `note` には婚姻日・離婚日など、線の近くに出したい短い注記を書く。
- `kind` は見た目の区別。
  - `dec` … 被相続人（太枠）。`decedent` と一致させる。
  - `ren` … 相続放棄が資料で確認できた人（灰色）。
  - それ以外、または省略 … 通常。
- `role` は「相続人」「代襲相続人」「相続放棄」など役割。放棄していない人に「相続放棄」とだけ書かない。否定するときは「相続放棄していない」「放棄なし」と書き、`kind` は `ren` にしない。
- `birth` / `death` の書き方。
  - 日付が分かるときは日付だけを書く（例: `昭和30年4月1日`）。図が「生」「没」を付ける。
  - 死亡の事実はあるが日付が不明なら `死亡` または `没年月日不詳`。`没 死亡` にはしない。
  - 生死自体が不明なら `death` を `要確認` にする。日付不明と生死不明を混ぜない。
  - 生存が確認できている人の `death` は空にする。
- `addr`（住所）と `honseki`（本籍）は、資料にあり図の下の一覧に出した方がよいときに書く。誰か1人でも持っていれば、氏名・続柄をキーにした補足表が図の下に出る。
- `rel` は本人から見た続柄（本人、配偶者、長男、兄、甥など）。
- `note` はその人の短い補足。

### 架空の記載例

資料上の役割だけで書いた例。実在の氏名は使わない。

```json
{
  "title": "相続関係図",
  "decedent": "p1",
  "date": "令和8年1月15日",
  "author": "利用者",
  "layout": "horizontal",
  "persons": [
    { "id": "p1", "name": "被相続人", "rel": "本人", "kind": "dec", "birth": "昭和20年1月1日", "death": "令和7年12月1日", "of": ["p6", "p7"] },
    { "id": "p2", "name": "配偶者", "rel": "配偶者", "role": "相続人", "birth": "昭和22年2月2日" },
    { "id": "p3", "name": "長男", "rel": "長男", "role": "相続人", "of": ["p1", "p2"], "birth": "昭和50年3月3日" },
    { "id": "p4", "name": "兄", "rel": "兄", "of": ["p6", "p7"], "death": "令和2年5月5日" },
    { "id": "p5", "name": "甥", "rel": "甥", "of": "p4", "role": "代襲相続人", "note": "兄が被相続人より先に死亡" },
    { "id": "p6", "name": "父", "rel": "父", "death": "平成10年8月8日" },
    { "id": "p7", "name": "母", "rel": "母", "death": "平成20年9月9日" }
  ],
  "marriages": [
    { "id": "m1", "a": "p1", "b": "p2", "note": "昭和48年婚姻" },
    { "id": "m2", "a": "p6", "b": "p7" }
  ]
}
```

この例は、第1順位の子がいるので兄は相続人にならない。兄が先に死亡し、第1・第2順位がいない事案なら、甥を代襲相続人として検討する。放棄者がいる場合は `kind` を `ren` にし、その子を代襲相続人にしない。

## 手順

1. 相続開始日（被相続人の死亡日）を確定する。不明なら「要確認」。
2. 出生から死亡までの戸籍を読み、被相続人・配偶者・子・直系尊属・兄弟姉妹と、代襲や養子に関係する人を拾う。
3. 相続開始時の生存・死亡、婚姻・離婚・内縁、養子縁組、相続放棄の有無を JSON にする。
4. 生成前の仕上げ確認をしてから、`create_html` を `template_note_id` と `data` で呼ぶ。
5. 保存されたファイルを `output_file` で読み、図のエラー・警告とデータを照合する。誤りは `edit_html` で直す。
6. 保存されたファイル名と、残った要確認を回答に書く。

## 仕上げ確認

生成前:
- [ ] 戸籍等の資料と氏名・続柄・日付が一致している
- [ ] 相続開始時を基準に、配偶者・子・直系尊属・兄弟姉妹の順で漏れがない
- [ ] 人の重複・欠落がなく、`id` が一人一意である
- [ ] `decedent`、`of`、`marriages` の id が `persons` と一致している
- [ ] 死亡日の前後関係が資料と合い、代襲相続と数次相続を取り違えていない
- [ ] 放棄者の子を代襲相続人にしていない。兄弟姉妹の代襲は甥姪までにしている
- [ ] 配偶者・離婚・養子・相続放棄の記載が資料どおりである
- [ ] 不明な日付・生死・続柄は「要確認」とし、日付不明と生死不明を分けている
- [ ] 利用者の個人名を書いていない

生成後:
- [ ] `output_file` で生成データを読み直し、渡した JSON と一致するか確認した
- [ ] 図がエラー表示になっていない。重複 id、参照切れ、親子の循環がない
- [ ] 甥姪が被相続人の子の位置に並んでいない。夫婦が隣り合い、婚姻線・親子線が追える
- [ ] 警告（被相続人の死亡日なし、代襲の前提となる親の死亡日なし、孤立した人）があれば資料に戻って確認した
- [ ] 直すべき点は `edit_html` の `data` で直し、再度 `output_file` で確認した
- [ ] 解消できない疑問は最終回答に要確認として書いた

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
  #warn { display: none; margin: 8px 12px; padding: 8px 12px; border: 1px solid #a67c00; background: #fff8e1; color: #5c4300; font-family: "Yu Gothic","游ゴシック","Noto Sans CJK JP",sans-serif; font-size: 12px; }
  #scaleNote { display: none; margin: 8px 12px; padding: 8px 12px; border: 1px solid #666; background: #f4f4f4; font-family: "Yu Gothic","游ゴシック","Noto Sans CJK JP",sans-serif; font-size: 12px; }
  #page { width: 277mm; min-height: 190mm; margin: 0 auto; position: relative; overflow: visible; box-sizing: border-box; padding: 4px 6px 10px; }
  header { padding: 4px 8px 6px; }
  h1 { font-size: 18px; margin: 0 0 4px; text-align: center; letter-spacing: 0.2em; }
  .meta { font-size: 11px; display: flex; justify-content: space-between; gap: 12px; }
  #legend { font-size: 11px; padding: 2px 8px 8px; font-family: "Yu Gothic","游ゴシック","Noto Sans CJK JP",sans-serif; display: flex; flex-wrap: wrap; gap: 10px 16px; }
  #legend span { display: inline-flex; align-items: center; gap: 6px; }
  .lg-dec { display: inline-block; width: 18px; height: 12px; border: 3px solid #111; background: #fff; }
  .lg-ren { display: inline-block; width: 18px; height: 12px; border: 1px solid #888; background: #e6e6e6; }
  .lg-mar { display: inline-block; width: 22px; height: 0; border-top: 3px double #222; }
  .lg-sin { display: inline-block; width: 22px; height: 0; border-top: 2px dashed #222; }
  #stage { position: relative; transform-origin: top left; }
  svg.lines { position: absolute; left: 0; top: 0; overflow: visible; pointer-events: none; }
  .person { position: absolute; box-sizing: border-box; width: 132px; min-height: 72px; padding: 4px 6px; border: 1px solid #222; background: #fff; font-size: 11px; line-height: 1.35; overflow-wrap: anywhere; word-break: break-word; }
  .person.dec { border: 3px solid #111; }
  .person.ren { background: #e6e6e6; color: #444; border-color: #888; }
  .person .nm { font-weight: 700; font-size: 13px; }
  .person .sub { color: #333; }
  #extra { margin: 10px 8px 0; }
  #extra h2 { font-size: 13px; margin: 8px 0 4px; }
  table.addr { width: 100%; border-collapse: collapse; font-size: 11px; font-family: "Yu Gothic","游ゴシック","Noto Sans CJK JP",sans-serif; }
  table.addr th, table.addr td { border: 1px solid #333; padding: 3px 6px; text-align: left; vertical-align: top; }
  table.addr th { background: #eee; }
  @media print {
    html, body, #page, .person, .person.ren, #warn, #scaleNote, table.addr th {
      print-color-adjust: exact;
      -webkit-print-color-adjust: exact;
    }
    body { background: #fff; }
    #page { width: 277mm; min-height: 190mm; margin: 0; }
  }
</style>
</head>
<body>
<div id="err"></div>
<div id="warn"></div>
<div id="scaleNote"></div>
<div id="page">
  <header>
    <h1 id="ttl">相続関係図</h1>
    <div class="meta"><span id="left"></span><span id="right"></span></div>
  </header>
  <div id="legend">
    <span><i class="lg-dec"></i>被相続人（太枠）</span>
    <span><i class="lg-ren"></i>相続放棄（灰色）</span>
    <span><i class="lg-mar"></i>婚姻（二重線）</span>
    <span><i class="lg-sin"></i>内縁など（点線）</span>
  </div>
  <div id="stage"><svg class="lines" id="svg"></svg></div>
  <div id="extra"></div>
</div>
<script>
(function () {
  var D = /*ARGOS_DATA*/;
  function fail(msg) {
    var el = document.getElementById('err');
    el.style.display = 'block';
    el.textContent = msg;
    document.getElementById('page').style.display = 'none';
    var w = document.getElementById('warn');
    if (w) w.style.display = 'none';
  }
  function txt(v) { return v == null ? '' : String(v); }
  function parentsOf(p) {
    if (!p || p.of == null || p.of === '') return [];
    return Array.isArray(p.of) ? p.of : [p.of];
  }
  function isRenounced(p) {
    if (!p) return false;
    if (p.kind === 'ren') return true;
    var role = txt(p.role);
    if (!role) return false;
    if (/放棄していない|放棄なし|放棄せず|放棄しない|放棄をしない|放棄しておりません/.test(role)) return false;
    if (/していない|しておりません|ではない|でない|なし/.test(role) && /放棄/.test(role)) return false;
    return /相続放棄|放棄した|放棄済|放棄済み/.test(role);
  }
  function lifeText(prefix, val) {
    var s = txt(val).replace(/^\s+|\s+$/g, '');
    if (!s) return '';
    if (s === '要確認' || s === '不明' || s === '不詳') return s;
    if (/要確認/.test(s) && !/[0-9０-９]/.test(s)) return s;
    if (prefix === '没' && /^(死亡|没|死去|死没|死亡済)/.test(s)) return s;
    if (prefix === '没' && /死亡|死去/.test(s) && !/^[没]/.test(s) && !/[0-9０-９]/.test(s)) return s;
    if (prefix === '生' && /^(出生|誕生)/.test(s) && !/[0-9０-９]/.test(s)) return s;
    if (s.indexOf(prefix) === 0) return s;
    return prefix + ' ' + s;
  }
  function markedHeir(p) {
    var s = txt(p && p.role) + ' ' + txt(p && p.kind) + ' ' + txt(p && p.note);
    return /代襲相続人|相続人/.test(s);
  }
  if (!D || typeof D !== 'object') return fail('データがありません。persons を含む JSON を渡してください。');
  if (!Array.isArray(D.persons) || D.persons.length === 0) return fail('persons がありません。');
  var persons = D.persons;
  var byId = {};
  var dup = [];
  for (var i = 0; i < persons.length; i++) {
    var p = persons[i];
    if (!p || !p.id || !p.name) return fail('persons の各要素に id と name が必要です。');
    if (byId[p.id]) dup.push(p.id);
    byId[p.id] = p;
  }
  if (dup.length) return fail('persons の id が重複しています（' + dup.join('、') + '）。');
  var marriages = Array.isArray(D.marriages) ? D.marriages : [];
  if (!D.decedent) return fail('decedent（被相続人の id）がありません。');
  var decedent = D.decedent;
  if (!byId[decedent]) return fail('decedent（被相続人の id）が persons にありません。');

  var badRef = [];
  persons.forEach(function (person) {
    parentsOf(person).forEach(function (pid) {
      if (!pid || !byId[pid]) badRef.push((person.id || '') + '.of→' + pid);
      if (pid === person.id) badRef.push(person.id + ' が自分自身を親にしています');
    });
  });
  marriages.forEach(function (m, mi) {
    if (!m) { badRef.push('marriages[' + mi + ']'); return; }
    if (!m.a || !byId[m.a]) badRef.push('marriages の a=' + txt(m.a));
    if (!m.b || !byId[m.b]) badRef.push('marriages の b=' + txt(m.b));
  });
  if (badRef.length) return fail('存在しない id を参照しています（' + badRef.join('、') + '）。');

  var childrenOf = {};
  persons.forEach(function (person) {
    parentsOf(person).forEach(function (pid) {
      (childrenOf[pid] || (childrenOf[pid] = [])).push(person.id);
    });
  });
  var cycle = false;
  var walk = {};
  function dfsCycle(id) {
    if (walk[id] === 1) { cycle = true; return; }
    if (walk[id] === 2) return;
    walk[id] = 1;
    (childrenOf[id] || []).forEach(dfsCycle);
    walk[id] = 2;
  }
  persons.forEach(function (person) { dfsCycle(person.id); });
  if (cycle) return fail('親子関係が循環しています。of の参照を確認してください。');

  var adj = {};
  function link(a, b) {
    if (!a || !b || a === b) return;
    (adj[a] || (adj[a] = [])).push(b);
    (adj[b] || (adj[b] = [])).push(a);
  }
  marriages.forEach(function (m) { if (m && byId[m.a] && byId[m.b]) link(m.a, m.b); });
  persons.forEach(function (person) {
    parentsOf(person).forEach(function (pid) { link(person.id, pid); });
  });
  function componentOf(start) {
    var seen = {};
    var stack = [start];
    seen[start] = true;
    while (stack.length) {
      var id = stack.pop();
      (adj[id] || []).forEach(function (n) {
        if (!seen[n]) { seen[n] = true; stack.push(n); }
      });
    }
    return seen;
  }
  var mainSet = componentOf(decedent);
  var isolated = persons.filter(function (person) { return !mainSet[person.id]; }).map(function (person) { return person.id; });

  var warnings = [];
  if (!txt(byId[decedent].death).replace(/^\s+|\s+$/g, '')) {
    warnings.push('被相続人に死亡日（death）がありません。相続開始時の確認に必要です。');
  }
  persons.forEach(function (person) {
    if (!markedHeir(person)) return;
    parentsOf(person).forEach(function (pid) {
      if (pid === decedent) return;
      var par = byId[pid];
      if (par && !txt(par.death).replace(/^\s+|\s+$/g, '')) {
        warnings.push(person.name + ' が相続人または代襲相続人ですが、親（' + par.name + '）に死亡の記載がありません。代襲相続の前提を確認してください。');
      }
    });
  });
  if (isolated.length) {
    warnings.push('被相続人と婚姻・親子でつながっていない人がいます（' + isolated.join('、') + '）。');
  }
  if (warnings.length) {
    var warnEl = document.getElementById('warn');
    warnEl.style.display = 'block';
    warnEl.textContent = '確認事項: ' + warnings.join(' ');
  }

  var inputIndex = {};
  persons.forEach(function (person, idx) { inputIndex[person.id] = idx; });

  function assignGenerations(ids, rootId) {
    var gen = {};
    var idset = {};
    ids.forEach(function (id) { idset[id] = true; });
    gen[rootId] = 0;
    var changed = true, guard = 0;
    while (changed && guard++ < 80) {
      changed = false;
      marriages.forEach(function (m) {
        if (!m || !idset[m.a] || !idset[m.b]) return;
        if (gen[m.a] != null && gen[m.b] == null) { gen[m.b] = gen[m.a]; changed = true; }
        if (gen[m.b] != null && gen[m.a] == null) { gen[m.a] = gen[m.b]; changed = true; }
      });
      ids.forEach(function (id) {
        var person = byId[id];
        var ps = parentsOf(person).filter(function (pid) { return idset[pid]; });
        if (gen[id] == null && ps.length) {
          var g = null;
          ps.forEach(function (pid) { if (gen[pid] != null) g = g == null ? gen[pid] + 1 : Math.max(g, gen[pid] + 1); });
          if (g != null) { gen[id] = g; changed = true; }
        }
        if (gen[id] != null) {
          ps.forEach(function (pid) {
            if (gen[pid] == null) { gen[pid] = gen[id] - 1; changed = true; }
          });
        }
      });
    }
    ids.forEach(function (id) { if (gen[id] == null) gen[id] = 0; });
    return gen;
  }

  var components = [];
  var claimed = {};
  function addComponent(start, isMain) {
    var set = componentOf(start);
    var ids = persons.filter(function (person) { return set[person.id]; }).map(function (person) { return person.id; });
    ids.forEach(function (id) { claimed[id] = true; });
    var root = isMain ? decedent : ids.slice().sort(function (a, b) { return inputIndex[a] - inputIndex[b]; })[0];
    ids.forEach(function (id) {
      var hasParent = parentsOf(byId[id]).some(function (pid) { return set[pid]; });
      if (!hasParent && inputIndex[id] < inputIndex[root] && !isMain) root = id;
    });
    if (!isMain) {
      var roots = ids.filter(function (id) {
        return !parentsOf(byId[id]).some(function (pid) { return set[pid]; });
      }).sort(function (a, b) { return inputIndex[a] - inputIndex[b]; });
      if (roots.length) root = roots[0];
    }
    components.push({ ids: ids, gen: assignGenerations(ids, root), main: !!isMain });
  }
  addComponent(decedent, true);
  persons.forEach(function (person) {
    if (!claimed[person.id]) addComponent(person.id, false);
  });

  var gen = {};
  components.forEach(function (c) {
    c.ids.forEach(function (id) { gen[id] = c.gen[id]; });
  });

  var vertical = D.layout === 'vertical';
  var BOX_W = 132;
  var GAP_X = 36;
  var GAP_Y = 28;
  var LANE = 16;
  var originX = 16;
  var originY = 8;

  function spousesIn(id, idset) {
    var out = [];
    marriages.forEach(function (m) {
      if (!m) return;
      if (m.a === id && idset[m.b] && out.indexOf(m.b) < 0) out.push(m.b);
      if (m.b === id && idset[m.a] && out.indexOf(m.a) < 0) out.push(m.a);
    });
    out.sort(function (a, b) { return inputIndex[a] - inputIndex[b]; });
    return out;
  }

  function orderGeneration(ids, g, orderIndex) {
    var idset = {};
    ids.forEach(function (id) { if (gen[id] === g) idset[id] = true; });
    var list = persons.filter(function (person) { return idset[person.id]; });
    var used = {};
    var clusters = [];
    list.forEach(function (person) {
      if (used[person.id]) return;
      var spouses = spousesIn(person.id, idset).filter(function (sid) { return gen[sid] === g; });
      var cluster;
      if (spouses.length >= 2) {
        cluster = [spouses[0], person.id].concat(spouses.slice(1));
      } else if (spouses.length === 1) {
        var other = spouses[0];
        cluster = inputIndex[person.id] <= inputIndex[other] ? [person.id, other] : [other, person.id];
        var otherSpouses = spousesIn(other, idset);
        if (otherSpouses.length >= 2) {
          cluster = [otherSpouses[0], other].concat(otherSpouses.slice(1));
        }
      } else {
        cluster = [person.id];
      }
      var uniq = [];
      cluster.forEach(function (id) {
        if (!used[id] && idset[id]) { used[id] = true; uniq.push(id); }
      });
      if (uniq.length) clusters.push(uniq);
    });
    list.forEach(function (person) {
      if (!used[person.id]) clusters.push([person.id]);
    });
    function anchor(cluster) {
      var best = Infinity;
      cluster.forEach(function (id) {
        parentsOf(byId[id]).forEach(function (pid) {
          if (orderIndex[pid] != null) best = Math.min(best, orderIndex[pid]);
        });
      });
      if (best === Infinity) {
        cluster.forEach(function (id) { best = Math.min(best, inputIndex[id]); });
      }
      return best;
    }
    clusters.sort(function (a, b) {
      var d = anchor(a) - anchor(b);
      if (d) return d;
      return inputIndex[a[0]] - inputIndex[b[0]];
    });
    var ordered = [];
    clusters.forEach(function (c) { c.forEach(function (id) { ordered.push(id); }); });
    return ordered;
  }

  var orderIndex = {};
  var genKeysByComp = components.map(function (c) {
    var keys = {};
    c.ids.forEach(function (id) { keys[c.gen[id]] = true; });
    return Object.keys(keys).map(Number).sort(function (a, b) { return a - b; });
  });

  var stage = document.getElementById('stage');
  var svg = document.getElementById('svg');
  var boxes = {};
  persons.forEach(function (person) {
    var div = document.createElement('div');
    var kind = person.id === decedent || person.kind === 'dec' ? 'dec' : (isRenounced(person) ? 'ren' : '');
    div.className = 'person' + (kind ? ' ' + kind : '');
    div.setAttribute('data-pid', person.id);
    var nm = document.createElement('div');
    nm.className = 'nm';
    nm.textContent = person.name;
    div.appendChild(nm);
    function add(val) {
      if (!val) return;
      var s = document.createElement('div');
      s.className = 'sub';
      s.textContent = val;
      div.appendChild(s);
    }
    add(person.rel || '');
    add(lifeText('生', person.birth));
    add(lifeText('没', person.death));
    add(person.role || '');
    add(person.note || '');
    stage.appendChild(div);
    boxes[person.id] = div;
  });

  function measure(id) {
    var el = boxes[id];
    var w = el.offsetWidth || BOX_W;
    var h = el.offsetHeight || Math.max(72, el.scrollHeight || 0);
    if (h < 72) h = 72;
    return { w: w, h: h };
  }

  var size = {};
  persons.forEach(function (person) { size[person.id] = measure(person.id); });

  var pos = {};
  var cursorMain = 0;
  components.forEach(function (c, ci) {
    var keys = genKeysByComp[ci];
    var localOrder = {};
    keys.forEach(function (g) {
      var ordered = orderGeneration(c.ids, g, localOrder);
      ordered.forEach(function (id, idx) { localOrder[id] = idx; orderIndex[id] = idx; });
      c['ord' + g] = ordered;
    });
    var genSpan = {};
    keys.forEach(function (g) {
      var ordered = c['ord' + g];
      if (vertical) {
        var rowH = 72;
        ordered.forEach(function (id) { rowH = Math.max(rowH, size[id].h); });
        genSpan[g] = rowH;
      } else {
        var colW = BOX_W;
        ordered.forEach(function (id) { colW = Math.max(colW, size[id].w); });
        genSpan[g] = colW;
      }
    });
    var familyCount = 0;
    c.ids.forEach(function (id) {
      if ((childrenOf[id] || []).some(function (ch) { return c.gen[ch] === c.gen[id] + 1; })) familyCount++;
    });
    var lanePad = Math.max(48, 28 + familyCount * LANE);
    var x0 = originX;
    var y0 = originY + cursorMain;
    keys.forEach(function (g, gi) {
      var ordered = c['ord' + g];
      if (vertical) {
        var y = y0;
        for (var k = 0; k < gi; k++) y += genSpan[keys[k]] + GAP_Y + lanePad;
        var x = x0;
        ordered.forEach(function (id) {
          pos[id] = { x: x, y: y, w: size[id].w, h: size[id].h };
          x += size[id].w + GAP_X;
        });
      } else {
        var x = x0;
        for (var k2 = 0; k2 < gi; k2++) x += genSpan[keys[k2]] + GAP_X + lanePad;
        var y = y0;
        ordered.forEach(function (id) {
          pos[id] = { x: x, y: y, w: size[id].w, h: size[id].h };
          y += size[id].h + GAP_Y;
        });
      }
    });
    function clustersFromOrdered(ordered) {
      var idset = {};
      ordered.forEach(function (id) { idset[id] = true; });
      var clusters = [];
      var i = 0;
      while (i < ordered.length) {
        var cluster = [ordered[i]];
        i += 1;
        while (i < ordered.length) {
          var next = ordered[i];
          var attached = cluster.some(function (id) {
            return spousesIn(id, idset).indexOf(next) >= 0;
          });
          if (!attached) break;
          cluster.push(next);
          i += 1;
        }
        clusters.push(cluster);
      }
      return clusters;
    }
    function clusterParents(cluster) {
      var found = [];
      cluster.forEach(function (id) {
        parentsOf(byId[id]).forEach(function (pid) {
          if (c.ids.indexOf(pid) >= 0 && found.indexOf(pid) < 0) found.push(pid);
        });
      });
      return found;
    }
    function shiftCluster(cluster, delta, axis) {
      cluster.forEach(function (id) { pos[id][axis] += delta; });
    }
    function alignChildren() {
      keys.forEach(function (g) {
        var childGen = g + 1;
        if (!c['ord' + childGen]) return;
        var clusters = clustersFromOrdered(c['ord' + childGen]);
        clusters.forEach(function (cluster) {
          var ps = clusterParents(cluster);
          if (!ps.length) return;
          if (vertical) {
            var pmin = Math.min.apply(null, ps.map(function (pid) { return pos[pid].x; }));
            var pmax = Math.max.apply(null, ps.map(function (pid) { return pos[pid].x + pos[pid].w; }));
            var cmin = Math.min.apply(null, cluster.map(function (id) { return pos[id].x; }));
            var cmax = Math.max.apply(null, cluster.map(function (id) { return pos[id].x + pos[id].w; }));
            shiftCluster(cluster, ((pmin + pmax) / 2) - ((cmin + cmax) / 2), 'x');
          } else {
            var pminY = Math.min.apply(null, ps.map(function (pid) { return pos[pid].y; }));
            var pmaxY = Math.max.apply(null, ps.map(function (pid) { return pos[pid].y + pos[pid].h; }));
            var cminY = Math.min.apply(null, cluster.map(function (id) { return pos[id].y; }));
            var cmaxY = Math.max.apply(null, cluster.map(function (id) { return pos[id].y + pos[id].h; }));
            shiftCluster(cluster, ((pminY + pmaxY) / 2) - ((cminY + cmaxY) / 2), 'y');
          }
        });
        for (var i = 1; i < clusters.length; i++) {
          var prev = clusters[i - 1];
          var cur = clusters[i];
          if (vertical) {
            var prevMax = Math.max.apply(null, prev.map(function (id) { return pos[id].x + pos[id].w; }));
            var curMin = Math.min.apply(null, cur.map(function (id) { return pos[id].x; }));
            if (curMin < prevMax + GAP_X) shiftCluster(cur, prevMax + GAP_X - curMin, 'x');
          } else {
            var prevMaxY = Math.max.apply(null, prev.map(function (id) { return pos[id].y + pos[id].h; }));
            var curMinY = Math.min.apply(null, cur.map(function (id) { return pos[id].y; }));
            if (curMinY < prevMaxY + GAP_Y) shiftCluster(cur, prevMaxY + GAP_Y - curMinY, 'y');
          }
        }
      });
    }
    alignChildren();
    alignChildren();
    var maxX = 0, maxY = 0;
    c.ids.forEach(function (id) {
      maxX = Math.max(maxX, pos[id].x + pos[id].w);
      maxY = Math.max(maxY, pos[id].y + pos[id].h);
    });
    if (vertical) cursorMain = maxY + 56;
    else cursorMain = maxY + 56;
    c.lanePad = lanePad;
  });

  var minLeft = Infinity, minTop = Infinity;
  persons.forEach(function (person) {
    minLeft = Math.min(minLeft, pos[person.id].x);
    minTop = Math.min(minTop, pos[person.id].y);
  });
  var shiftX = minLeft < originX ? originX - minLeft : 0;
  var shiftY = minTop < originY ? originY - minTop : 0;
  persons.forEach(function (person) {
    pos[person.id].x += shiftX;
    pos[person.id].y += shiftY;
    pos[person.id].cx = pos[person.id].x + pos[person.id].w / 2;
    pos[person.id].cy = pos[person.id].y + pos[person.id].h / 2;
    boxes[person.id].style.left = pos[person.id].x + 'px';
    boxes[person.id].style.top = pos[person.id].y + 'px';
  });

  function svgLine(x1, y1, x2, y2, opt) {
    var el = document.createElementNS('http://www.w3.org/2000/svg', 'line');
    el.setAttribute('x1', x1); el.setAttribute('y1', y1);
    el.setAttribute('x2', x2); el.setAttribute('y2', y2);
    el.setAttribute('stroke', '#222');
    el.setAttribute('stroke-width', opt && opt.w ? opt.w : 1.4);
    if (opt && opt.dash) el.setAttribute('stroke-dasharray', '5 4');
    if (opt && opt.marriage) el.setAttribute('data-marriage', opt.marriage);
    if (opt && opt.family) el.setAttribute('data-family', opt.family);
    svg.appendChild(el);
    return el;
  }
  function svgText(x, y, text, family) {
    if (!text) return;
    var el = document.createElementNS('http://www.w3.org/2000/svg', 'text');
    el.setAttribute('x', x); el.setAttribute('y', y);
    el.setAttribute('font-size', '10');
    el.setAttribute('fill', '#333');
    el.setAttribute('text-anchor', 'middle');
    if (family) el.setAttribute('data-family', family);
    el.textContent = text;
    svg.appendChild(el);
  }
  function adjacent(a, b) {
    var A = pos[a], B = pos[b];
    if (vertical) {
      var left = A.x <= B.x ? a : b;
      var right = left === a ? b : a;
      var between = persons.some(function (person) {
        if (person.id === a || person.id === b) return false;
        var P = pos[person.id];
        return Math.abs(P.y - A.y) < 12 && P.x > pos[left].x && P.x < pos[right].x;
      });
      var gap = pos[right].x - (pos[left].x + pos[left].w);
      return !between && gap >= 0 && gap <= GAP_X + 8 && Math.abs(A.cy - B.cy) < Math.max(A.h, B.h);
    }
    var top = A.y <= B.y ? a : b;
    var bot = top === a ? b : a;
    var betweenV = persons.some(function (person) {
      if (person.id === a || person.id === b) return false;
      var P = pos[person.id];
      return Math.abs(P.x - A.x) < 12 && P.y > pos[top].y && P.y < pos[bot].y;
    });
    var gapV = pos[bot].y - (pos[top].y + pos[top].h);
    return !betweenV && gapV >= 0 && gapV <= GAP_Y + 8 && Math.abs(A.cx - B.cx) < Math.max(A.w, B.w);
  }

  var marriageMid = {};
  marriages.forEach(function (m) {
    if (!m || !pos[m.a] || !pos[m.b]) return;
    var A = pos[m.a], B = pos[m.b];
    var dash = !!m.single;
    var mid;
    if (adjacent(m.a, m.b)) {
      if (vertical) {
        var left = A.x <= B.x ? A : B;
        var right = A.x <= B.x ? B : A;
        var y = (left.cy + right.cy) / 2;
        svgLine(left.x + left.w, y, right.x, y, { dash: dash, marriage: m.id || (m.a + '-' + m.b) });
        if (!dash) svgLine(left.x + left.w, y + 3, right.x, y + 3, { marriage: m.id || (m.a + '-' + m.b) });
        mid = { x: (left.x + left.w + right.x) / 2, y: y };
        if (m.note) svgText(mid.x, y - 6, txt(m.note));
      } else {
        var top = A.y <= B.y ? A : B;
        var bot = A.y <= B.y ? B : A;
        var x = (top.cx + bot.cx) / 2;
        svgLine(x, top.y + top.h, x, bot.y, { dash: dash, marriage: m.id || (m.a + '-' + m.b) });
        if (!dash) svgLine(x + 3, top.y + top.h, x + 3, bot.y, { marriage: m.id || (m.a + '-' + m.b) });
        mid = { x: x, y: (top.y + top.h + bot.y) / 2 };
        if (m.note) svgText(x + 28, mid.y, txt(m.note));
      }
    } else if (vertical) {
      var yLane = Math.max(A.y + A.h, B.y + B.h) + 10;
      svgLine(A.cx, A.y + A.h, A.cx, yLane, { dash: dash, marriage: m.id || '' });
      svgLine(B.cx, B.y + B.h, B.cx, yLane, { dash: dash, marriage: m.id || '' });
      svgLine(A.cx, yLane, B.cx, yLane, { dash: dash, marriage: m.id || '' });
      if (!dash) svgLine(A.cx, yLane + 3, B.cx, yLane + 3, { marriage: m.id || '' });
      mid = { x: (A.cx + B.cx) / 2, y: yLane };
      if (m.note) svgText(mid.x, yLane - 4, txt(m.note));
    } else {
      var xLane = Math.max(A.x + A.w, B.x + B.w) + 10;
      svgLine(A.x + A.w, A.cy, xLane, A.cy, { dash: dash, marriage: m.id || '' });
      svgLine(B.x + B.w, B.cy, xLane, B.cy, { dash: dash, marriage: m.id || '' });
      svgLine(xLane, A.cy, xLane, B.cy, { dash: dash, marriage: m.id || '' });
      if (!dash) svgLine(xLane + 3, A.cy, xLane + 3, B.cy, { marriage: m.id || '' });
      mid = { x: xLane, y: (A.cy + B.cy) / 2 };
      if (m.note) svgText(xLane + 24, mid.y, txt(m.note));
    }
    marriageMid[[m.a, m.b].slice().sort().join('|')] = mid;
  });

  function marriageBetween(ids) {
    if (ids.length < 2) return null;
    var key = ids.slice().sort().join('|');
    if (marriageMid[key]) return marriageMid[key];
    for (var i = 0; i < marriages.length; i++) {
      var m = marriages[i];
      if (!m) continue;
      if (ids.indexOf(m.a) >= 0 && ids.indexOf(m.b) >= 0) {
        return marriageMid[[m.a, m.b].slice().sort().join('|')] || null;
      }
    }
    return null;
  }

  var familyLane = {};
  function laneOf(key, genKey) {
    var slot = familyLane[genKey] || (familyLane[genKey] = { n: 0, map: {} });
    if (slot.map[key] == null) slot.map[key] = slot.n++;
    return slot.map[key];
  }

  var groups = {};
  persons.forEach(function (person) {
    var ps = parentsOf(person).filter(function (pid) { return pos[pid]; });
    if (!ps.length) return;
    var key = ps.slice().sort().join('|');
    (groups[key] || (groups[key] = { parents: ps.slice().sort(), children: [] })).children.push(person.id);
  });
  Object.keys(groups).forEach(function (key) {
    var gr = groups[key];
    var parentGen = gen[gr.parents[0]];
    var lane = laneOf(key, String(parentGen));
    var married = marriageBetween(gr.parents);
    var parentRight = Math.max.apply(null, gr.parents.map(function (pid) { return pos[pid].x + pos[pid].w; }));
    var parentBottom = Math.max.apply(null, gr.parents.map(function (pid) { return pos[pid].y + pos[pid].h; }));
    var origin;
    if (married && gr.parents.length >= 2) origin = married;
    else if (gr.parents.length === 1) {
      var P = pos[gr.parents[0]];
      origin = vertical ? { x: P.cx, y: P.y + P.h } : { x: P.x + P.w, y: P.cy };
    } else {
      var xs = 0, ys = 0;
      gr.parents.forEach(function (pid) { xs += pos[pid].cx; ys += pos[pid].cy; });
      origin = { x: xs / gr.parents.length, y: ys / gr.parents.length };
    }
    gr.children.sort(function (a, b) { return (orderIndex[a] || 0) - (orderIndex[b] || 0); });
    if (vertical) {
      var exitY = parentBottom;
      var busY = parentBottom + 14 + lane * LANE;
      var minCX = origin.x, maxCX = origin.x;
      gr.children.forEach(function (cid) {
        minCX = Math.min(minCX, pos[cid].cx);
        maxCX = Math.max(maxCX, pos[cid].cx);
      });
      if (origin.y < exitY) svgLine(origin.x, origin.y, origin.x, exitY, { family: key });
      svgLine(origin.x, exitY, origin.x, busY, { family: key });
      svgLine(minCX, busY, maxCX, busY, { family: key });
      gr.children.forEach(function (cid) {
        svgLine(pos[cid].cx, busY, pos[cid].cx, pos[cid].y, { family: key });
      });
    } else {
      var exitX = parentRight;
      var busX = parentRight + 14 + lane * LANE;
      var minCY = origin.y, maxCY = origin.y;
      gr.children.forEach(function (cid) {
        minCY = Math.min(minCY, pos[cid].cy);
        maxCY = Math.max(maxCY, pos[cid].cy);
      });
      if (origin.x < exitX) svgLine(origin.x, origin.y, exitX, origin.y, { family: key });
      svgLine(exitX, origin.y, busX, origin.y, { family: key });
      svgLine(busX, minCY, busX, maxCY, { family: key });
      gr.children.forEach(function (cid) {
        svgLine(busX, pos[cid].cy, pos[cid].x, pos[cid].cy, { family: key });
      });
    }
  });

  var maxX = 0, maxY = 0;
  persons.forEach(function (person) {
    maxX = Math.max(maxX, pos[person.id].x + pos[person.id].w);
    maxY = Math.max(maxY, pos[person.id].y + pos[person.id].h);
  });
  svg.setAttribute('width', maxX + 40);
  svg.setAttribute('height', maxY + 40);
  stage.style.width = (maxX + 40) + 'px';
  stage.style.height = (maxY + 40) + 'px';

  var needAddr = persons.some(function (person) { return txt(person.addr) || txt(person.honseki); });
  if (needAddr) {
    var extra = document.getElementById('extra');
    var h2 = document.createElement('h2');
    h2.textContent = '住所・本籍';
    extra.appendChild(h2);
    var table = document.createElement('table');
    table.className = 'addr';
    table.innerHTML = '<thead><tr><th>氏名</th><th>続柄</th><th>住所</th><th>本籍</th></tr></thead>';
    var tb = document.createElement('tbody');
    persons.forEach(function (person) {
      if (!txt(person.addr) && !txt(person.honseki)) return;
      var tr = document.createElement('tr');
      [person.name, person.rel || '', person.addr || '', person.honseki || ''].forEach(function (val) {
        var td = document.createElement('td');
        td.textContent = txt(val);
        tr.appendChild(td);
      });
      tb.appendChild(tr);
    });
    table.appendChild(tb);
    extra.appendChild(table);
  }

  document.getElementById('ttl').textContent = D.title || '相続関係図';
  document.getElementById('left').textContent = (D.date ? '作成日 ' + D.date : '');
  document.getElementById('right').textContent = (D.author ? '作成者 ' + D.author : '作成者 利用者');

  var laidOutW = maxX + 40;
  var laidOutH = maxY + 40;
  function pageBox() {
    var page = document.getElementById('page');
    var printing = window.matchMedia && window.matchMedia('print').matches;
    var pw = printing ? 277 * 96 / 25.4 : (page.clientWidth || 277 * 96 / 25.4);
    var headerH = 78;
    var extraH = document.getElementById('extra').offsetHeight || 0;
    var ph = printing ? Math.max(120, 190 * 96 / 25.4 - headerH - extraH) : Math.max(160, (page.clientHeight || 190 * 96 / 25.4) - headerH);
    return { pw: pw - 16, ph: ph, headerH: headerH, extraH: extraH, printing: printing };
  }
  function fit() {
    var box = pageBox();
    var sw = laidOutW, sh = laidOutH;
    var s = Math.min(1, box.pw / Math.max(sw, 1), box.ph / Math.max(sh, 1));
    if (!isFinite(s) || s <= 0) s = 1;
    stage.style.transform = 'scale(' + s + ')';
    stage.style.width = sw + 'px';
    stage.style.height = sh + 'px';
    var page = document.getElementById('page');
    var used = box.headerH + sh * s + box.extraH + 24;
    page.style.minHeight = Math.max(190 * 96 / 25.4, used) + 'px';
    page.style.height = 'auto';
    var note = document.getElementById('scaleNote');
    if (s < 0.5) {
      note.style.display = 'block';
      note.textContent = '人数が多いため図を縮小しています。印刷時は細部が読みにくいことがあります。';
    } else {
      note.style.display = 'none';
      note.textContent = '';
    }
  }
  fit();
  window.addEventListener('resize', fit);
  window.addEventListener('beforeprint', fit);
  window.addEventListener('afterprint', fit);
})();
</script>
</body>
</html>
```
