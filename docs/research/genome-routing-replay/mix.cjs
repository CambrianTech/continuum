const fs = require('node:fs');
const {extract,train,scores} = require('./cross-view.cjs');
function compare(rows, matrices, policy) {
  let hits=0, rr=0, learnedCalls=0;
  for (const matrix of matrices) {
    matrix.forEach((candidates, i) => {
      const lex = candidates.map(pair=>pair[0]).sort((a,b)=>b-a);
      const w = policy(lex[0]-lex[1]);
      if (w>0) learnedCalls++;
      const ordered=candidates.map(([a,b],j)=>({s:(1-w)*a+w*b,j}))
        .sort((a,b)=>b.s-a.s || rows[a.j].sha.localeCompare(rows[b.j].sha));
      const rank=1+ordered.findIndex(item=>item.j===i);
      hits+=rank===1;
      rr+=1/rank;
    });
  }
  const n=rows.length*matrices.length;
  return {n,hits,mrr:rr/n,nonzeroSecondWeight:learnedCalls};
}
(async()=>{
 const rows=await extract(), tr=rows.filter(r=>r.bucket<7), val=rows.filter(r=>r.bucket===7), test=rows.filter(r=>r.bucket>=8);
 const table=train(tr,false);
 const matrices=rs=>[scores(rs,table,false),scores(rs,table,true)];
 const v=matrices(val), t=matrices(test);
 const fixed=[0,.25,.5,.75,1], gates=[.05,.15,.3,.5,.75];
 const pick=(opts,policy)=>opts.map(x=>({x,...compare(val,v,policy(x))})).sort((a,b)=>b.mrr-a.mrr)[0].x;
 const constant=w=>()=>w, gate=cut=>margin=>margin<cut?1:0;
 const w=pick(fixed,constant), cut=pick(gates,gate);
 const result={validationSelected:{w,cut},conditions:{}};
 for(const [name,policy] of Object.entries({lexical:constant(0),learned:constant(1),equal:constant(.5),fixed:constant(w),gated:gate(cut)}))
   result.conditions[name]=t.map(m=>compare(test,[m],policy));
 fs.writeFileSync('mix-results.json',JSON.stringify(result,null,2)); console.log(JSON.stringify(result));
})().catch(e=>{console.error(e);process.exitCode=1;});
