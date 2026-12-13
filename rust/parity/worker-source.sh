stage_worker_source() {
  local file=$1 rev=${PARITY_ORACLE_REV:-049d691^}
  if [[ -f $root/$file ]]; then
    install -D "$root/$file" "$lab/source/$file"
  elif git -C "$root" cat-file -e "$rev:$file" 2>/dev/null; then
    mkdir -p "$(dirname -- "$lab/source/$file")"
    git -C "$root" show "$rev:$file" > "$lab/source/$file"
  elif [[ ${2:-} != optional ]]; then
    printf 'Missing worker reference %s in the checkout and at %s\n' "$file" "$rev" >&2
    exit 2
  fi
}
