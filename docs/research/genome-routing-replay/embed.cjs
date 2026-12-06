const fs=require('node:fs'),cp=require('node:child_process');
const [model,port,out]=process.argv.slice(2);
const exe=process.env.LLAMA_SERVER;
const log=fs.openSync(out+'.log','a');
const server=cp.spawn(exe,['-m',model,'--device','none','-ngl','0','--embedding','--pooling','last','-t','3','-c','1024','-b','256','-ub','256','--no-warmup','--host','127.0.0.1','--port',port],{windowsHide:true,stdio:['ignore',log,log]});
let stopped=false;server.on('exit',()=>stopped=true);
const base='http://127.0.0.1:'+port;
(async()=>{try{
  let ready=false;
  for(let i=0;i<180 && !stopped;i++){try{ready=(await fetch(base+'/health')).ok;}catch{} if(ready)break;await new Promise(r=>setTimeout(r,500));}
  if(!ready||stopped)throw Error('fixture model failed to load');
  const examples=JSON.parse(fs.readFileSync('examples.json'));
  const sample=examples.filter((_,i)=>i%3===0);
  const rows=[];
  for(const ex of sample){
    const r=await fetch(base+'/v1/embeddings',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({input:ex.title,model:'local'})});
    if(!r.ok)throw Error((await r.text()).slice(0,300));
    const j=await r.json();rows.push({sha:ex.sha,v:j.data[0].embedding});
  }
  fs.writeFileSync(out,JSON.stringify(rows));console.log(out,rows.length,rows[0].v.length);
}finally{if(!stopped)server.kill();}})().catch(e=>{console.error(e);process.exitCode=1;});
