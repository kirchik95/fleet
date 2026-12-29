#!/bin/bash
# Keep the deployed directory limited to product assets and public demo screenshots.
set -euo pipefail
cd "$(dirname "$0")"
out=../dist/landing
version=$(awk -F '"' '/^version = "/ { print $2; exit }' ../Cargo.toml)
grep -Fq "const version = '$version';" fleet.js
grep -Fq "fleet.css?v=$version" index.html
grep -Fxq "  latest=$version" install.sh
grep -Fq "/v$version/fleet-$version-macos-arm64.zip" ../docs/quick-start.md
grep -Fq "/v$version/fleet-$version-macos-arm64.zip" ../docs/quick-start.ru.md
if [[ ! -x docs/node_modules/.bin/astro || docs/package-lock.json -nt docs/node_modules/.package-lock.json ]]; then
  (cd docs && npm ci --ignore-scripts --no-audit --no-fund)
fi
mkdir -p "$out/changelog" "$out/fonts" "$out/machines"
cp index.html 404.html install.sh social.png fleet.svg machines.svg fleet.css fleet.js gallery.css gallery.js "$out/"
cp ../crates/app/src/views/main_window/art/{pc,studio,mini,rack}.svg "$out/machines/"
awk -v version="$version" -f changelog.awk ../CHANGELOG.ru.md ../CHANGELOG.md index.html changelog.html > "$out/changelog/index.html"
cp changelog.css changelog.js "$out/changelog/"
cp fonts/*.woff2 fonts/*-OFL.txt "$out/fonts/"
# The documentation needs the pages above: its last step checks the links between them.
(cd docs && ASTRO_TELEMETRY_DISABLED=1 npm run --silent build)
# The home page and the changelog use the WebP screenshots of the documentation.
for frame in main-dark main-light map-dark map-light run-task run-task-light monitoring monitoring-light menu-bar-popover-light \
             {workers,statistics,statistics-analytics,statistics-savings,statistics-workers,statistics-submission,worker-performance,launch-delay,why-worker,worker-forecast,map-forecast,forecast-result,measured-pick,task-template-edit,history-filters,queue-drafts,appearance,notifications,integrations,updates,command-palette,parallel-tests,task-templates,priority,queue,history,forecast,onboarding}{,-dark}; do
  for file in "$out/docs/screenshots/$frame.webp" "$out/docs/screenshots/ru/$frame.webp"; do
    [[ -f "$file" ]] || { echo "Missing $file" >&2; exit 1; }
  done
done
printf 'Built %s/index.html\n' "$(cd "$out" && pwd)"
