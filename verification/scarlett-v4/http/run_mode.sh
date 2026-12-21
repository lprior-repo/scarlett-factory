#!/bin/bash
# run_mode.sh MODE [OUTDIR] -- MODE is contract or asbuilt. Run from the bundle root.
O=${2:-out/$1}; rm -rf $O; mkdir -p $O
N=$(python3 -c "import json;print(len(json.load(open('http/families.json'))['families']))")
for f in $(seq 1 $N); do http/run_family.sh $f $1 none $O; done
echo DONE >> $O/results.txt
