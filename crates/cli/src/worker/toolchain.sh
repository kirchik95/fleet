export PATH="$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
CFG="$HOME/.config/mise/config.toml"
if command -v mise >/dev/null 2>&1; then
  echo "MISE=$(mise --version 2>/dev/null | head -n 1)"
else
  echo "MISE=__MISSING__"
fi
if [ -f "$CFG" ]; then
  echo "CFG_BEGIN"
  cat "$CFG"
  echo
  echo "CFG_END"
fi
if command -v mise >/dev/null 2>&1 && [ -f "$CFG" ]; then
  cd "$HOME" || exit 0
  echo "MISSING_BEGIN"
  if mise ls --missing 2>/dev/null; then echo "MISSING_END"; else echo "MISSING_FAILED"; fi
fi
