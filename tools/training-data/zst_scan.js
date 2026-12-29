// Count user prompts in Codex .zst session rollouts under ~/.codex. Usage: node tools/training-data/zst_scan.js
const fs=require('fs'),zlib=require('zlib'),path=require('path'),os=require('os');
const roots=[path.join(os.homedir(),'.codex/sessions'),path.join(os.homedir(),'.codex/archived_sessions')];
const c={};let files=0;
function walk(d){for(const e of fs.readdirSync(d,{withFileTypes:true})){const p=path.join(d,e.name);if(e.isDirectory())walk(p);else if(p.endsWith('.zst')){files++;let s;try{s=zlib.zstdDecompressSync(fs.readFileSync(p)).toString()}catch(err){c['ERR']=(c['ERR']||0)+1;continue}
 const lines=s.split('\n');let meta=null;let um=0;
 for(const l of lines){if(!l)continue;let d;try{d=JSON.parse(l)}catch{continue}
  if(d.type==='session_meta'&&!meta){const p=d.payload;meta=(p.originator||'?')+'|'+(typeof p.source==='string'?p.source:'subagent')}
  if(d.type==='event_msg'&&d.payload&&d.payload.type==='user_message')um++;}
 const k=meta||'nometa';c[k]=c[k]||{files:0,user_msgs:0};c[k].files++;c[k].user_msgs+=um;}}}
roots.forEach(walk);console.log(files,JSON.stringify(c,null,1));
