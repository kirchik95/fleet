export PATH="$HOME/.local/share/mise/shims:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.rbenv/shims:$HOME/.bun/bin:$PATH"
if command -v node >/dev/null 2>&1; then V="$(node -v 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "node" "$V"; else printf "%s=__MISSING__\n" "node"; fi
if command -v yarn >/dev/null 2>&1; then V="$(yarn -v 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "yarn" "$V"; else printf "%s=__MISSING__\n" "yarn"; fi
if command -v pnpm >/dev/null 2>&1; then V="$(pnpm -v 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "pnpm" "$V"; else printf "%s=__MISSING__\n" "pnpm"; fi
if command -v bun >/dev/null 2>&1; then V="$(bun --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "bun" "$V"; else printf "%s=__MISSING__\n" "bun"; fi
if command -v python3 >/dev/null 2>&1; then V="$(python3 --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "python3" "$V"; else printf "%s=__MISSING__\n" "python3"; fi
if command -v uv >/dev/null 2>&1; then V="$(uv --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "uv" "$V"; else printf "%s=__MISSING__\n" "uv"; fi
if command -v ruby >/dev/null 2>&1; then V="$(ruby -v 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "ruby" "$V"; else printf "%s=__MISSING__\n" "ruby"; fi
if command -v bundle >/dev/null 2>&1; then V="$(bundle -v 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "bundle" "$V"; else printf "%s=__MISSING__\n" "bundle"; fi
if command -v cargo >/dev/null 2>&1; then V="$(cargo --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "cargo" "$V"; else printf "%s=__MISSING__\n" "cargo"; fi
if command -v rg >/dev/null 2>&1; then V="$(rg --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "rg" "$V"; else printf "%s=__MISSING__\n" "rg"; fi
if command -v jq >/dev/null 2>&1; then V="$(jq --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "jq" "$V"; else printf "%s=__MISSING__\n" "jq"; fi
if command -v git >/dev/null 2>&1; then V="$(git --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "git" "$V"; else printf "%s=__MISSING__\n" "git"; fi
if command -v rsync >/dev/null 2>&1; then V="$(rsync --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "rsync" "$V"; else printf "%s=__MISSING__\n" "rsync"; fi
if command -v docker >/dev/null 2>&1; then V="$(docker --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "docker" "$V"; else printf "%s=__MISSING__\n" "docker"; fi
if command -v psql >/dev/null 2>&1; then V="$(psql --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "psql" "$V"; else printf "%s=__MISSING__\n" "psql"; fi
if command -v redis-cli >/dev/null 2>&1; then V="$(redis-cli --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "redis-cli" "$V"; else printf "%s=__MISSING__\n" "redis-cli"; fi
if command -v gh >/dev/null 2>&1; then V="$(gh --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "gh" "$V"; else printf "%s=__MISSING__\n" "gh"; fi
if command -v glab >/dev/null 2>&1; then V="$(glab --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "glab" "$V"; else printf "%s=__MISSING__\n" "glab"; fi
if command -v docker >/dev/null 2>&1; then docker info >/dev/null 2>&1 && echo "docker_daemon=up" || echo "docker_daemon=down"; else echo "docker_daemon=none"; fi
