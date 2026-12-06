const http = require('node:http');
const { spawn } = require('node:child_process');
const fs = require('node:fs');
const port = Number(process.argv[2]);
const output = process.argv[3];
const driverPort = 9515;
const root = `http://127.0.0.1:${driverPort}`;
const base = `http://127.0.0.1:${port}`;
const driver = spawn('/usr/bin/chromedriver', [`--port=${driverPort}`, '--allowed-ips=127.0.0.1'], {stdio:'inherit'});
const sleep = ms => new Promise(r => setTimeout(r, ms));
async function call(method, path, body) {
  let res;
  try { res = await fetch(root + path, {method, headers: body ? {'content-type':'application/json'} : {}, body: body ? JSON.stringify(body) : undefined}); }
  catch (e) { throw new Error(`${method} ${path} fetch failed: ${e.cause?.message || e.message}`); }
  const text = await res.text(); let parsed;
  try { parsed = JSON.parse(text); } catch { throw new Error(`${method} ${path}: ${res.status} ${text}`); }
  if (!res.ok || (parsed.value && parsed.value.error)) throw new Error(`${method} ${path}: ${res.status} ${text}`);
  return parsed.value ?? parsed;
}
const stop = () => { try { driver.kill('SIGTERM'); } catch {} };
const reqs = new Map();
const rows = [];
let session;
async function script(js) { return session.cmd('POST','/execute/sync',{script:js,args:[]}); }
async function readJs(js) { return script(`return (${js});`); }
async function waitFor(js, label, ms=3000) {
 const end=Date.now()+ms;
 while(Date.now()<end){ try {const v=await readJs(js); if(v) return v;} catch{} await sleep(150); }
 throw new Error(`timed out waiting for ${label}`);
}
async function clickText(text) { return script(`(()=>{const e=[...document.querySelectorAll('button,a,input[type=submit]')].find(x=>(x.innerText||x.value||x.getAttribute('aria-label')||'').trim()===${JSON.stringify(text)}); if(!e) throw Error('not found click '+${JSON.stringify(text)}); e.click(); return true})()`); }
async function fillLabel(label,value) { return script(`(()=>{const l=[...document.querySelectorAll('label')].find(x=>x.innerText.trim()===${JSON.stringify(label)}); let e=l&&(l.htmlFor?document.getElementById(l.htmlFor):l.querySelector('input,textarea,select')); if(!e)e=document.querySelector('[aria-label='+${JSON.stringify(label)}+']'); if(!e)throw Error('not found field '+${JSON.stringify(label)}); const setter=Object.getOwnPropertyDescriptor(e.constructor.prototype,'value')?.set; setter?setter.call(e,${JSON.stringify(value)}):e.value=${JSON.stringify(value)};e.dispatchEvent(new Event('input',{bubbles:true}));e.dispatchEvent(new Event('change',{bubbles:true}));return true})()`); }
async function page(label,url,waitText=null) {
 await session.cmd('POST','/url',{url:base+url});
 await sleep(1600);
 if (waitText) { await waitFor(`document.body.innerText.includes(${JSON.stringify(waitText)})`, `${label} page`); }
 await drain(label);
 console.log(`PAGE ${label} ${url}`);
}
async function drain(page) {
 let logs=[];
 try { logs=await session.cmd('POST','/log',{type:'performance'}); } catch(e) { console.error('perf log read:',e.message); return; }
 for(const entry of logs||[]) {
  let envelope; try{envelope=JSON.parse(entry.message);}catch{continue;}
  const m=envelope.message||{}; const p=m.params||{};
  if(m.method==='Network.requestWillBeSent') {
   const r=p.request||{}; const u=r.url||'';
   if(u.startsWith(base+'/')) {
    reqs.set(p.requestId,{id:p.requestId,method:r.method,url:u,page,status:null});
   }
  } else if(m.method==='Network.responseReceived') {
   const r=reqs.get(p.requestId); if(r) r.status=p.response.status;
  } else if(m.method==='Network.loadingFailed') {
   const r=reqs.get(p.requestId); if(r) {r.failed=true;r.error=p.errorText;}
  }
 }
 for(const [id,r] of reqs) { if(r.page===page && (r.status!==null || r.failed)) { rows.push(r); reqs.delete(id); } }
}
async function main() {
 for(let i=0;i<100;i++){try{if((await fetch(root+'/status')).ok)break;}catch{} await sleep(100);}
 const created=await call('POST','/session',{capabilities:{alwaysMatch:{browserName:'chrome', 'goog:chromeOptions':{binary:'/usr/bin/chromium',args:['--headless=new','--no-sandbox','--disable-gpu','--disable-dev-shm-usage','--no-proxy-server','--window-size=1400,1000']},'goog:loggingPrefs':{performance:'ALL',browser:'SEVERE'},'goog:perfLoggingPrefs':{enableNetwork:true,enablePage:false}}}});
 session=new Session(created.sessionId||created.sessionId);
 await call('POST',`/session/${session.id}/url`,{url:base+'/'}); await sleep(2000);
 await drain('projects list'); console.log('PAGE projects list /');
 const text=await readJs('document.body.innerText');
 if(String(text).includes('Factory name')) {
  await fillLabel('Factory name','Native-only UI gap smoke');
  await clickText('Create factory');
  await sleep(700);
  await drain('project create');
 }
 await waitFor(`location.pathname.startsWith('/factories/')`, 'project route');
 const currentUrl=await session.cmd('GET','/url');
 const project=new URL(currentUrl).pathname.split('/')[2];
 if(!project || project==='[object Object]') throw new Error(`bad project ID in ${currentUrl}`);
 console.log(`PROJECT ${project}`);
 await sleep(700); await drain('work board and sessions'); console.log('PAGE work board and sessions');
 // Exercise a native create interaction before reading every page independently.
 try { await clickText('New work item'); await sleep(300); await fillLabel('Title','Native-only gap smoke card'); await clickText('Create work item'); await sleep(900); } catch(e) { console.error('work create interaction:',e.message); }
 try {
  await script(`(()=>{const a=[...document.querySelectorAll('a')].find(x=>x.textContent.trim()==='Native-only gap smoke card');if(a){a.click();return true}return false})()`);
  await sleep(900);
  await drain('work item detail');
 } catch(e) { console.error('work item detail:',e.message); }
 const routes=[
  ['project boards',`/factories/${project}/boards/work`,'Work'],
  ['work items',`/factories/${project}/work`,'Work'],
  ['intake',`/factories/${project}/work/intake`,'Intake'],
  ['new board',`/factories/${project}/new-board`,'board'],
  ['board settings',`/factories/${project}/boards/work/settings`,'Board'],
  ['sessions',`/factories/${project}/work`,'Sessions'],
  ['overview',`/factories/${project}/overview`,'Overview'],
  ['attention',`/factories/${project}/attention`,'Attention'],
  ['knowledge',`/factories/${project}/knowledge`,'Knowledge'],
  ['settings preferences',`/factories/${project}/settings/preferences`,'Preferences'],
  ['settings models',`/factories/${project}/settings/models`,'Models'],
  ['settings providers',`/factories/${project}/settings/providers`,'Settings section not found'],
  ['settings repositories',`/factories/${project}/settings/repositories`,'Repositories'],
  ['settings factory details',`/factories/${project}/settings/factory-details`,'Factory'],
  ['settings account',`/factories/${project}/settings/account`,'Account'],
  ['skills route',`/factories/${project}/skills`,'Page not found'],
  ['audit route',`/factories/${project}/audit`,'Page not found']
 ];
 for(const [label,url,needle] of routes) { try {await page(label,url,needle);} catch(e){console.error(`PAGE ${label} warning: ${e.message}`); await drain(label);} }
 // Read the session list's API-backed empty state by scrolling its sidebar into view.
 try { await script("document.querySelector('aside')?.scrollTo(0,document.querySelector('aside').scrollHeight)"); await sleep(1200); await drain('sessions'); } catch {}
 await drain('final');
 for(const r of rows) { const u=new URL(r.url); r.path=template(u.pathname); delete r.url; delete r.id; }
 fs.writeFileSync(output,rows.map(r=>JSON.stringify(r)).join('\n')+'\n');
 console.log(`REQUESTS ${rows.length}; failures ${rows.filter(r=>!r.status||r.status>=400).length}; 501 ${rows.filter(r=>r.status===501).length}`);
 await call('DELETE',`/session/${session.id}`); stop();
}
function template(path) {
 return path.replace(/\/factories\/[^/]+/g,'/factories/:projectId')
  .replace(/\/([0-9a-f]{8}-[0-9a-f-]{27,}|[0-9a-f]{24})(?=\/|$)/ig,'/:id')
  .replace(/\/work-items\/[^/]+/g,'/work-items/:id')
  .replace(/\/projects\/[^/]+/g,'/projects/:projectId')
  .replace(/\/boards\/[^/]+/g,'/boards/:boardId')
  .replace(/\/sessions\/[^/]+/g,'/sessions/:sessionId')
  .replace(/\/threads\/[^/]+/g,'/threads/:threadId');
}
class Session { constructor(id){this.id=id;} async cmd(m,p,b){return call(m,`/session/${this.id}${p}`,b);} }
main().catch(e=>{console.error(e.stack||String(e));stop();process.exitCode=1;});
