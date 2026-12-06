const fs=require('node:fs');
const {Matrix,SVD}=require('ml-matrix');
const read=p=>JSON.parse(fs.readFileSync(p));
const donor=read('qwen08.json'), target=read('qwen05.json');
if(donor.length!==target.length||donor.some((r,i)=>r.sha!==target[i].sha))throw Error('unpaired rows');
const train=90, labels=new Map(read('examples.json').map(r=>[r.sha,r.label]));
function pca(rows,k){
 const raw=new Matrix(rows.map(r=>r.v)), fit=raw.subMatrix(0,train-1,0,raw.columns-1);
 const centered=raw.clone().subRowVector(fit.mean('column'));
 const x=centered.subMatrix(0,train-1,0,raw.columns-1);
 const svd=new SVD(x,{autoTranspose:true});
 const basis=svd.rightSingularVectors.subMatrix(0,raw.columns-1,0,k-1);
 return centered.mmul(basis);
}
function norm(v){const n=Math.hypot(...v)||1;return v.map(x=>x/n);}
const dot=(a,b)=>a.reduce((s,x,i)=>s+x*b[i],0);
function score(pred,y){
 let paired=0,other=0;
 for(let i=train;i<donor.length;i++){
   const q=norm(pred.getRow(i));
   const scores=target.slice(train).map((r,j)=>({j:j+train,s:dot(q,norm(y.getRow(j+train)))})).sort((a,b)=>b.s-a.s);
   if(scores[0].j===i)paired++;
   const nn=scores.find(n=>n.j!==i);if(labels.get(donor[i].sha)===labels.get(target[nn.j].sha))other++;
 }
 return {paired,nearestOtherSameCrate:other};
}
for(const k of [8,16,32]){
 const x=pca(donor,k),y=pca(target,k), xt=x.subMatrix(0,train-1,0,k-1), yt=y.subMatrix(0,train-1,0,k-1);
 function map(indices){const s=new SVD(xt.transpose().mmul(yt.selection(indices,Array.from({length:k},(_,i)=>i))));return x.mmul(s.leftSingularVectors.mmul(s.rightSingularVectors.transpose()));}
 const seq=Array.from({length:train},(_,i)=>i);
 console.log(JSON.stringify({dims:k,n:donor.length-train,aligned:score(map(seq),y),shuffled:score(map(seq.map(i=>(37*i+9)%train)),y),targetNativeProjected:score(y,y)}));
}
