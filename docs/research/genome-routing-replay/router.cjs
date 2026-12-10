const fs = require('node:fs');
const {performance} = require('node:perf_hooks');
const history = fs.readFileSync('history-input.txt','utf8').split(/^@@/m).slice(1).reverse();
const examples = [], seen = new Set();
for (const block of history) {
  const [first,...paths] = block.trim().split(/\r?\n/);
  const title = first.slice(41).replace(/\s*\(#\d+\)$/,'').toLowerCase().trim();
  const owners = new Set(paths.map(p=>/^core\/([^/]+)\/src\//.exec(p)?.[1]).filter(Boolean));
  if(owners.size !== 1 || seen.has(title) || title.length < 12) continue;
  seen.add(title); examples.push({title,label:[...owners][0],sha:first.slice(0,40)});
}
const a=Math.floor(examples.length*.65), b=Math.floor(examples.length*.8);
const train=examples.slice(0,a), validation=examples.slice(a,b), test=examples.slice(b);
const words=s=>[...new Set(s.match(/[a-z][a-z0-9]+/g)||[])];
const df=new Map(), labels=new Map();
for(const {title,label} of train) {
  labels.set(label,(labels.get(label)||0)+1);
  for(const w of words(title)) df.set(w,(df.get(w)||0)+1);
}
function vector(s) {
  const pairs=words(s).filter(w=>df.has(w)).map(w=>[w,1+Math.log((1+a)/(1+df.get(w)))]);
  const norm=Math.hypot(...pairs.map(p=>p[1]))||1;
  return new Map(pairs.map(([w,v])=>[w,v/norm]));
}
const centers=new Map();
for(const {title,label} of train){
  if(!centers.has(label)) centers.set(label,new Map());
  const c=centers.get(label);
  for(const [w,v] of vector(title)) c.set(w,(c.get(w)||0)+v);
}
for(const c of centers.values()){
  const norm=Math.hypot(...c.values());
  for(const [w,v] of c)c.set(w,v/norm);
}
function rank(s){
  const x=vector(s), scores=[];
  for(const [label,c] of centers){
    let score=0; for(const [w,v] of x)score+=v*(c.get(w)||0);
    scores.push({label,score});
  }
  scores.sort((a,b)=>b.score-a.score);
  return {label:scores[0].label,margin:scores[0].score-scores[1].score};
}
const outcomes=rows=>rows.map(r=>{const p=rank(r.title);return {...p,correct:p.label===r.label};});
const val=outcomes(validation);
const accepted=(rows,t)=>rows.filter(p=>p.margin>=t);
const right=rows=>rows.filter(p=>p.correct).length;
const candidates=[...new Set(val.map(p=>p.margin))].sort((a,b)=>a-b);
const threshold=candidates.find(t=>{const k=accepted(val,t);return k.length>=10 && right(k)/k.length>=.8;})??Infinity;
const start=performance.now(), result=outcomes(test), elapsed=performance.now()-start;
const sel=accepted(result,threshold), vs=accepted(val,threshold);
const majority=[...labels].sort((a,b)=>b[1]-a[1])[0][0];
fs.writeFileSync('examples.json',JSON.stringify(examples));
const summary={n:examples.length,train:a,validation:b-a,test:test.length,labels:labels.size,majority,majorityCorrect:test.filter(r=>r.label===majority).length,top1Correct:right(result),threshold,validationAccepted:vs.length,validationCorrect:right(vs),testAccepted:sel.length,testAcceptedCorrect:right(sel),elapsedMs:elapsed,centroidEntries:[...centers.values()].reduce((s,c)=>s+c.size,0)};
console.log(JSON.stringify(summary,null,2));
