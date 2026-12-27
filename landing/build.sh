#!/bin/bash
# Keep the deployed directory limited to product assets and public demo screenshots.
set -euo pipefail
cd "$(dirname "$0")"
out=../dist/landing
version=$(awk -F '"' '/^version = "/ { print $2; exit }' ../Cargo.toml)
grep -Fq "const version = '$version';" fleet.js
grep -Fq "fleet.css?v=$version" index.html
if [[ ! -x docs/node_modules/.bin/astro || docs/package-lock.json -nt docs/node_modules/.package-lock.json ]]; then
  (cd docs && npm ci --ignore-scripts --no-audit --no-fund)
fi
mkdir -p "$out/changelog" "$out/screens/ru" "$out/screens/en" "$out/fonts"
cp index.html fleet.svg machines.svg fleet.css fleet.js "$out/"
awk -v version="$version" -f changelog.awk ../CHANGELOG.ru.md ../CHANGELOG.md index.html changelog.html > "$out/changelog/index.html"
cp changelog.css changelog.js "$out/changelog/"
cp fonts/*.woff2 fonts/*-OFL.txt "$out/fonts/"
for language in ru en; do
  src=../docs/screenshots
  if [[ "$language" == ru ]]; then src="$src/ru"; fi
  for frame in main-dark main-light map-dark map-light run-task run-task-light monitoring monitoring-light menu-bar-popover-light; do
    cp "$src/$frame.png" "$out/screens/$language/"
  done
done
# The documentation needs the pages above: its last step checks the links between them.
(cd docs && ASTRO_TELEMETRY_DISABLED=1 npm run --silent build)
printf 'Built %s/index.html\n' "$(cd "$out" && pwd)"
