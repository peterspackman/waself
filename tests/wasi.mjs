import {WASI} from 'node:wasi'; import fs from 'node:fs'; import v8 from 'node:v8';
if (/^1[23]\./.test(process.versions.v8)) v8.setFlagsFromString('--experimental-wasm-branch-hinting');
const [,,f,...args]=process.argv;
const w=new WASI({version:'preview1',args:[f,...args],env:{},preopens:{'.':'.'},returnOnExit:true});
const t0=performance.now();
const m=await WebAssembly.compile(fs.readFileSync(f)); const i=await WebAssembly.instantiate(m,w.getImportObject());
const t1=performance.now();
const r=w.start(i); if(process.env.T) console.error('exit',r,'compile',(t1-t0).toFixed(0),'run',(performance.now()-t1).toFixed(0)); process.exitCode=r;
