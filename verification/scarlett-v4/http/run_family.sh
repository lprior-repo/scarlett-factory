#!/bin/bash
# run_family.sh FAMILY MODE FAULT OUTDIR -- run from the bundle root; set TLA2TOOLS to the TLC jar.
F=$1; M=$2; X=$3; O=$4; mkdir -p $O
http/mkcfg.sh $F $M $X > $O/f$F.cfg
timeout 900 java -Xmx1500m -XX:+UseParallelGC -cp "$TLA2TOOLS" tlc2.TLC -noGenerateSpecTE -workers 1 \
  -metadir /tmp/m-$M-$X-$F -config $O/f$F.cfg ScarlettHTTP > $O/f$F.log 2>&1
rc=$?; rm -rf /tmp/m-$M-$X-$F
st=$(grep -oE '[0-9,]+ distinct states found, 0 states left' $O/f$F.log | tail -1 | cut -d' ' -f1)
err=$(grep -m1 -oE 'Invariant [A-Za-z]+ is violated|Temporal properties were violated|Postcondition [A-Za-z]+|[Dd]eadlock reached|Assumption.*false' $O/f$F.log)
echo "$F $rc ${st:-?} ${err:-ok}" >> $O/results.txt
