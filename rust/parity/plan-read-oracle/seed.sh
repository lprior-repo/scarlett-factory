#!/usr/bin/env bash
# Seeds the plan-read oracle workspace. Usage:
#   seed.sh ROOT          build ROOT/ws (the workspace) and ROOT/outside (a sibling, outside the workspace)
#   seed.sh ROOT --links  re-create absolute symlinks and the post-copy fixtures in a reflink copy of a seed
# Relative links are location independent, so a reflink copy of a seeded tree stays valid; absolute
# links name the tree they live in, so `--links` rewrites them for the copy.
set -euo pipefail
root=${1:?usage: seed.sh ROOT [--links]}
mode=${2:-full}
ws=$root/ws
plans=$ws/.mastracode/plans
out=$root/outside

links() {
	ln -sfn "$plans/feature.md" "$plans/absin.md"
	ln -sfn "$plans/sub" "$plans/absdir"
	ln -sfn "$plans/missing.md" "$plans/absdang.md"
	ln -sfn "$out/secret.md" "$plans/absout.md"
	ln -sfn "/nonexistent-root/nope.md" "$plans/absnowhere.md"
	rm -f "$plans/noperm.md"
	printf 'hidden\n' >"$plans/noperm.md"
	chmod 000 "$plans/noperm.md"
}

if [[ $mode == --links ]]; then
	links
	exit 0
fi

rm -rf "$root"
mkdir -p "$plans/sub" "$out"
printf '# Feature plan\n\n- step one\n' >"$plans/feature.md"
printf '# Deep plan\n' >"$plans/sub/deep.md"
printf 'héllo 🙂\n' >"$plans/utf8.md"
printf 'bad \xff\xfe byte\n' >"$plans/latin1.md"
: >"$plans/empty.md"
head -c 2000000 /dev/zero | tr "\0" "a" >"$plans/big.md"; printf "\n" >>"$plans/big.md"
mkdir "$plans/dir.md"
printf 'notes\n' >"$ws/notes.md"
printf 'secret\n' >"$out/secret.md"
ln -s sub "$plans/linkdir"
ln -s sub "$plans/dirlink.md"
ln -s feature.md "$plans/alias.md"
ln -s missing.md "$plans/dangle.md"
ln -s ../../../outside/nope.md "$plans/dangout.md"
ln -s ../../../outside/secret.md "$plans/escape.md"
ln -s ../../../outside "$plans/escdir"
ln -s loop.md "$plans/loop.md"
ln -s pong.md "$plans/ping.md"
ln -s ping.md "$plans/pong.md"
ln -s chain2.md "$plans/chain1.md"
ln -s feature.md "$plans/chain2.md"
ln -s ../../notes.md "$plans/toroot.md"
links
