このノートは手順ノートです。相続関係図を頼まれたら、次を守ってください。

1. このノート全文を `read_note` で読む。手順ノート自体は `write_note` で上書きしない。
2. 戸籍・住民票・事件資料は `search_index` / `read_unit` / `look_image` で読む。資料に無い氏名・日付・続柄は作らず「要確認」と書く。利用者の個人名は書かず「利用者」とする。
3. 図は HTML を書き写さず、`create_html` にこのノートの id を `template_note_id`、下の JSON を `data` として渡す。`filename` は「相続関係図」などにする。
4. 欠けた必須項目や参照切れは図の側でエラーになるので、渡す前に JSON を揃える。

## 相続開始時を基準にする

相続人は被相続人の死亡時点で決まる。出生から死亡までの戸籍を読み、配偶者・子・直系尊属・兄弟姉妹の順で確認する。代襲は先死亡などのときに子が代わる制度で、放棄者の子は代襲しない。兄弟姉妹の代襲は甥姪まで。被相続人の死後に相続人が死亡するのは数次相続であり、代襲ではない。

## JSON スキーマ

```json
{
  "title": "相続関係図",
  "decedent": "p1",
  "date": "作成日",
  "author": "利用者",
  "layout": "horizontal",
  "persons": [
    { "id": "p1", "name": "氏名（不明なら要確認）", "rel": "本人", "kind": "dec", "birth": "", "death": "", "addr": "", "honseki": "", "role": "", "of": "", "note": "" }
  ],
  "marriages": [
    { "id": "m1", "a": "p1", "b": "p2", "note": "", "single": false }
  ]
}
```

項目名（`title`、`decedent`、`date`、`author`、`layout`、`persons[]`、`marriages[]`）はそのまま使う。必須は `persons`（1人以上）、各人の `id`・`name`、および `decedent`。

- `decedent` は被相続人の id。欠けるか persons に無いとエラー。
- `layout` は省略時または `"horizontal"` で横型、`"vertical"` で縦型。
- `id` は一意。重複するとエラー。
- `of` は親の id。文字列でも配列でもよい。両親が分かるときは両方書く。無い id や循環はエラー。
- `marriages` の `a`/`b` は persons.id。法律婚は二重線。離婚は線を残し `note` に書く。再婚は同じ人を含む婚姻を複数書く。内縁は `"single": true` で点線。相続人にはならない。
- `kind` は `dec`（被相続人・太枠）、`ren`（放棄が確認できた人・灰色）、それ以外は通常。
- `role` は「相続人」「代襲相続人」「相続放棄」など。放棄していない人に「相続放棄」とだけ書かない。否定・未確認・検討中・撤回は灰色にしない。
- `birth`/`death` は日付だけ書く。死亡の事実だけなら `死亡`。生死不明なら `要確認`。生存確認済みの `death` は空。
- `addr`/`honseki` は資料にあるとき書く。誰か1人でもあれば図の下に補足表が出る。

### 架空の記載例

役割名だけで書く。`p1` 被相続人、`p2` 配偶者（相続人）、`p3` 長男（`of: ["p1","p2"]`、相続人）、`p4` 兄（先に死亡）、`p5` 甥（`of: "p4"`、代襲相続人）、`p6`/`p7` 父母。婚姻は `p1`-`p2`（注記「昭和48年婚姻」）と `p6`-`p7`。第1順位の子がいるので兄は相続人にならない。放棄者は `kind` を `ren` にし、その子を代襲相続人にしない。

## 手順

1. 相続開始日を確定する。不明なら「要確認」。
2. 戸籍から関係者を拾い、生存・死亡、婚姻・離婚・内縁、養子、放棄を JSON にする。
3. 生成前の仕上げ確認のあと `create_html` を `template_note_id` と `data` で呼ぶ。
4. `output_file` で読む。全文が返ればソースを確認し、埋め込み JSON だけが返ればその JSON を照合する。誤りは `edit_html` の `data` で直す。
5. ファイル名と残った要確認を回答に書く。

## 仕上げ確認

生成前:
- [ ] 資料と氏名・続柄・日付が一致し、相続開始時の順位で漏れがない
- [ ] id が一意で、`decedent`・`of`・`marriages` が persons と一致している
- [ ] 代襲と数次相続、放棄者の子、兄弟姉妹の代襲範囲を取り違えていない
- [ ] 配偶者・離婚・養子・放棄が資料どおりで、不明は「要確認」
- [ ] 利用者の個人名を書いていない

生成後:
- [ ] `output_file` で読み直した。全文または埋め込み JSON が渡した data と一致する
- [ ] 重複 id、参照切れ、親子の循環がない
- [ ] 警告（被相続人の死亡日なし、代襲の前提となる親の死亡日なし、孤立した人）があれば資料に戻った
- [ ] 直した点は `edit_html` の `data` で直し、再度 `output_file` で確認した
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
  body { font-family: "Yu Mincho","游明朝",serif; }
  #err, #warn, #scaleNote { display: none; margin: 8px 12px; padding: 8px 12px; font-family: "Yu Gothic","游ゴシック",sans-serif; font-size: 12px; }
  #err { border: 2px solid #a00; color: #a00; }
  #warn { border: 1px solid #a67c00; background: #fff8e1; color: #5c4300; }
  #scaleNote { border: 1px solid #666; background: #f4f4f4; }
  #page { width: 277mm; min-height: 190mm; margin: 0 auto; box-sizing: border-box; padding: 4px 6px 10px; }
  h1 { font-size: 18px; margin: 0 0 4px; text-align: center; letter-spacing: 0.2em; }
  .meta, #legend { font-size: 11px; }
  .meta { display: flex; justify-content: space-between; gap: 12px; padding: 0 8px 4px; }
  #legend { padding: 2px 8px 8px; font-family: "Yu Gothic","游ゴシック",sans-serif; }
  #stageWrap { position: relative; overflow: hidden; }
  #stage { position: relative; transform-origin: top left; }
  svg.lines { position: absolute; left: 0; top: 0; overflow: visible; pointer-events: none; }
  .person { position: absolute; box-sizing: border-box; width: 132px; min-height: 72px; padding: 4px 6px; border: 1px solid #222; background: #fff; font-size: 11px; line-height: 1.35; overflow-wrap: anywhere; }
  .person.dec { border: 3px solid #111; }
  .person.ren { background: #e6e6e6; color: #444; border-color: #888; }
  .person .nm { font-weight: 700; font-size: 13px; }
  #extra { margin: 10px 8px 0; }
  table.addr { width: 100%; border-collapse: collapse; font-size: 11px; font-family: "Yu Gothic","游ゴシック",sans-serif; }
  table.addr th, table.addr td { border: 1px solid #333; padding: 3px 6px; text-align: left; }
  table.addr th { background: #eee; }
  @media print {
    html, body, #page, .person, .person.ren, #warn, table.addr th { print-color-adjust: exact; -webkit-print-color-adjust: exact; }
    #page { width: 277mm; margin: 0; }
  }
</style>
</head>
<body>
<div id="err"></div>
<div id="warn"></div>
<div id="scaleNote"></div>
<div id="page">
  <h1 id="ttl">相続関係図</h1>
  <div class="meta"><span id="left"></span><span id="right"></span></div>
  <div id="legend">被相続人（太枠）　相続放棄（灰色）　婚姻（二重線）　内縁など（点線）</div>
  <div id="stageWrap"><div id="stage"><svg class="lines" id="svg"></svg></div></div>
  <div id="extra"></div>
</div>
<script>
(function(){
var D = /*ARGOS_DATA*/;
function fail(m){var e=document.getElementById('err');e.style.display='block';e.textContent=m;document.getElementById('page').style.display='none';}
function txt(v){return v==null?'':String(v);}
function parentsOf(p){if(!p||p.of==null||p.of==='')return [];return Array.isArray(p.of)?p.of:[p.of];}
function isRenounced(p){
if(!p)return false; if(p.kind==='ren')return true;
var r=txt(p.role)+' '+txt(p.note);
if(!/放棄/.test(r))return false;
if(/ない|無い|なし|なかった|せず|しない|撤回|検討|未確認|要確認|ではない|でない|しておりません/.test(r))return false;
return /相続放棄|放棄した|放棄済|放棄済み/.test(r);
}
function lifeText(pre,val){
var s=txt(val).replace(/^\s+|\s+$/g,''); if(!s)return '';
if(s==='要確認'||s==='不明'||s==='不詳')return s;
if(/要確認/.test(s)&&!/[0-9０-９]/.test(s))return s;
if(pre==='没'&&/死亡|没|死去/.test(s)&&!/[0-9０-９]/.test(s))return s;
if(s.indexOf(pre)===0)return s;
return pre+' '+s;
}
function markedHeir(p){
var s=txt(p&&p.role)+' '+txt(p&&p.kind)+' '+txt(p&&p.note);
if(/代襲相続人/.test(s))return true;
var t=s.replace(/被相続人/g,'');
if(/相続人ではない|相続人でない|非相続人|相続人なし/.test(t))return false;
return /相続人/.test(t);
}
if(!D||typeof D!=='object')return fail('データがありません。persons を含む JSON を渡してください。');
if(!Array.isArray(D.persons)||!D.persons.length)return fail('persons がありません。');
var persons=D.persons,byId={},dup=[],i;
for(i=0;i<persons.length;i++){
var p=persons[i];
if(!p||!p.id||!p.name)return fail('persons の各要素に id と name が必要です。');
if(byId[p.id])dup.push(p.id); byId[p.id]=p;
}
if(dup.length)return fail('persons の id が重複しています（'+dup.join('、')+'）。');
var marriages=Array.isArray(D.marriages)?D.marriages:[];
if(!D.decedent)return fail('decedent（被相続人の id）がありません。');
var decedent=D.decedent;
if(!byId[decedent])return fail('decedent（被相続人の id）が persons にありません。');
var bad=[];
persons.forEach(function(person){
parentsOf(person).forEach(function(pid){
if(!pid||!byId[pid])bad.push(person.id+'.of→'+pid);
if(pid===person.id)bad.push(person.id+' が自分自身を親にしています');
});
});
marriages.forEach(function(m,mi){if(!m||!byId[m.a]||!byId[m.b])bad.push('marriages['+mi+']');});
if(bad.length)return fail('存在しない id を参照しています（'+bad.join('、')+'）。');
var childrenOf={};
persons.forEach(function(person){parentsOf(person).forEach(function(pid){(childrenOf[pid]||(childrenOf[pid]=[])).push(person.id);});});
var cycle=false,walk={};
function dfs(id){if(walk[id]===1){cycle=true;return;} if(walk[id]===2)return; walk[id]=1;(childrenOf[id]||[]).forEach(dfs);walk[id]=2;}
persons.forEach(function(person){dfs(person.id);});
if(cycle)return fail('親子関係が循環しています。of の参照を確認してください。');
var adj={};
function link(a,b){if(!a||!b||a===b)return;(adj[a]||(adj[a]=[])).push(b);(adj[b]||(adj[b]=[])).push(a);}
marriages.forEach(function(m){if(m)link(m.a,m.b);});
persons.forEach(function(person){parentsOf(person).forEach(function(pid){link(person.id,pid);});});
function componentOf(start){
var seen={},stack=[start]; seen[start]=true;
while(stack.length){var id=stack.pop();(adj[id]||[]).forEach(function(n){if(!seen[n]){seen[n]=true;stack.push(n);}});}
return seen;
}
var isolated=persons.filter(function(person){return !componentOf(decedent)[person.id];}).map(function(person){return person.id;});
var warnings=[];
if(!txt(byId[decedent].death).replace(/^\s+|\s+$/g,''))warnings.push('被相続人に死亡日（death）がありません。相続開始時の確認に必要です。');
persons.forEach(function(person){
if(!markedHeir(person))return;
var ps=parentsOf(person);
if(ps.indexOf(decedent)>=0)return;
ps.forEach(function(pid){
var par=byId[pid];
if(par&&!txt(par.death).replace(/^\s+|\s+$/g,''))warnings.push(person.name+' が相続人または代襲相続人ですが、親（'+par.name+'）に死亡の記載がありません。代襲相続の前提を確認してください。');
});
});
if(isolated.length)warnings.push('被相続人と婚姻・親子でつながっていない人がいます（'+isolated.join('、')+'）。');
if(warnings.length){var w=document.getElementById('warn');w.style.display='block';w.textContent='確認事項: '+warnings.join(' ');}

var inputIndex={};
persons.forEach(function(person,idx){inputIndex[person.id]=idx;});
function assignGen(ids,root){
var gen={},set={}; ids.forEach(function(id){set[id]=true;}); gen[root]=0;
var ch=true,g=0;
while(ch&&g++<80){
ch=false;
marriages.forEach(function(m){
if(!m||!set[m.a]||!set[m.b])return;
if(gen[m.a]!=null&&gen[m.b]==null){gen[m.b]=gen[m.a];ch=true;}
if(gen[m.b]!=null&&gen[m.a]==null){gen[m.a]=gen[m.b];ch=true;}
});
ids.forEach(function(id){
var ps=parentsOf(byId[id]).filter(function(pid){return set[pid];});
if(gen[id]==null&&ps.length){
var gg=null; ps.forEach(function(pid){if(gen[pid]!=null)gg=gg==null?gen[pid]+1:Math.max(gg,gen[pid]+1);});
if(gg!=null){gen[id]=gg;ch=true;}
}
if(gen[id]!=null)ps.forEach(function(pid){if(gen[pid]==null){gen[pid]=gen[id]-1;ch=true;}});
});
}
ids.forEach(function(id){if(gen[id]==null)gen[id]=0;});
return gen;
}
var components=[],claimed={};
function addComp(start,main){
var set=componentOf(start);
var ids=persons.filter(function(person){return set[person.id];}).map(function(person){return person.id;});
ids.forEach(function(id){claimed[id]=true;});
var roots=ids.filter(function(id){return !parentsOf(byId[id]).some(function(pid){return set[pid];});}).sort(function(a,b){return inputIndex[a]-inputIndex[b];});
components.push({ids:ids,gen:assignGen(ids,main?decedent:(roots[0]||ids[0]))});
}
addComp(decedent,true);
persons.forEach(function(person){if(!claimed[person.id])addComp(person.id,false);});
var gen={},compOf={};
components.forEach(function(c,ci){c.ids.forEach(function(id){gen[id]=c.gen[id];compOf[id]=ci;});});

var vertical=D.layout==='vertical';
var BOX=132,GX=36,GY=28,LANE=16,OX=16,OY=8;
function spousesIn(id,set){
var out=[];
marriages.forEach(function(m){
if(!m)return;
if(m.a===id&&set[m.b]&&out.indexOf(m.b)<0)out.push(m.b);
if(m.b===id&&set[m.a]&&out.indexOf(m.a)<0)out.push(m.a);
});
return out.sort(function(a,b){return inputIndex[a]-inputIndex[b];});
}
function orderGen(ids,g,orderIndex){
var set={},used={},clusters=[];
ids.forEach(function(id){if(gen[id]===g)set[id]=true;});
persons.forEach(function(person){
if(!set[person.id]||used[person.id])return;
var sp=spousesIn(person.id,set),cluster;
if(sp.length>=2)cluster=[sp[0],person.id].concat(sp.slice(1));
else if(sp.length===1){
cluster=inputIndex[person.id]<=inputIndex[sp[0]]?[person.id,sp[0]]:[sp[0],person.id];
var hs=spousesIn(sp[0],set); if(hs.length>=2)cluster=[hs[0],sp[0]].concat(hs.slice(1));
} else cluster=[person.id];
var uniq=[]; cluster.forEach(function(id){if(!used[id]&&set[id]){used[id]=true;uniq.push(id);}});
if(uniq.length)clusters.push(uniq);
});
function anchor(cl){
var best=Infinity;
cl.forEach(function(id){
parentsOf(byId[id]).forEach(function(pid){if(orderIndex[pid]!=null)best=Math.min(best,orderIndex[pid]);});
if(best===Infinity)best=Math.min(best,inputIndex[id]);
});
return best;
}
clusters.sort(function(a,b){return anchor(a)-anchor(b)||inputIndex[a[0]]-inputIndex[b[0]];});
var ordered=[]; clusters.forEach(function(c){c.forEach(function(id){ordered.push(id);});});
return ordered;
}
var stage=document.getElementById('stage'),svg=document.getElementById('svg'),boxes={};
persons.forEach(function(person){
var div=document.createElement('div');
var kind=person.id===decedent||person.kind==='dec'?'dec':(isRenounced(person)?'ren':'');
div.className='person'+(kind?' '+kind:'');
div.setAttribute('data-pid',person.id);
var nm=document.createElement('div'); nm.className='nm'; nm.textContent=person.name; div.appendChild(nm);
[person.rel,lifeText('生',person.birth),lifeText('没',person.death),person.role,person.note].forEach(function(val){
if(!val)return; var s=document.createElement('div'); s.textContent=val; div.appendChild(s);
});
stage.appendChild(div); boxes[person.id]=div;
});
var size={};
persons.forEach(function(person){
var el=boxes[person.id],w=el.offsetWidth||BOX,h=el.offsetHeight||Math.max(72,el.scrollHeight||0);
size[person.id]={w:w,h:h<72?72:h};
});
var pos={},cursor=0,orderIndex={};
components.forEach(function(c){
var km={}; c.ids.forEach(function(id){km[c.gen[id]]=true;});
var keys=Object.keys(km).map(Number).sort(function(a,b){return a-b;});
var local={};
keys.forEach(function(g){var ordered=orderGen(c.ids,g,local); ordered.forEach(function(id,idx){local[id]=idx;orderIndex[id]=idx;}); c['o'+g]=ordered;});
var fam=0; c.ids.forEach(function(id){if((childrenOf[id]||[]).some(function(ch){return c.gen[ch]===c.gen[id]+1;}))fam++;});
var pad=Math.max(48,28+fam*LANE), y0=OY+cursor;
keys.forEach(function(g,gi){
var ordered=c['o'+g];
if(vertical){
var y=y0,k,prev;
for(k=0;k<gi;k++){prev=72;c['o'+keys[k]].forEach(function(id){prev=Math.max(prev,size[id].h);}); y+=prev+GY+pad;}
var x=OX; ordered.forEach(function(id){pos[id]={x:x,y:y,w:size[id].w,h:size[id].h}; x+=size[id].w+GX;});
} else {
var x2=OX,k2,pw;
for(k2=0;k2<gi;k2++){pw=BOX;c['o'+keys[k2]].forEach(function(id){pw=Math.max(pw,size[id].w);}); x2+=pw+GX+pad;}
var y2=y0; ordered.forEach(function(id){pos[id]={x:x2,y:y2,w:size[id].w,h:size[id].h}; y2+=size[id].h+GY;});
}
});
function clustersOf(ordered){
var set={}; ordered.forEach(function(id){set[id]=true;});
var cls=[],n=0;
while(n<ordered.length){
var cl=[ordered[n++]];
while(n<ordered.length&&cl.some(function(id){return spousesIn(id,set).indexOf(ordered[n])>=0;}))cl.push(ordered[n++]);
cls.push(cl);
}
return cls;
}
keys.forEach(function(g){
if(!c['o'+(g+1)])return;
var cls=clustersOf(c['o'+(g+1)]);
cls.forEach(function(cl){
var ps=[];
cl.forEach(function(id){parentsOf(byId[id]).forEach(function(pid){if(c.ids.indexOf(pid)>=0&&ps.indexOf(pid)<0)ps.push(pid);});});
if(!ps.length)return;
if(vertical){
var pmin=Math.min.apply(null,ps.map(function(pid){return pos[pid].x;}));
var pmax=Math.max.apply(null,ps.map(function(pid){return pos[pid].x+pos[pid].w;}));
var cmin=Math.min.apply(null,cl.map(function(id){return pos[id].x;}));
var cmax=Math.max.apply(null,cl.map(function(id){return pos[id].x+pos[id].w;}));
var dx=((pmin+pmax)/2)-((cmin+cmax)/2); cl.forEach(function(id){pos[id].x+=dx;});
} else {
var pminY=Math.min.apply(null,ps.map(function(pid){return pos[pid].y;}));
var pmaxY=Math.max.apply(null,ps.map(function(pid){return pos[pid].y+pos[pid].h;}));
var cminY=Math.min.apply(null,cl.map(function(id){return pos[id].y;}));
var cmaxY=Math.max.apply(null,cl.map(function(id){return pos[id].y+pos[id].h;}));
var dy=((pminY+pmaxY)/2)-((cminY+cmaxY)/2); cl.forEach(function(id){pos[id].y+=dy;});
}
});
var n;
for(n=1;n<cls.length;n++){
var prev=cls[n-1],cur=cls[n];
if(vertical){
var prevMax=Math.max.apply(null,prev.map(function(id){return pos[id].x+pos[id].w;}));
var curMin=Math.min.apply(null,cur.map(function(id){return pos[id].x;}));
if(curMin<prevMax+GX)cur.forEach(function(id){pos[id].x+=prevMax+GX-curMin;});
} else {
var prevMaxY=Math.max.apply(null,prev.map(function(id){return pos[id].y+pos[id].h;}));
var curMinY=Math.min.apply(null,cur.map(function(id){return pos[id].y;}));
if(curMinY<prevMaxY+GY)cur.forEach(function(id){pos[id].y+=prevMaxY+GY-curMinY;});
}
}
});
var minY=Infinity,maxY=0;
c.ids.forEach(function(id){minY=Math.min(minY,pos[id].y); maxY=Math.max(maxY,pos[id].y+pos[id].h);});
if(minY<y0){var down=y0-minY; c.ids.forEach(function(id){pos[id].y+=down;}); maxY+=down;}
cursor=maxY+56;
});
persons.forEach(function(person){
var r=pos[person.id]; r.cx=r.x+r.w/2; r.cy=r.y+r.h/2;
boxes[person.id].style.left=r.x+'px'; boxes[person.id].style.top=r.y+'px';
});
function line(x1,y1,x2,y2,opt){
var el=document.createElementNS('http://www.w3.org/2000/svg','line');
el.setAttribute('x1',x1);el.setAttribute('y1',y1);el.setAttribute('x2',x2);el.setAttribute('y2',y2);
el.setAttribute('stroke','#222'); el.setAttribute('stroke-width','1.4');
if(opt&&opt.dash)el.setAttribute('stroke-dasharray','5 4');
if(opt&&opt.m)el.setAttribute('data-marriage',opt.m);
if(opt&&opt.f)el.setAttribute('data-family',opt.f);
svg.appendChild(el);
}
function label(x,y,text,anchor){
if(!text)return;
var el=document.createElementNS('http://www.w3.org/2000/svg','text');
el.setAttribute('x',x);el.setAttribute('y',y);el.setAttribute('font-size','10');el.setAttribute('fill','#333');
el.setAttribute('text-anchor',anchor||'middle'); el.setAttribute('data-mnote','1');
el.textContent=text; svg.appendChild(el);
}
function adjacent(a,b){
var A=pos[a],B=pos[b];
if(vertical){
var L=A.x<=B.x?a:b,R=L===a?b:a;
var between=persons.some(function(person){if(person.id===a||person.id===b)return false; var P=pos[person.id]; return Math.abs(P.y-A.y)<12&&P.x>pos[L].x&&P.x<pos[R].x;});
var gap=pos[R].x-(pos[L].x+pos[L].w);
return !between&&gap>=0&&gap<=GX+8;
}
var T=A.y<=B.y?a:b,Bo=T===a?b:a;
var bv=persons.some(function(person){if(person.id===a||person.id===b)return false; var P=pos[person.id]; return Math.abs(P.x-A.x)<12&&P.y>pos[T].y&&P.y<pos[Bo].y;});
var gv=pos[Bo].y-(pos[T].y+pos[T].h);
return !bv&&gv>=0&&gv<=GY+8;
}
var marriageMid={};
marriages.forEach(function(m){
if(!m||!pos[m.a]||!pos[m.b])return;
var A=pos[m.a],B=pos[m.b],dash=!!m.single,mid,id=m.id||(m.a+'-'+m.b);
if(adjacent(m.a,m.b)){
if(vertical){
var left=A.x<=B.x?A:B,right=A.x<=B.x?B:A,y=(left.cy+right.cy)/2;
line(left.x+left.w,y,right.x,y,{dash:dash,m:id}); if(!dash)line(left.x+left.w,y+3,right.x,y+3,{m:id});
mid={x:(left.x+left.w+right.x)/2,y:y}; if(m.note)label(mid.x,y-8,txt(m.note));
} else {
var top=A.y<=B.y?A:B,bot=A.y<=B.y?B:A,x=(top.cx+bot.cx)/2;
line(x,top.y+top.h,x,bot.y,{dash:dash,m:id}); if(!dash)line(x+3,top.y+top.h,x+3,bot.y,{m:id});
mid={x:x,y:(top.y+top.h+bot.y)/2}; if(m.note)label(x-8,mid.y-8,txt(m.note),'end');
}
} else if(vertical){
var yL=Math.max(A.y+A.h,B.y+B.h)+10;
line(A.cx,A.y+A.h,A.cx,yL,{dash:dash,m:id}); line(B.cx,B.y+B.h,B.cx,yL,{dash:dash,m:id}); line(A.cx,yL,B.cx,yL,{dash:dash,m:id});
if(!dash)line(A.cx,yL+3,B.cx,yL+3,{m:id});
mid={x:(A.cx+B.cx)/2,y:yL}; if(m.note)label(mid.x,yL-6,txt(m.note));
} else {
var xL=Math.max(A.x+A.w,B.x+B.w)+10;
line(A.x+A.w,A.cy,xL,A.cy,{dash:dash,m:id}); line(B.x+B.w,B.cy,xL,B.cy,{dash:dash,m:id}); line(xL,A.cy,xL,B.cy,{dash:dash,m:id});
if(!dash)line(xL+3,A.cy,xL+3,B.cy,{m:id});
mid={x:xL,y:(A.cy+B.cy)/2}; if(m.note)label(xL+8,mid.y-8,txt(m.note),'start');
}
marriageMid[[m.a,m.b].slice().sort().join('|')]=mid;
});
function marriageBetween(ids){return ids.length<2?null:(marriageMid[ids.slice().sort().join('|')]||null);}
function hitsBox(x1,y1,x2,y2,skip){
return persons.some(function(person){
if(skip[person.id])return false;
var P=pos[person.id];
if(Math.abs(y1-y2)<0.5)return y1>P.y+1&&y1<P.y+P.h-1&&Math.max(x1,x2)>P.x+1&&Math.min(x1,x2)<P.x+P.w-1;
if(Math.abs(x1-x2)<0.5)return x1>P.x+1&&x1<P.x+P.w-1&&Math.max(y1,y2)>P.y+1&&Math.min(y1,y2)<P.y+P.h-1;
return false;
});
}
function join(x1,y1,x2,y2,key,skip){
if(!hitsBox(x1,y1,x2,y2,skip)){line(x1,y1,x2,y2,{f:key});return;}
var laneY=0, laneX=0;
persons.forEach(function(person){laneY=Math.max(laneY, pos[person.id].y+pos[person.id].h); laneX=Math.max(laneX, pos[person.id].x+pos[person.id].w);});
laneY+=16; laneX+=16;
if(vertical){line(x1,y1,x1,laneY,{f:key});line(x1,laneY,x2,laneY,{f:key});line(x2,laneY,x2,y2,{f:key});}
else {line(x1,y1,x1,laneY,{f:key});line(x1,laneY,x2,laneY,{f:key});line(x2,laneY,x2,y2,{f:key});}
}
var lanes={};
function laneOf(ci,gk,key){
var sk=ci+':'+gk,slot=lanes[sk]||(lanes[sk]={n:0,map:{}});
if(slot.map[key]==null)slot.map[key]=slot.n++;
return slot.map[key];
}
var groups={};
persons.forEach(function(person){
var ps=parentsOf(person).filter(function(pid){return pos[pid];});
if(!ps.length)return;
var key=ps.slice().sort().join('|');
(groups[key]||(groups[key]={parents:ps.slice().sort(),children:[]})).children.push(person.id);
});
Object.keys(groups).forEach(function(key){
var gr=groups[key],ci=compOf[gr.parents[0]]||0,lane=laneOf(ci,String(gen[gr.parents[0]]),key);
var married=gr.parents.length===2?marriageBetween(gr.parents):null;
gr.children.sort(function(a,b){return (orderIndex[a]||0)-(orderIndex[b]||0);});
if(vertical){
var pb=Math.max.apply(null,gr.parents.map(function(pid){return pos[pid].y+pos[pid].h;}));
var bus=pb+14+lane*LANE, origins=married?[married]:gr.parents.map(function(pid){return {x:pos[pid].cx,y:pos[pid].y+pos[pid].h};});
var skipV={}; gr.children.forEach(function(id){skipV[id]=true;});
origins.forEach(function(o){if(o.y<pb)join(o.x,o.y,o.x,pb,key,skipV); join(o.x,Math.max(o.y,pb),o.x,bus,key,skipV);});
var minC=origins[0].x,maxC=origins[0].x;
gr.children.forEach(function(cid){minC=Math.min(minC,pos[cid].cx);maxC=Math.max(maxC,pos[cid].cx);});
origins.forEach(function(o){minC=Math.min(minC,o.x);maxC=Math.max(maxC,o.x);});
line(minC,bus,maxC,bus,{f:key});
gr.children.forEach(function(cid){line(pos[cid].cx,bus,pos[cid].cx,pos[cid].y,{f:key});});
} else {
var pr=Math.max.apply(null,gr.parents.map(function(pid){return pos[pid].x+pos[pid].w;}));
var busX=pr+14+lane*LANE;
if(married&&married.x>busX)busX=married.x+14+lane*LANE;
var oh=married?[married]:gr.parents.map(function(pid){return {x:pos[pid].x+pos[pid].w,y:pos[pid].cy};});
var skip={}; gr.children.forEach(function(id){skip[id]=true;});
oh.forEach(function(o){
var fx=o.x;
if(fx<pr&&!(married&&Math.abs(o.x-married.x)<1)){join(fx,o.y,pr,o.y,key,skip); fx=pr;}
join(fx,o.y,busX,o.y,key,skip);
});
var minY=oh[0].y,maxY=oh[0].y;
gr.children.forEach(function(cid){minY=Math.min(minY,pos[cid].cy);maxY=Math.max(maxY,pos[cid].cy);});
oh.forEach(function(o){minY=Math.min(minY,o.y);maxY=Math.max(maxY,o.y);});
line(busX,minY,busX,maxY,{f:key});
gr.children.forEach(function(cid){line(busX,pos[cid].cy,pos[cid].x,pos[cid].cy,{f:key});});
}
});
var maxX=0,maxY=0;
persons.forEach(function(person){maxX=Math.max(maxX,pos[person.id].x+pos[person.id].w); maxY=Math.max(maxY,pos[person.id].y+pos[person.id].h);});
svg.setAttribute('width',maxX+40); svg.setAttribute('height',maxY+40);
stage.style.width=(maxX+40)+'px'; stage.style.height=(maxY+40)+'px';
if(persons.some(function(person){return txt(person.addr)||txt(person.honseki);})){
var extra=document.getElementById('extra');
var h2=document.createElement('h2'); h2.textContent='住所・本籍'; extra.appendChild(h2);
var table=document.createElement('table'); table.className='addr';
table.innerHTML='<thead><tr><th>氏名</th><th>続柄</th><th>住所</th><th>本籍</th></tr></thead>';
var tb=document.createElement('tbody');
persons.forEach(function(person){
if(!txt(person.addr)&&!txt(person.honseki))return;
var tr=document.createElement('tr');
[person.name,person.rel||'',person.addr||'',person.honseki||''].forEach(function(val){var td=document.createElement('td'); td.textContent=txt(val); tr.appendChild(td);});
tb.appendChild(tr);
});
table.appendChild(tb); extra.appendChild(table);
}
document.getElementById('ttl').textContent=D.title||'相続関係図';
document.getElementById('left').textContent=D.date?'作成日 '+D.date:'';
document.getElementById('right').textContent=D.author?'作成者 '+D.author:'作成者 利用者';
var laidW=maxX+40,laidH=maxY+40,A4W=277*96/25.4,A4H=190*96/25.4;
function fit(){
var extraH=document.getElementById('extra').offsetHeight||0;
var pw=A4W-20, ph=Math.max(80,A4H-86-extraH-12);
var s=Math.min(1,pw/Math.max(laidW,1),ph/Math.max(laidH,1));
if(!isFinite(s)||s<=0)s=1;
stage.style.transform='scale('+s+')';
var wrap=document.getElementById('stageWrap');
wrap.style.width=(laidW*s)+'px'; wrap.style.height=(laidH*s)+'px';
wrap.setAttribute('data-scale',String(s));
var note=document.getElementById('scaleNote');
if(s<0.5){note.style.display='block'; note.textContent='人数が多いため図を縮小しています。印刷時は細部が読みにくいことがあります。';}
else note.style.display='none';
}
fit();
window.addEventListener('resize',fit);
window.addEventListener('beforeprint',fit);
window.addEventListener('afterprint',fit);
})();</script>
</body>
</html>
```
