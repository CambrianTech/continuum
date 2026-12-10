const fs=require('node:fs'),os=require('node:os'),path=require('node:path'),{execFileSync:run}=require('node:child_process');
const repo=process.env.CONTINUUM_REPO;
const out=fs.mkdtempSync(path.join(os.tmpdir(),'repack-replay-'));
const fixtures=[[0,'ServesOnly',true],[0,'Learns',false],[12,'ServesOnly',true],[12,'Learns',false],[-1,'ServesOnly',true],[-1,'Learns',true]];
const results=[];
for(const rev of ['c6ca0c27e','a2d19f421']){
 const sha=run('git',['-C',repo,'rev-parse',rev],{encoding:'utf8'}).trim();
 const src=run('git',['-C',repo,'show',sha+':core/llama/src/safe/backend_init.rs'],{encoding:'utf8'});
 const assigns=src.match(/^\s*ffi_params\.use_extra_bufts\s*=.*;$/gm);
 if(!assigns?.length)throw Error('missing effective assignment');
 const method=src.match(/pub fn repacks_cpu_weights\(&self\) -> bool \{[^}]+\}/)?.[0]||'';
 const body='#[derive(PartialEq)] enum Learning { Learns, ServesOnly } struct ModelParams { learning: Learning,n_gpu_layers:i32 } struct Native {use_extra_bufts:bool} impl ModelParams {'+method+'} fn eval(params:ModelParams)->bool {let mut ffi_params=Native{use_extra_bufts:false};'+assigns.join('\n')+' ffi_params.use_extra_bufts } fn main(){'+fixtures.map(([n,l])=>'println!("{}",eval(ModelParams{learning:Learning::'+l+',n_gpu_layers:'+n+'}));').join('\n')+'}';
 const file=path.join(out,'case.rs'),exe=path.join(out,'case.exe');fs.writeFileSync(file,body);run('rustc',['-Awarnings',file,'-o',exe]);
 const vals=run(exe,[],{encoding:'utf8'}).trim().split(/\s+/).map(s=>s==='true');
 results.push({sha,checks:fixtures.map(([gpuLayers,mode,expected],i)=>({gpuLayers,mode,expected,actual:vals[i],pass:vals[i]===expected}))});
}
fs.writeFileSync('behavioral-witness.json',JSON.stringify(results,null,2));for(const r of results)console.log(r.sha,r.checks.filter(c=>c.pass).length,r.checks.filter(c=>!c.pass));
