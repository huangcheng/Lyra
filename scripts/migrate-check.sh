#!/usr/bin/env bash
# Validate every migration, including hand-created files, before running tests.
set -euo pipefail
cd "$(dirname "$0")/.."
export LC_ALL=C
shopt -s nullglob

errors=0
fail() { echo "FAIL: $*"; errors=$((errors + 1)); }

for dir in sqlite postgres mysql; do
  expected=1
  files=(backend/migrations/"$dir"/*.sql)
  if [ "${#files[@]}" -eq 0 ]; then
    fail "$dir: missing migrations"
    continue
  fi
  for file in "${files[@]}"; do
    name=${file##*/}
    if [[ ! "$name" =~ ^([0-9]{4})_[a-z0-9_]+\.(up|down)\.sql$ ]]; then
      fail "$dir: invalid filename $name"
      continue
    fi
    version=$((10#${BASH_REMATCH[1]}))
    if [[ "$name" == *.up.sql ]]; then
      [ "$version" -eq "$expected" ] || fail "$dir: expected version $expected, found $name"
      expected=$((version + 1))
      [ -f "${file%.up.sql}.down.sql" ] || fail "$dir: missing reverse migration for $name"
    else
      [ -f "${file%.down.sql}.up.sql" ] || fail "$dir: missing forward migration for $name"
    fi
    if grep -Eq 'TODO: (write|reverse)' "$file" || [ ! -s "$file" ]; then
      fail "$dir: unfilled migration $name"
    fi
    # Check both directions so an extra migration in any dialect fails.
    if [ "$dir" = sqlite ]; then
      for target in postgres mysql; do
        [ -f "backend/migrations/$target/$name" ] || fail "$target: missing $name"
      done
    else
      [ -f "backend/migrations/sqlite/$name" ] || fail "sqlite: missing $name"
    fi
  done
done

if [ "$errors" -gt 0 ]; then
  echo "$errors migration problem(s) found."
  exit 1
fi
echo "OK: $((expected - 1)) migrations paired across SQLite, PostgreSQL and MySQL."
