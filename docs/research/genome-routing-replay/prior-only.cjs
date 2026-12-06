const fs=require('node:fs');
const {extract}=require('./cross-view.cjs');
const {performance}=require('node:perf_hooks');
(async()=>{
const timestamps=new Map(fs.readFileSync('commit-times.txt','utf8').trim().split(/\r?\n/).map(s=>s.split(' ')));
const all=(await extract()).map(r=>({...r,time:Number(timestamps.get(r.sha))}));
if(all.some(r=>!Number.isFinite(r.time)))throw Error('missing timestamp');
all.sort((a,b)=>a.time-b.time||a.sha.localeCompare(b.sha));
const cases=[];
for(let i=Math.floor(all.length*.55);i<all.length;i++){
 const row=all[i],bank=all.slice(0,i).filter(r=>r.time<row.time),df=new Map();
 for(const prior of bank)for(const w of prior.doc)df.set(w,1+(df.get(w)||0));
 const n=bank.length,mean=bank.reduce((s,p)=>s+p.doc.length,0)/n;
 const start=performance.now();
 const rankings=bank.map((p,k)=>{
  let score=0; for(const w of row.q)if(p.doc.includes(w))score+=Math.log(1+(n-df.get(w)+.5)/(df.get(w)+.5))*2.2/(1+1.2*(.25+.75*p.doc.length/mean));
  return {k,score};
 }).sort((a,b)=>b.score-a.score||b.k-a.k);
 const byFile=new Map();for(const {k,score} of rankings)if(!byFile.has(bank[k].file))byFile.set(bank[k].file,score);
 const [first,second]=[...byFile.values()];
 const predicted=bank[rankings[0].k],ms=performance.now()-start,rank=1+[...byFile.keys()].indexOf(row.file);
 cases.push({sha:row.sha,bank:n,seen:rank>0,rank,correct:rank===1,recent:bank.at(-1).file===row.file,
   margin:first?(first-second)/first:0,ms,predicted:predicted.sha,priorFile:predicted.file,actualFile:row.file});
}
const v=cases.slice(0,Math.floor(cases.length/3)),t=cases.slice(v.length);
const stats=(rs,cut)=>{const ok=rs.filter(x=>x.margin>=cut);return {accepted:ok.length,right:ok.filter(x=>x.correct).length};};
const gate=[...new Set(v.map(r=>r.margin))].sort((a,b)=>a-b).find(c=>{const s=stats(v,c);return s.accepted>=10&&s.right/s.accepted>=.9;});
const result={cases:all.length,validation:v.length,test:t.length,seen:t.filter(q=>q.seen).length,top1:t.filter(q=>q.correct).length,top5:t.filter(q=>q.rank>0&&q.rank<=5).length,recency:t.filter(q=>q.recent).length,oldGate:stats(t,.20960747600986743),threshold:gate??null,recalibrated:stats(t,gate??Infinity),meanScoreMs:t.reduce((s,q)=>s+q.ms,0)/t.length};
fs.writeFileSync('prior-only-cases.json',JSON.stringify(cases));fs.writeFileSync('prior-only-results.json',JSON.stringify(result,null,2));console.log(result);
})().catch(e=>{console.error(e);process.exitCode=1});
