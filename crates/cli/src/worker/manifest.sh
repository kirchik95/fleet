STATE="$HOME/.local/state/fleet"
JOB_ID=@@q_jid@@
RESF="$STATE/results/$JOB_ID.json"
OUTD="$STATE/out/$JOB_ID"
if [ -f "$RESF" ]; then
  cat "$RESF"
  exit 0
fi
if [ -d "$OUTD" ]; then
  files=$(fl_artifacts "$OUTD") || { echo "Cannot hash artifacts" >&2; exit 1; }
  printf '{"schema_version":1,"id":"%s","out_dir":"%s","artifacts":%s}\n' "$JOB_ID" "$OUTD" "$files"
  exit 0
fi
echo "NOT_FOUND" >&2
exit 2
