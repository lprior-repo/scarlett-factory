#!/usr/bin/env bash
# Validate the verifier key pair before activation. Generated keys use these modes.
set -euo pipefail

usage() {
  echo 'Usage: validate-verifier-keys.sh PRIVATE_KEY PUBLIC_KEY' >&2
  exit 2
}

[[ $# == 2 ]] || usage
private=$1
public=$2
uid=$(id -u)

validate_key_file() {
  local path=$1 expected_mode=$2 label=$3 metadata owner mode
  [[ -f $path && ! -L $path ]] || {
    printf 'install-service: %s must be a regular non-symlink file\n' "$label" >&2
    return 1
  }
  metadata=$(stat -c '%u %a' -- "$path") || {
    printf 'install-service: could not inspect %s\n' "$label" >&2
    return 1
  }
  read -r owner mode <<<"$metadata"
  [[ $owner == "$uid" ]] || {
    printf 'install-service: %s must be owned by uid %s\n' "$label" "$uid" >&2
    return 1
  }
  [[ $mode == "$expected_mode" ]] || {
    printf 'install-service: %s must have mode %s (found %s)\n' "$label" "$expected_mode" "$mode" >&2
    return 1
  }
}

validate_key_file "$private" 600 'verifier private key'
validate_key_file "$public" 644 'verifier public key'
