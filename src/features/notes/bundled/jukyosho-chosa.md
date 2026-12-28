このノートは手順ノートです。住居所調査報告書（付郵便送達・公示送達用）を頼まれたら、次を守ってください。

1. このノート全文を `read_note` で読む。手順ノート自体は `write_note` で上書きしない。
2. 事件資料は `search_index` / `read_unit` / `look_image` で読む。資料に無い調査結果は作らず「要確認」と書く。利用者の個人名は書かず、調査者は「利用者」または資料にある肩書だけにする。
3. 報告書は HTML を書き写さず、`create_html` にこのノートの id を `template_note_id`、下の JSON を `data` として渡す。
4. 裁判所書式「住居所調査報告書(付郵便送達・公示送達用)」の項目を漏らさない。結論と調査内容はチェック表示（☑ / ☐）にする。

## JSON スキーマ

```json
{
  "caseNumber": "令和○年(ハ)第○号",
  "caseName": "○○請求事件",
  "nextDate": "次回期日",
  "court": "〇〇簡易裁判所 御中",
  "date": "作成日",
  "investigator": "利用者",
  "relation": "原告との関係",
  "recipient": "被告（氏名は資料どおり）",
  "addressKind": "complaint",
  "applicationDate": "",
  "conclusion": "absent",
  "investigatedAt": "調査日",
  "ampm": "午前",
  "hour": "10",
  "place": "調査場所",
  "nameplate": "none",
  "nameplateName": "",
  "mailbox": "none",
  "mail": "none",
  "meter": "unknown",
  "remarks": "",
  "interviewee": "",
  "interview": ""
}
```

- `court` は宛先裁判所（例：〇〇簡易裁判所 御中／〇〇地方裁判所 御中）。
- `addressKind` は `complaint`（訴状記載）または `application`（申請書記載）。申請書のときは `applicationDate`。
- `conclusion` は `resident`（居住していることを確認した）または `absent`（居住の事実及び転居先を確認できなかった）。
- `nameplate` は `present` / `none`。`present` のとき `nameplateName`。
- `mailbox` は `present` / `none`。`present` のとき `mail` は `present` / `none`（郵便物・新聞等）。
- `meter` は `running` / `stopped` / `none` / `unknown`。
- 必須の目安は事件番号、宛先、作成日、受送達者、結論、調査日時、調査場所。

## 仕上げ確認

生成前:
- [ ] 事件番号、宛先裁判所、受送達者、結論が資料と一致している
- [ ] 調査日時、場所、表札、郵便受、メーター、面接内容は調査結果どおりである
- [ ] 資料に無い調査結果は作らず「要確認」とした
- [ ] 調査者は「利用者」または資料にある肩書だけにした
- [ ] 利用者の個人名を書いていない

生成後:
- [ ] `output_file` で生成データを読み直し、渡した JSON と一致するか確認した
- [ ] 結論のチェックと調査結果が矛盾していない
- [ ] 直すべき点は `edit_html` の `data` で直し、再度 `output_file` で確認した
- [ ] 解消できない疑問は最終回答に要確認として書いた

```html
<!DOCTYPE html>
<html lang="ja">
<head>
<meta charset="utf-8">
<title>住居所調査報告書</title>
<style>
  @page { size: A4 portrait; margin: 14mm 16mm; }
  body { margin: 0; color: #111; font-family: "Yu Mincho","游明朝","Noto Serif CJK JP",serif; font-size: 12px; line-height: 1.55; }
  #err { display: none; margin: 16px; padding: 12px; border: 2px solid #a00; color: #a00; font-family: sans-serif; }
  h1 { text-align: center; font-size: 18px; margin: 8px 0 12px; }
  .right { text-align: right; }
  table { width: 100%; border-collapse: collapse; margin: 8px 0; }
  th, td { border: 1px solid #333; padding: 5px 7px; vertical-align: top; text-align: left; }
  th { width: 8.5em; background: #f4f4f4; font-weight: 600; }
  .chk { font-family: "Yu Gothic","游ゴシック",sans-serif; }
  h2 { font-size: 13px; margin: 12px 0 4px; }
  @media print { body { margin: 0; } }
</style>
</head>
<body>
<div id="err"></div>
<div id="page">
  <div id="caseLine"></div>
  <div>次回期日　<span id="nextDate"></span></div>
  <h1>住居所調査報告書(付郵便送達・公示送達用)</h1>
  <div class="right" id="date"></div>
  <div id="court"></div>
  <div>調査者氏名　<span id="investigator"></span>　（原告との関係：<span id="relation"></span>）</div>
  <table>
    <tr><th>受送達者</th><td id="recipient"></td></tr>
  </table>
  <h2>1. 調査結論</h2>
  <div id="concl"></div>
  <h2>2. 調査結果</h2>
  <table>
    <tr><th>調査した日時</th><td id="when"></td></tr>
    <tr><th>調査場所</th><td id="place"></td></tr>
    <tr><th>ア 表札</th><td id="nameplate"></td></tr>
    <tr><th>イ 郵便受</th><td id="mailbox"></td></tr>
    <tr><th>ウ 電気、ガスのメーター</th><td id="meter"></td></tr>
    <tr><th>エ その他特記事項</th><td id="remarks"></td></tr>
    <tr><th>オ 面接した相手</th><td id="interviewee"></td></tr>
    <tr><th>カ 面接の内容</th><td id="interview"></td></tr>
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
  function txt(v) { return v == null || v === '' ? '' : String(v); }
  function esc(v) { return txt(v).replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;'); }
  function box(on) { return on ? '☑' : '☐'; }
  if (!D || typeof D !== 'object') return fail('データがありません。調査報告書の JSON を渡してください。');
  if (!D.caseNumber || !D.court || !D.recipient || !D.conclusion) {
    return fail('caseNumber、court、recipient、conclusion が必要です。');
  }
  document.getElementById('caseLine').textContent = txt(D.caseNumber) + '　' + txt(D.caseName);
  document.getElementById('nextDate').textContent = txt(D.nextDate) || '要確認';
  document.getElementById('date').textContent = txt(D.date) || '要確認';
  document.getElementById('court').textContent = txt(D.court);
  document.getElementById('investigator').textContent = txt(D.investigator) || '利用者';
  document.getElementById('relation').textContent = txt(D.relation) || '要確認';
  document.getElementById('recipient').textContent = txt(D.recipient);
  var complaint = D.addressKind !== 'application';
  var app = D.addressKind === 'application';
  var resident = D.conclusion === 'resident';
  var absent = D.conclusion === 'absent';
  var kind = '［' + box(complaint) + '訴状記載　' + box(app) + '申請書（' + (esc(D.applicationDate) || '　月　日') + '付け）記載］';
  document.getElementById('concl').innerHTML =
    '<div class="chk">' + box(resident) + kind + 'の住居所について下記調査の結果、居住していることを確認しました。</div>' +
    '<div class="chk">' + box(absent) + kind + 'の住居所について下記調査の結果、居住の事実及び転居先を確認することができませんでした。</div>';
  document.getElementById('when').textContent = (txt(D.investigatedAt) || '要確認') + '　' + (txt(D.ampm) || '') + '　' + (txt(D.hour) ? txt(D.hour) + '時' : '');
  document.getElementById('place').textContent = txt(D.place) || '要確認';
  var np = D.nameplate === 'present';
  document.getElementById('nameplate').innerHTML = '<span class="chk">' + box(np) + 'あり（姓名：' + (esc(D.nameplateName) || '　　') + '）　' + box(D.nameplate === 'none') + 'なし</span>';
  var mb = D.mailbox === 'present';
  document.getElementById('mailbox').innerHTML = '<span class="chk">' + box(mb) + 'あり（郵便物・新聞等　' + box(D.mail === 'present') + 'あり　' + box(D.mail === 'none') + 'なし）　' + box(D.mailbox === 'none') + 'なし</span>';
  document.getElementById('meter').innerHTML = '<span class="chk">' + box(D.meter === 'running' || D.meter === 'stopped') + 'あり（' + box(D.meter === 'running') + '動いている　' + box(D.meter === 'stopped') + '動いていない）　' + box(D.meter === 'none') + 'なし　' + box(D.meter === 'unknown' || !D.meter) + '不明</span>';
  document.getElementById('remarks').textContent = txt(D.remarks);
  document.getElementById('interviewee').textContent = txt(D.interviewee) || '本人、配偶者、大家、管理人、隣人等';
  document.getElementById('interview').textContent = txt(D.interview);
})();
</script>
</body>
</html>
```
