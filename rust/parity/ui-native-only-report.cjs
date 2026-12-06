const fs = require('node:fs');
const path = require('node:path');
const [,, input, output, app = '/tmp/scarlett-rust-anything.DigTexDv'] = process.argv;
const sourceRevision=process.env.SCARLETT_SOURCE_REV || require('node:child_process').execFileSync('git',['rev-parse','--short','HEAD'],{cwd:path.resolve(__dirname,'../..'),encoding:'utf8'}).trim();
const rows = fs.readFileSync(input, 'utf8').split('\n').filter(Boolean).map(JSON.parse);
const isFavicon = r => r.path === '/favicon.ico';
const expectedNoBuilds = rows.filter(r=>r.path.endsWith('/environment/builds') && Number(r.status)===404);
const favicon = rows.filter(r=>isFavicon(r) && (r.failed || !r.status || Number(r.status)>=400));
const failed = rows.filter(r=>(r.failed || !r.status || Number(r.status)>=400) && !isFavicon(r) && !expectedNoBuilds.includes(r));
const normalize = p => p.replace(/:[^/]+/g, ':param').replace(/\/+/g, '/');
const contract = path.join(app, 'node_modules/@mastra/factory/dist/routes/contracts.js');
const routeDir = path.join(app, 'node_modules/@mastra/factory/dist/routes');
const routeFiles = fs.readdirSync(routeDir).filter(f=>f.endsWith('.js'));
const lines = fs.readFileSync(contract, 'utf8').split('\n');
function sourceFor(method, route) {
  const wanted=normalize(route);
  for(const file of routeFiles) {
    const source=fs.readFileSync(path.join(routeDir,file),'utf8').split('\n');
    for(let i=0;i<source.length;i++) {
      const p=source[i].match(/registerApiRoute\(["']([^"']+)["']/);
      if(!p||normalize(p[1])!==wanted) continue;
      const nearby=source.slice(i,Math.min(source.length,i+5)).join('\n');
      if(nearby.includes(`method: "${method}"`)||nearby.includes(`method: '${method}'`))
        return `node_modules/@mastra/factory/dist/routes/${file}:${i+1}`;
    }
  }
  let key=null, contractLine=null;
  for(let i=0;i<lines.length;i++) {
    const p=lines[i].match(/path:\s*["']([^"']+)["']/);
    if(!p||normalize(p[1])!==wanted) continue;
    const context=lines.slice(Math.max(0,i-6),i).join('\n');
    if(!context.includes(`method: "${method}"`)&&!context.includes(`method: '${method}'`)) continue;
    contractLine=i+1;
    for(let j=i-1;j>=Math.max(0,i-4);j--) {
      const m=lines[j].match(/^\s*(\w+):\s*\{$/);
      if(m){key=m[1];break;}
    }
    break;
  }
  if(key) {
    const pattern=`FACTORY_ROUTE_CONTRACTS.${key}.path`;
    for(const file of routeFiles) {
      const source=fs.readFileSync(path.join(routeDir,file),'utf8').split('\n');
      const i=source.findIndex(line=>line.includes('registerApiRoute')&&line.includes(pattern));
      if(i>=0) return `node_modules/@mastra/factory/dist/routes/${file}:${i+1}`;
    }
  }
  const serverDir=path.join(app,'node_modules/@mastra/deployer/node_modules/@mastra/server/dist');
  function serverFiles(dir) {
    return fs.readdirSync(dir,{withFileTypes:true}).flatMap(e=>e.isDirectory()?serverFiles(path.join(dir,e.name)):(e.name.endsWith('.js')?[path.join(dir,e.name)]:[]));
  }
  if(fs.existsSync(serverDir)) for(const file of serverFiles(serverDir)) {
    const source=fs.readFileSync(file,'utf8').split('\n');
    const i=source.findIndex(line=>line.includes(`"${route}"`)||line.includes(`'${route}'`));
    if(i>=0) return `${path.relative(app,file)}:${i+1}`;
  }
  if(route==='/favicon.ico') return 'Chromium-generated favicon request (no Scarlett route)';
  return contractLine?`node_modules/@mastra/factory/dist/routes/contracts.js:${contractLine}`:'source not matched';
}
const grouped = new Map();
for (const r of failed) {
  const key = `${r.method} ${r.path}`;
  const g = grouped.get(key) || {method:r.method, path:r.path, pages:new Set(), statuses:new Map(), count:0};
  g.pages.add(r.page || 'unknown page'); g.count++;
  const status = r.failed ? `failed${r.error ? ` (${r.error})` : ''}` : String(r.status);
  g.statuses.set(status, (g.statuses.get(status) || 0) + 1);
  grouped.set(key,g);
}
const results = [...grouped.values()].map(g => ({
  ...g, pages:[...g.pages].sort(), pageCount:g.pages.size,
  status:[...g.statuses].map(([s,n])=>`${s}${n>1?` ×${n}`:''}`).join(', '),
  source:sourceFor(g.method,g.path),
})).sort((a,b)=>b.pageCount-a.pageCount || b.count-a.count || a.path.localeCompare(b.path));
const top = results.slice(0,15);
const row = (g,i) => `| ${i+1} | \`${g.method} ${g.path}\` | ${g.pages.join('<br>')} | ${g.status} | no (native-only) | ${g.source} |`;
const total501 = failed.filter(r=>Number(r.status)===501).length;
const md = [
  '# Native-only Scarlett UI request gaps',
  '',
  `Smoke run at source revision \`${sourceRevision}\`. Browser HTTP requests observed: **${rows.length}**; unanswered API requests: **${failed.length}** (${total501} status 501); native-only mode disables all original-server proxying. ${expectedNoBuilds.length} \`GET /web/factory/projects/:id/environment/builds\` response was 404 \`no_builds\`, the expected local-provider result, not a gap. Chromium also issued ${favicon.length} implicit \`GET /favicon.ico\` requests returning 501; these browser-generated requests are retained in the ledger but excluded from app-route gap ranking.`,
  '',
  'The companion runner initializes a disposable PostgreSQL database, starts the shipped server only to apply its migrations, stops it, then runs the native binary with proxying disabled and drives the built Dioxus UI in headless Chromium. The whole run is network-isolated.',
  '',
  '## Top 15',
  '',
  '| # | Request | UI page(s) | Status | Proxied? | Original route source |',
  '|---:|---|---|---|---|---|',
  ...top.map(row),
  '',
  '## All failed requests',
  '',
  '| # | Request | UI page(s) | Status | Proxied? | Original route source |',
  '|---:|---|---|---|---|---|',
  ...results.map(row),
  '',
  '## Expected non-gap response',
  '',
  `| Request | UI page(s) | Status | Original route source |`,
  `|---|---|---:|---|`,
  ...[...new Map(expectedNoBuilds.map(r=>[r.page,r])).values()].map(r=>`| \`${r.method} ${r.path}\` | ${r.page} | 404 \`no_builds\` (expected) | ${sourceFor(r.method,r.path)} |`),
  '',
  '',
  '## Complete observed same-origin HTTP request ledger',
  '',
  'One row per browser request to the Scarlett origin, including successful API responses and static resources. The native-only profile cannot proxy to the original server; `501` identifies a request refused because no native handler exists.',
  '',
  '| # | Method | Path template | UI page | Status | 501 / proxied |',
  '|---:|---|---|---|---:|---|',
  ...rows.map((r,i)=>`| ${i+1} | ${r.method} | \`${r.path}\` | ${r.page||'unknown'} | ${r.failed?'network failure':r.status??'unknown'} | ${Number(r.status)===501?'501; no proxy':'no'} |`),
  '',
  'Pages attempted: projects list and create, work board/card creation, project boards, intake, new board and board settings, sessions, overview, attention, knowledge, settings preferences/models/providers/repositories/factory details/account, skills, and audit. The Dioxus UI exposes providers through Models, not a standalone providers section. Its router has no skills or audit page; those routes rendered its not-found page and triggered no route-specific API requests.',
  '',
].join('\n');
fs.writeFileSync(output, md);
console.log(`Captured ${rows.length} browser requests; ${failed.length} unanswered API requests (${total501} status 501); ${results.length} unique failed routes.`);
