const fs=require('node:fs');
const {Matrix,solve}=require('ml-matrix');
const {extract,train,scores}=require('./cross-view.cjs');
const weights=[0,.25,.5,.75,1];
function rankings(rs,mask,model){
 const matrix=scores(rs,model,mask);
 return matrix.map((pairs,i)=>{
  const channels=[0,1].map(k=>pairs.map((p,j)=>({s:p[k],j})).sort((a,b)=>b.s-a.s||rs[a.j].sha.localeCompare(rs[b.j].sha)));
  const margin=channels.map(ch=>ch[0].s-ch[1].s);
  const agreement=channels[0][0].j===channels[1][0].j?1:0;
  const ranks=weights.map(w=>1+pairs.map(([a,b],j)=>({s:(1-w)*a+w*b,j})).sort((a,b)=>b.s-a.s||rs[a.j].sha.localeCompare(rs[b.j].sha)).findIndex(x=>x.j===i));
  return {x:[1,...margin,agreement,margin[0]*margin[1],agreement*margin[0],agreement*margin[1],Math.log1p(rs[i].q.length),channels[0].filter(p=>p.s>0).length/rs.length,pairs[channels[1][0].j][0],pairs[channels[0][0].j][1]],ranks};
 });
}
function fit(rows,lambda){
 const X=new Matrix(rows.map(r=>r.x)),Y=new Matrix(rows.map(r=>r.ranks.map(rank=>1/rank)));
 const gram=X.transpose().mmul(X);
 for(let i=1;i<gram.rows;i++)gram.set(i,i,gram.get(i,i)+lambda);
 return solve(gram,X.transpose().mmul(Y)).to2DArray();
}
function grade(rows,coef){
 const mixCounts=[0,0,0,0,0]; let mrr=0,hits=0;
 for(const {x,ranks} of rows){
  const u=weights.map((_,k)=>x.reduce((s,v,j)=>s+v*coef[j][k],0));
  const chosen=u.indexOf(Math.max(...u));mixCounts[chosen]++;
  const rank=ranks[chosen];mrr+=1/rank;hits+=rank===1;
 }
 return {n:rows.length,hits,mrr:mrr/rows.length,mixCounts};
}
(async()=>{
 const rows=await extract(), training=rows.filter(r=>r.bucket<7);
 const staged=[];
 for(let f=0;f<7;f++){
  const inside=training.filter(r=>r.bucket!==f),held=training.filter(r=>r.bucket===f),table=train(inside,false);
  for(const mask of [false,true])staged.push(...rankings(held,mask,table));
 }
 const model=train(training,false);
 const views=b=>[false,true].map(mask=>rankings(rows.filter(r=>b(r.bucket)),mask,model));
 const validation=views(b=>b===7).flat(),test=views(b=>b>=8);
 const fits=[.1,1,10,100].map(lambda=>{const coef=fit(staged,lambda);return {lambda,coef,val:grade(validation,coef).mrr};}).sort((a,b)=>b.val-a.val);
 const best=fits[0];
 const control=staged.map((r,i)=>({...r,ranks:staged[(i+211)%staged.length].ranks}));
 const shuffled=fit(control,best.lambda);
 const result={trainingCases:staged.length,lambda:best.lambda,weights,val:best.val,learned:test.map(x=>grade(x,best.coef)),shuffled:test.map(x=>grade(x,shuffled))};
 fs.writeFileSync('learned-mix-results.json',JSON.stringify(result,null,2));console.log(JSON.stringify(result));
})().catch(e=>{console.error(e);process.exitCode=1;});
