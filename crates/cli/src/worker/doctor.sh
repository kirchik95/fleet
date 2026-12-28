export PATH="$HOME/.local/share/mise/shims:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.rbenv/shims:$HOME/.bun/bin:$PATH"
for t in node yarn pnpm bun uv ruby bundle cargo rg jq git rsync docker psql redis-cli gh glab; do
  if command -v "$t" >/dev/null 2>&1; then V="$("$t" --version 2>&1 | head -n 1 | tr "\n" " ")"; printf "%s=%s\n" "$t" "$V"; else printf "%s=__MISSING__\n" "$t"; fi
done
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
