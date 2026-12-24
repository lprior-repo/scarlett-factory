# Sourced by backup-native.sh and restore-native.sh. Finds DATABASE_URL and moves its password
# out of the URL into PGPASSWORD, so that it never appears in process arguments or output.

# With it set, cd can print a directory or enter one that the operator did not name.
unset CDPATH

die() {
  printf '%s: %s\n' "${0##*/}" "$1" >&2
  exit 1
}

# The file is parsed, never executed. As in systemd, the last assignment wins.
database_url_from_file() {
  local line value=''
  [[ -r "$1" ]] || die "cannot read $1; set DATABASE_URL or pass --env-file"
  while IFS= read -r line || [[ -n "$line" ]]; do
    line=${line%$'\r'}
    [[ "$line" =~ ^[[:space:]]*(export[[:space:]]+)?DATABASE_URL=(.*)$ ]] || continue
    value=${BASH_REMATCH[2]}
    value=${value%"${value##*[![:space:]]}"}
    if [[ ${#value} -ge 2 && "$value" =~ ^(\".*\"|\'.*\')$ ]]; then
      value=${value:1:${#value}-2}
    fi
  done <"$1"
  DATABASE_URL=$value
}

# Sets database_url, which holds no password. An explicit file beats the environment.
load_database_url() {
  local env_file=$1 scheme rest authority tail userinfo password
  if [[ -n "$env_file" ]]; then
    database_url_from_file "$env_file"
  elif [[ -z "${DATABASE_URL:-}" ]]; then
    database_url_from_file "${HOME:?}/.config/scarlett/native.env"
  fi
  [[ "$DATABASE_URL" =~ ^postgres(ql)?:// ]] ||
    die 'DATABASE_URL is missing or is not a postgres:// URL'
  scheme=${DATABASE_URL%%://*}
  rest=${DATABASE_URL#*://}
  authority=${rest%%[/?#]*}
  tail=${rest:${#authority}}
  # Either form would leave the password, or part of it, in the URL.
  [[ "$tail" != *@* ]] ||
    die 'DATABASE_URL has an @ after the host; percent-encode special characters in the password'
  [[ ! "$tail" =~ [?\&](ssl)?password= ]] ||
    die 'DATABASE_URL has a password parameter; write it as postgres://user:password@host/database'
  if [[ "$authority" == *@* ]]; then
    userinfo=${authority%@*}
    if [[ "$userinfo" == *:* ]]; then
      password=${userinfo#*:}
      [[ ! "$password" =~ %([^0-9A-Fa-f]|.[^0-9A-Fa-f]|.?$) ]] ||
        die 'DATABASE_URL has a password with a bare %; write it as %25'
      password=${password//\\/\\\\}
      printf -v PGPASSWORD '%b' "${password//%/\\x}"
      export PGPASSWORD
    fi
    authority=${userinfo%%:*}@${authority##*@}
  fi
  database_url=$scheme://$authority$tail
  unset DATABASE_URL
}

sql() {
  psql --no-psqlrc --no-password --quiet --no-align --tuples-only --set=ON_ERROR_STOP=1 \
    --dbname="$database_url" "$@"
}

# pg_restore writes settings that only its own version of the server is sure to know: version 17
# sets transaction_timeout, and an older server rejects the whole dump.
refuse_newer_tools() {
  local server tool version
  server=$(sql --command="SELECT current_setting('server_version_num')::int / 10000")
  for tool in "$@"; do
    version=$("$tool" --version)
    [[ "$version" =~ \)\ ([0-9]+) ]] || die "cannot read the version of $tool: $version"
    version=${BASH_REMATCH[1]}
    ((version <= server)) ||
      die "$tool is version $version but the database server is version $server, which could not
read the restored dump. Put the version $server tools first in PATH, for example
PATH=/usr/lib/postgresql/$server/bin:\$PATH"
  done
}
