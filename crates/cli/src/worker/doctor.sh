export PATH="$HOME/.local/share/mise/shims:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.rbenv/shims:$HOME/.bun/bin:$PATH"
if command -v node >/dev/null 2>&1; then V="$(node -v 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "node" "$V"; else printf "%s=__MISSING__\n" "node"; fi
if command -v yarn >/dev/null 2>&1; then V="$(yarn -v 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "yarn" "$V"; else printf "%s=__MISSING__\n" "yarn"; fi
if command -v pnpm >/dev/null 2>&1; then V="$(pnpm -v 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "pnpm" "$V"; else printf "%s=__MISSING__\n" "pnpm"; fi
if command -v bun >/dev/null 2>&1; then V="$(bun --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "bun" "$V"; else printf "%s=__MISSING__\n" "bun"; fi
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
# Evidence for catalog labels: yes, no, or unknown when another program may provide it.
# Read-only. Nothing here leaves the worker.
os=$(uname -s); case "$os" in Darwin) os=macos;; Linux) os=linux;; esac
arch=$(uname -m); case "$arch" in aarch64) arch=arm64;; amd64) arch=x86_64;; esac
printf 'label_os=%s\nlabel_arch=%s\n' "$os" "$arch"
port() { command -v nc >/dev/null 2>&1 && nc -z -w 2 127.0.0.1 "$1" >/dev/null 2>&1; }
server=; client=pg_isready
for d in /opt/homebrew/opt/postgresql*/bin /usr/local/opt/postgresql*/bin /usr/lib/postgresql/*/bin; do
  if [ -x "$d/postgres" ]; then server=$d; [ ! -x "$d/pg_isready" ] || client=$d/pg_isready; fi
done
if "$client" -q -h 127.0.0.1 -t 2 >/dev/null 2>&1; then
  if [ -n "$server" ]; then echo label_pg=yes; else echo label_pg=unknown; fi
elif port 5432; then echo label_pg=unknown; else echo label_pg=no; fi
if [ "$(redis-cli -h 127.0.0.1 ping 2>/dev/null)" = PONG ]; then
  if command -v redis-server >/dev/null 2>&1; then echo label_redis=yes; else echo label_redis=unknown; fi
elif port 6379; then echo label_redis=unknown; else echo label_redis=no; fi
if command -v kubectl >/dev/null 2>&1 && [ -n "$(kubectl config current-context 2>/dev/null)" ]; then echo label_k8s=yes; else echo label_k8s=no; fi
browser=no
for d in "$HOME"/.cache/ms-playwright/chromium* "$HOME"/Library/Caches/ms-playwright/chromium*; do [ ! -d "$d" ] || browser=yes; done
if [ "$browser" = no ] && docker images --format '{{.Repository}}' 2>/dev/null | grep -qi playwright; then browser=unknown; fi
echo "label_playwright=$browser"
