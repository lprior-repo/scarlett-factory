import os
import re
import subprocess
import sys
from pathlib import Path
ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(Path(__file__).resolve().parent))
from yaml2tla import catalog_definitions,SECTION_NAMES,load_catalog
TLA2TOOLS = os.environ.get("TLA2TOOLS")
if not TLA2TOOLS:
    raise RuntimeError("Set TLA2TOOLS to the TLC jar path")
tla, yml, rev = sys.argv[1], sys.argv[2], sys.argv[3]
lines=open(tla).read().split('\n')
start=next(i for i,l in enumerate(lines) if l.startswith('Revision =='))
end=next(i for i,l in enumerate(lines) if l.startswith('Cases == DOMAIN Acceptance'))
old_block='\n'.join(lines[start:end])
new_block=catalog_definitions(load_catalog(yml),rev)
print('byte identical:', old_block.strip()==new_block.strip())
names=['Revision','RequirementIndex','Acceptance','Roadmap','Targets']+list(SECTION_NAMES.values())
ren=new_block
for n in names: ren=re.sub(rf'^{n} ==',f'New{n} ==',ren,flags=re.M)
mod='---- MODULE CatEq ----\nEXTENDS Naturals, Sequences\n'+old_block+'\n'+ren+'\n'+'\n'.join(f'ASSUME {n} = New{n}' for n in names)+'\nVARIABLE x\nInit == x = 0\nNext == UNCHANGED x\n====\n'
open(ROOT / 'CatEq.tla','w').write(mod); open(ROOT / 'CatEq.cfg','w').write('INIT Init\nNEXT Next\n')
r=subprocess.run(['java','-cp',TLA2TOOLS,'tlc2.TLC','-noGenerateSpecTE','-metadir','/tmp/cateq','-config','CatEq.cfg','CatEq'],capture_output=True,text=True,cwd=ROOT)
out=r.stdout+r.stderr
print('TLC exit',r.returncode)
print('\n'.join(l for l in out.split('\n') if 'ssumption' in l or 'Error' in l or 'distinct states' in l)[:1500])
