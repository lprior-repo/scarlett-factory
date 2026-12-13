build_upstream() {
    local host=$1 driver=$2
    tls_dir=$root/tls
    mkdir -p "$tls_dir"
    openssl req -x509 -newkey rsa:2048 -nodes -keyout "$tls_dir/ca.key" -out "$tls_dir/ca.pem" -days 2 \
        -subj "/CN=Scarlett parity throwaway CA" >/dev/null 2>&1
    openssl req -newkey rsa:2048 -nodes -keyout "$tls_dir/server.key" -out "$tls_dir/server.csr" \
        -subj "/CN=$host" >/dev/null 2>&1
    printf 'subjectAltName=DNS:%s\n' "$host" > "$tls_dir/san.ext"
    openssl x509 -req -in "$tls_dir/server.csr" -CA "$tls_dir/ca.pem" -CAkey "$tls_dir/ca.key" -CAcreateserial \
        -out "$tls_dir/server.pem" -days 2 -extfile "$tls_dir/san.ext" >/dev/null 2>&1
    CARGO_TARGET_DIR="$root/driver" cargo build --locked --manifest-path "$here/../parity-harness-rs/Cargo.toml" --bin "$driver"
    upstream_driver=$root/driver/debug/$driver
}

start_upstream() {
    local log=$1 side=$2
    : > "$log"
    socat "TCP-LISTEN:$upstream_plain_port,bind=127.0.0.1,reuseaddr,fork" "EXEC:$upstream_driver $log" > "$root/$side-plain.log" 2>&1 &
    upstream_plain=$!
    socat "OPENSSL-LISTEN:$upstream_tls_port,bind=127.0.0.1,reuseaddr,fork,cert=$tls_dir/server.pem,key=$tls_dir/server.key,verify=0" \
        "EXEC:$upstream_driver $log" > "$root/$side-tls.log" 2>&1 &
    upstream_tls=$!
    for ((attempt=0; attempt<100; attempt++)); do
        if (exec 3<>"/dev/tcp/127.0.0.1/$upstream_plain_port") 2>/dev/null \
            && (exec 3<>"/dev/tcp/127.0.0.1/$upstream_tls_port") 2>/dev/null; then
            return
        fi
        sleep .1
    done
    cat "$root/$side-plain.log" "$root/$side-tls.log" >&2
    return 1
}

stop_upstream() {
    local pid
    for pid in "${upstream_plain:-}" "${upstream_tls:-}"; do
        [[ -n $pid ]] || continue
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
    upstream_plain=; upstream_tls=
}
