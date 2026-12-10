'use strict';
const fs=require('node:fs'), crypto=require('node:crypto'), readline=require('node:readline');
const {performance}=require('node:perf_hooks');
const stop=new Set('the to and for this that from with when into each then are was its one per can use via not but only you she her his our new old fix fixes test tests pub let self mut impl fn std str usize bool crate super vec true false some none err result string format return derive async await mod else match where move type'.split(' '));
function terms(s){
  return [...new Set(s.replace(/([a-z])([A-Z])/g,'$1 $2').toLowerCase().match(/[a-z]{2,}/g)||[])].filter(w=>!stop.has(w));
}
function hash(s){return crypto.createHash('sha256').update(s).digest('hex');}
async function extract(){
 const rows=[],seenTitles=new Set(),seenDocs=new Set();let task,files,counts;
 function finish(){
  if(!task||files.length!==1)return;
  const q=terms(task.title), doc=[...counts].sort((a,b)=>b[1]-a[1]).slice(0,96).map(x=>x[0]);
  const titleKey=q.join(' '),docKey=hash([...doc].sort().join(' '));
  if(q.length<3||doc.length<6||seenDocs.has(docKey)||seenTitles.has(titleKey))return;
  seenTitles.add(titleKey);seenDocs.add(docKey);
  const file=files[0], bucket=parseInt(hash(file).slice(0,8),16)%10;
  rows.push({...task,q,doc,file,bucket});
 }
 const lines=readline.createInterface({input:fs.createReadStream('rust-changes.diff'),crlfDelay:Infinity});
 for await(const line of lines){
  if(line.startsWith('@@COMMIT ')){
   finish();task={sha:line.slice(9,49),title:line.slice(50).replace(/\(#\d+\)/g,'')};files=[];counts=new Map();continue;
  }
  if(line.startsWith('diff --git ')){files.push(line.split(' b/').pop());continue;}
  if(files?.length!==1||!line.startsWith('+')||line.startsWith('+++'))continue;
  const code=line.slice(1).replace(/"(?:\\.|[^"\\])*"/g,' ').replace(/\/\/.*$/,'').trim();
  if(!code||/^(?:\/\*|\*|#)/.test(code))continue;
  for(const w of terms(code))counts.set(w,1+(counts.get(w)||0));
 }
 finish();return rows;
}
function train(rows, shuffled){
 // Learn which identifiers help predict each title word (IBM Model 1, bag of unique terms).
 const table=new Map();
 const pairs=rows.map((r,j)=>({q:shuffled?rows[(j+Math.floor(rows.length/2))%rows.length].q:r.q,d:r.doc}));
 for(const {q,d} of pairs)for(const word of d){
  if(!table.has(word))table.set(word,new Map());const t=table.get(word);
  for(const v of q)t.set(v,1);
 }
 for(const t of table.values())for(const w of t.keys())t.set(w,1/t.size);
 for(let epoch=0;epoch<5;epoch++){
  const next=new Map();
  for(const {q,d} of pairs)for(const v of q){
   let z=0;for(const word of d)z+=table.get(word).get(v);
   for(const word of d){
    if(!next.has(word))next.set(word,new Map());const t=next.get(word);
    t.set(v,(t.get(v)||0)+table.get(word).get(v)/z);
   }
  }
  for(const [word,t] of next){const sum=[...t.values()].reduce((a,b)=>a+b,0);for(const [v,x] of t)t.set(v,x/sum);table.set(word,t);}
 }
 return table;
}
function scores(rows,table,masked){
 const docs=rows.map(r=>r.doc.filter(w=>!masked||!r.q.includes(w)));
 const idf=new Map();
 for(const d of docs)for(const w of d)idf.set(w,(idf.get(w)||0)+1);
 const mean=docs.reduce((s,d)=>s+d.length,0)/docs.length;
 return rows.map(r=>{
  const raw=docs.map((d,j)=>{
   let lex=0, learned=0;
   for(const w of r.q){
    if(d.includes(w))lex+=Math.log(1+(docs.length-(idf.get(w)||0)+.5)/((idf.get(w)||0)+.5))*2.2/(1+1.2*(.25+.75*d.length/mean));
    let best=0;for(const x of d)best=Math.max(best,table.get(x)?.get(w)||0);
    learned+=best;
   }
   return {j,lex,learned};
  });
  const a=Math.max(1e-9,...raw.map(x=>x.lex)),b=Math.max(1e-9,...raw.map(x=>x.learned));
  return raw.map(x=>[x.lex/a,x.learned/b]);
 });
}
function evalAt(S,rows,weight){
 let hit=0,hit5=0,mrr=0;const trials=[];
 for(let i=0;i<S.length;i++){
  const pred=S[i].map(([a,b],j)=>({s:(1-weight)*a+weight*b,j})).sort((a,b)=>b.s-a.s||rows[a.j].sha.localeCompare(rows[b.j].sha));
  const rank=1+pred.findIndex(x=>x.j===i);
  hit+=rank===1;hit5+=rank<=5;mrr+=1/rank;trials.push({sha:rows[i].sha,file:rows[i].file,rank});
 }
 return {hit,hit5,mrr:mrr/S.length,trials};
}
module.exports={extract,train,scores};
if(require.main===module)(async()=>{
 const rows=await extract(),tr=rows.filter(r=>r.bucket<7),va=rows.filter(r=>r.bucket===7),te=rows.filter(r=>r.bucket>=8);
 const fit=train(tr,false), shuffle=train(tr,true);
 const report={source:'f425fb6119',counts:[tr.length,va.length,te.length],files:[tr,va,te].map(rs=>new Set(rs.map(r=>r.file)).size),conditions:[]};
 for(const mask of [false,true]){
  const valid=scores(va,fit,mask), weights=[0,.25,.5,.75,1];
  const best=weights.map(w=>({w,s:evalAt(valid,va,w).mrr})).sort((a,b)=>b.s-a.s)[0].w;
  const start=performance.now(),s=scores(te,fit,mask),ms=performance.now()-start, control=scores(te,shuffle,mask);
  const out={mask,weight:best,scoreMsPerQuery:ms/te.length};
  const trials={};
  for(const [name,mat,w] of [['lexical',s,0],['learned',s,1],['selected',s,best],['shuffled',control,best],['shuffledLearned',control,1]]){
   const {trials:ts,...metrics}=evalAt(mat,te,w);trials[name]=ts;out[name]=metrics;
  }
  fs.writeFileSync('cross-view-trials-'+mask+'.json',JSON.stringify(trials));report.conditions.push(out);
 }
 function lexicalIndex(rs){
  const post=new Map(),mean=rs.reduce((s,r)=>s+r.doc.length,0)/rs.length;
  rs.forEach((r,j)=>{for(const w of r.doc){if(!post.has(w))post.set(w,[]);post.get(w).push(j);}});
  return q=>{
   const v=new Float64Array(rs.length);
   for(const w of q){const ids=post.get(w);if(!ids)continue;
    const idf=Math.log(1+(rs.length-ids.length+.5)/(ids.length+.5));
    for(const j of ids)v[j]+=idf*2.2/(1+1.2*(.25+.75*rs[j].doc.length/mean));
   }
   const order=Array.from(v,(s,j)=>({s,j})).sort((a,b)=>b.s-a.s||rs[a.j].sha.localeCompare(rs[b.j].sha));
   return {j:order[0].j,margin:order[0].s?(order[0].s-order[1].s)/order[0].s:0};
  };
 }
 const valIndex=lexicalIndex(va),testIndex=lexicalIndex(te);
 const valid=va.map((r,i)=>({...valIndex(r.q),i})),out=te.map((r,i)=>({...testIndex(r.q),i}));
 const gate=[...new Set(valid.map(v=>v.margin))].sort((a,b)=>a-b).find(t=>{
  const p=valid.filter(v=>v.margin>=t);return p.length>=10&&p.filter(v=>v.i===v.j).length/p.length>=.9;
 });
 const stats=rs=>{const p=rs.filter(v=>v.margin>=gate);return {accepted:p.length,correct:p.filter(v=>v.i===v.j).length};};
 let sum=0;const start=performance.now();for(let k=0;k<100;k++)for(const r of te)sum+=testIndex(r.q).j;
 report.exploratoryGate={threshold:gate??null,validation:stats(valid),test:stats(out),microseconds:(performance.now()-start)*1000/(100*te.length),checksum:sum};
 fs.writeFileSync('lexical-gate-cases.json',JSON.stringify(out.map(v=>({title:te[v.i].title,file:te[v.i].file,predicted:te[v.j].file,sha:te[v.i].sha,...v}))));
 const big=lexicalIndex(rows);
 const expanded=te.map(r=>({...big(r.q),i:rows.indexOf(r)}));
 report.largerBank={size:rows.length,correct:expanded.filter(v=>v.i===v.j).length,...stats(expanded)};
 const easy=te.filter(r=>/::|[a-z]_[a-z]|[a-z]\.rs\b/.test(r.title));
 const plain=out.filter(v=>!easy.includes(te[v.i]));
 report.noObviousCodeNotation={n:plain.length,...stats(plain)};
 fs.writeFileSync('cross-view-results.json',JSON.stringify(report,null,2)); console.log(JSON.stringify(report));
})().catch(e=>{console.error(e);process.exitCode=1;});
