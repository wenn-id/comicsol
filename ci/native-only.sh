#!/usr/bin/env bash
# Run at the repository root. Also accepts a candidate binary and ZIP.
set -euo pipefail
export LC_ALL=C
forbidden='(^|/)(__pycache__|\.venv|venv|[^/]+\.egg-info)(/|$)|\.(py[wioc]?|whl|egg|pyz|pyd)$|(^|/)(pyproject\.toml|setup\.cfg|requirements[^/]*\.txt|pipfile(\.lock)?|poetry\.lock|uv\.lock|tox\.ini|\.?pytest\.ini|pyvenv\.cfg)$'
reject_paths() {
    local path
    shopt -s nocasematch
    while IFS= read -r -d '' path; do
        if [[ $path =~ $forbidden ]]; then
            printf 'Forbidden distribution input %q\n' "$path" >&2
            return 1
        fi
    done
}
git ls-files -z | reject_paths
# Code and active tooling, including subprocess literals and interpreter shebangs.
pattern='(^#!.*|(^|[[:space:]/"=(]))(python(w|[23](\.[0-9]+)?)?|pip[23]?|pytest|pipx|poetry)([[:space:]"<>)]|$)|setup-python|[Pp]y[Oo]3|libpython|Py_Initialize|find_package\(Python'
if git grep -InE "$pattern" -- '*.rs' '*.toml' '*.lock' '*.c' '*.cpp' '*.sh' '*.ps1' '*.cmake' '*CMakeLists.txt' '*.yml' '*.yaml' '*Dockerfile*' ':!ci/native-only.sh'; then
    exit 1
else
    test "$?" = 1
fi
if [[ ${1:-} == --container-list ]]; then
    test -s "$2"
    tr "\n" "\0" <"$2" | reject_paths
    if grep -Ei "(^|/)(python[0-9.]*|pip[0-9.]*)$|libpython" "$2"; then exit 1; else test "$?" = 1; fi
    exit 0
fi
if [[ $# != 0 ]]; then
    unzip -Z1 "$2" | tr '\n' '\0' | reject_paths
    libs=$(readelf -d "$1")
    if grep -qi python <<<"$libs"; then exit 1; fi
    symbols=$(nm -u "$1")
    if grep -Eq ' U _?Py[A-Za-z]+_' <<<"$symbols"; then exit 1; fi
fi
