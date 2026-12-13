#!/usr/bin/env bash
set -euo pipefail
provider=$1
log=$2
IFS=' ' read -r method path _
path=${path%$'\r'}
auth=no
while IFS= read -r line && [[ -n ${line%$'\r'} ]]; do
  line=${line%$'\r'}; name=${line%%:*}; value=${line#*:}; name=${name,,}
  if [[ ( $name == authorization || $name == private-token ) && -n ${value//[[:space:]]/} ]]; then auth=yes; fi
done
printf '%s %s %s\n' "$method" "$auth" "$path" >>"$log"
status='404 Not Found'
body='{"message":"Not Found"}'
page=1
if [[ $path =~ [?\&]page=([0-9]+) ]]; then
  page=${BASH_REMATCH[1]}
fi
if [[ $provider == github && $path =~ ^/repos/([^/]+/[^/]+)/(issues|pulls)\? ]]; then
  repository=${BASH_REMATCH[1]}
  kind=${BASH_REMATCH[2]}
  case $repository in
    acme/forbidden)
      status='403 Forbidden'
      body='{"message":"Resource not accessible by integration"}'
      ;;
    acme/alpha|acme/beta|octo-org/gamma)
      status='200 OK'
      body=$(jq -nc --arg r "$repository" --arg kind "$kind" --argjson page "$page" '
        def issues:
          (if $r=="acme/alpha" then range(101;104) else range(1;33) end) as $n |
          if $n==101 or $n==102 then
            {number:$n,title:"\($r) PR-ish \($n)",html_url:"https://github.com/\($r)/pull/\($n)",
             pull_request:{url:"https://api.github.com/repos/\($r)/pulls/\($n)"}}
          else
            {number:$n,title:"\($r) #\($n)",html_url:"https://github.com/\($r)/issues/\($n)",
             user:{login:"octocat"},assignees:[{login:"alice"}],labels:["bug",{name:"needs-triage"}],
             comments:2,created_at:"2026-02-01T03:04:05Z",updated_at:"2026-02-02T03:04:05Z",pull_request:null}
          end;
        def pulls:
          (900,901,904) as $n |
          {number:$n,title:(if $n==904 then "draft pull" else "\($r) pull \($n-900)" end),
           html_url:"https://github.com/\($r)/pull/\($n)",user:{login:"octocat"},assignees:[{login:"alice"},{login:null}],
           requested_reviewers:[{login:"bob"},{}],labels:["bug",{name:"drafts"},{name:null}],body:"  write tests  ",
           state:"open",draft:($n==904),merged:null,merged_at:null,mergeable:true,base:{ref:"main"},head:{ref:"feature"},
           created_at:"2026-02-03T03:04:05Z",updated_at:"2026-02-04T03:04:05Z"};
        (if $r=="acme/beta" then [] elif $kind=="issues" then [issues] else [pulls] end)
        | .[(($page-1)*30):($page*30)]')
      ;;
    *) body='{"message":"Not Found","documentation_url":"https://docs.github.com/rest"}' ;;
  esac
elif [[ $provider == gitlab ]]; then
  projects='[{"id":9901,"path_with_namespace":"gitlab-local/zeta","default_branch":"main","web_url":"http://127.0.0.1:4128/gitlab-local/zeta"},{"id":9902,"path_with_namespace":"gitlab-local/empty","default_branch":null,"web_url":"http://127.0.0.1:4128/gitlab-local/empty"}]'
  issues='[{"id":11,"iid":7,"title":"Zeta broken","state":"opened","labels":["bug",{"name":"urgent","color":"#c11"}],"assignee":{"name":"  Git Lab  ","username":"gitlab","id":1},"web_url":"http://127.0.0.1:4128/gitlab-local/zeta/-/issues/7","created_at":"2026-03-01T00:00:00.000Z","updated_at":"2026-03-02T00:00:00.000Z"},{"id":12,"iid":8,"title":"Zeta blank name","state":"opened","labels":[],"assignee":{"name":"   ","username":"nameless","id":2},"web_url":"http://127.0.0.1:4128/gitlab-local/zeta/-/issues/8","created_at":"2026-03-03T00:00:00.000Z","updated_at":"2026-03-04T00:00:00.000Z"}]'
  status='200 OK'
  case $path in
    /api/v4/projects\?*) body=$projects ;;
    /api/v4/projects/9901) body=$(jq -c '.[0]' <<<"$projects") ;;
    /api/v4/projects/9902) body=$(jq -c '.[1]' <<<"$projects") ;;
    /api/v4/projects/*/issues\?*)
      body='[]'
      if [[ $path == /api/v4/projects/9901/* && $page == 1 ]]; then body=$issues; fi
      ;;
    *) status='404 Not Found'; body='{"message":"404 Project Not Found"}' ;;
  esac
fi
export LC_ALL=C
printf 'HTTP/1.1 %s\r\nContent-Type: application/json\r\nContent-Length: %s\r\nConnection: close\r\n\r\n%s' "$status" "${#body}" "$body"
