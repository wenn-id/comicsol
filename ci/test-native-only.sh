#!/usr/bin/env bash
# A disposable index lets us test rejected inputs without changing a checkout.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
gate="$PWD/ci/native-only.sh"
cd "$tmp"
git init -q
echo 'fn main() {}' > build.rs
git add build.rs
bash "$gate"
printf "opt/comic-sol/comic-sol\n" > image.list
bash "$gate" --container-list image.list
printf "usr/bin/%s%s\n" py thon3 >> image.list
if bash "$gate" --container-list image.list >/dev/null; then exit 1; fi
for file in sample.PY test.pyw requirements-dev.txt setup.cfg x.whl pyproject.toml; do
    touch "$file"
    git add "$file"
    if bash "$gate" 2>/dev/null; then exit 1; fi
    git rm -qf "$file"
done
printf 'Command::new("%s%s")\n' py thon3 > build.rs
git add build.rs
if bash "$gate" >/dev/null; then exit 1; fi

for literal in "run('%s%s.exe')" "ok;%s%s3 -V"; do
    printf "$literal\n" py thon > build.rs
    git add build.rs
    if bash "$gate" >/dev/null; then exit 1; fi
done
echo 'fn main() {}' > build.rs
git add build.rs
touch clean
zip -q clean.zip clean
bash "$gate" /bin/true clean.zip
for leaf in "py""thon.exe" "py""thon312.dll" "lib""python.so"; do
    touch "$leaf"
    zip -q bad.zip "$leaf"
    if bash "$gate" /bin/true bad.zip >/dev/null; then exit 1; fi
    rm bad.zip
done
