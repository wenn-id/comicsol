#!/usr/bin/env bash
# Local-only, never pushes or mounts a user project.
set -euo pipefail
image=$(docker build --quiet --network=none .)
test "$(docker image inspect --format '{{.Config.User}}' "$image")" = 10001:10001
limits=(--rm --init --network none --cap-drop ALL --security-opt no-new-privileges:true
        --read-only --tmpfs /tmp --tmpfs /data:uid=10001,gid=10001,mode=0700
        --cpus 2 --memory 2g --pids-limit 64)
app=candidate/unpacked/comic-sol/comic-sol
test "$(docker run "${limits[@]}" "$image" --version)" = "$("$app" --version)"
docker run "${limits[@]}" "$image" --json doctor --output-root /data | jq -e '.data.ready == true'
docker run -i "${limits[@]}" "$image" <<'JSON' | jq -se 'length==2 and .[0].id==1 and .[1].id==2 and (.[1].result.tools|length)==18'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"ci","version":"1"},"capabilities":{}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}
JSON
cid=$(docker create "$image")
trap 'docker rm -v "$cid" >/dev/null' EXIT
docker cp "$cid:/os-packages.tsv" candidate/os-packages.tsv
docker cp "$cid:/opt/comic-sol/comic-sol" candidate/container-exe
cmp "$app" candidate/container-exe
docker export "$cid" | tar tf - >candidate/container-files.txt
bash ci/native-only.sh --container-list candidate/container-files.txt
# Pair the engine BOM with an inventory of the exact four OS library packages.
jq -Rn --arg image "$image" '
  [inputs | split("\t") |
    if (.[3] | test("^ubuntu-[0-9]{2}[.][0-9]{2}$")) then . else error("invalid Ubuntu release") end |
    {type:"library",name:.[0],version:.[1],
    purl:("pkg:deb/ubuntu/"+(.[0]|@uri)+"@"+(.[1]|@uri)+"?arch="+.[2]+"&distro="+.[3])}] as $libs |
  if ([$libs[].name]|sort) != ["libc6","libgcc-s1","libstdc++6","zlib1g"] then error("unexpected runtime inventory") else
  {bomFormat:"CycloneDX",specVersion:"1.6",version:1,
    metadata:{component:{type:"container",name:"comic-sol",version:$image}},components:$libs} end
' <candidate/os-packages.tsv >candidate/container-os.cdx.json
