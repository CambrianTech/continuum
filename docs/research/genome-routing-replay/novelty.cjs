const fs=require('node:fs');
const read=name=>JSON.parse(fs.readFileSync(name,'utf8'));
const meta=new Map(read('examples.json').map(r=>[r.sha,r]));
const times=new Map(fs.readFileSync('commit-times.txt','utf8').trim().split(/\r?\n/).map(s=>s.split(' ')));
function auc(rows,field,positive){
 let wins=0,pairs=0;
 for(const p of rows.filter(positive))for(const n of rows.filter(r=>!positive(r))){
  pairs++;wins+=p[field]>n[field]?1:p[field]===n[field]?.5:0;
 }
 return pairs?wins/pairs:null;
}
function run(name){
 const rows=read(name).map(r=>({...meta.get(r.sha),time:Number(times.get(r.sha)),v:r.v}));
 if(rows.some(r=>!Number.isFinite(r.time)))throw Error('missing commit timestamp');
 rows.sort((a,b)=>a.time-b.time||a.sha.localeCompare(b.sha));
 const unit=rows.map(({v})=>{const n=Math.hypot(...v);return v.map(x=>x/n);});
 const sim=unit.map(a=>unit.map(b=>a.reduce((s,x,i)=>s+x*b[i],0)));
 const ids=rows.map((_,i)=>i);
 const seed=ids.slice(0,60).filter(i=>i%5!==0), retained=ids.slice(0,60).filter(i=>i%5===0);
 const calibration=ids.slice(60,90),test=ids.slice(90);
 function query(i,bank){
  const best=[...bank].sort((a,b)=>sim[i][b]-sim[i][a])[0];
  return {i,prediction:rows[best].label,correct:rows[i].label===rows[best].label,
          novelty:1-sim[i][best],unseen:!bank.some(j=>rows[j].label===rows[i].label)};
 }
 const cal=calibration.map(i=>query(i,seed));
 const cut=cal.map(r=>r.novelty).sort((a,b)=>b-a)[9];
 const frozen=test.map(i=>query(i,seed));
 const old=retained.map(i=>query(i,seed));
 const tally=rs=>rs.filter(r=>r.correct).length;
 function replay(policy){
  const bank=[...seed], result=[];let adds=0;
  for(const i of test){
   const q=query(i,bank.filter(j=>rows[j].time<rows[i].time)); result.push(q);
   if(policy(q)){bank.push(i);adds++;}
  }
  const after=retained.map(i=>query(i,bank));
  return {adds,correct:tally(result),gains:result.filter((q,j)=>q.correct&&!frozen[j].correct).length,
   losses:result.filter((q,j)=>!q.correct&&frozen[j].correct).length,
   retainedBefore:tally(old),retainedAfter:tally(after)};
 }
 const novelty=replay(q=>q.novelty>=cut);
 const random=[];let seedR=19771;
 for(let k=0;k<300;k++){
  const shuffled=[...test];for(let i=shuffled.length-1;i>0;i--){
   seedR=(Math.imul(seedR,1664525)+1013904223)>>>0;const j=Math.floor(seedR/4294967296*(i+1));
   [shuffled[i],shuffled[j]]=[shuffled[j],shuffled[i]];
  }
  const picks=new Set(shuffled.slice(0,novelty.adds));random.push(replay(q=>picks.has(q.i)).correct);
 }
 return {model:name,seed:seed.length,calibration:cal.length,test:test.length,retention:retained.length,
   frozenCorrect:tally(frozen),errors:frozen.length-tally(frozen),unseen:frozen.filter(q=>q.unseen).length,
   aucFailure:auc(frozen,'novelty',r=>!r.correct),aucUnseen:auc(frozen,'novelty',r=>r.unseen),
   novelty, randomMeanCorrect:random.reduce((a,b)=>a+b,0)/random.length,
   randomRange:random.sort((a,b)=>a-b).filter((_,i)=>i===7||i===292),
   afterVerifiedMistake:replay(q=>!q.correct),storeAll:replay(()=>true),
   timeTies: new Set(rows.map(r=>r.time)).size!==rows.length};
}
const out=['qwen05.json','qwen08.json'].map(run);
fs.writeFileSync('novelty-results.json',JSON.stringify(out,null,2));console.log(out);
