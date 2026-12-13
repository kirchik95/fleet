#!/bin/bash
# Keep the deployed directory limited to product assets and public demo screenshots.
set -euo pipefail
cd "$(dirname "$0")"
out=../dist/landing
mkdir -p "$out/screens/ru" "$out/screens/en" "$out/fonts"
cp index.html fleet.svg machines.svg fleet.css fleet.js "$out/"
cp fonts/*.woff2 fonts/*-OFL.txt "$out/fonts/"
for language in ru en; do
  src=../docs/screenshots
  if [[ "$language" == ru ]]; then src="$src/ru"; fi
  for frame in main-dark main-light map-dark map-light run-task run-task-light monitoring monitoring-light; do
    cp "$src/$frame.png" "$out/screens/$language/"
  done
done
printf 'Built %s/index.html\n' "$(cd "$out" && pwd)"
