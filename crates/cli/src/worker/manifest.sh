STATE="$HOME/.local/state/fleet"
JOB_ID=@@q_jid@@
RESF="$STATE/results/$JOB_ID.json"
OUTD="$STATE/out/$JOB_ID"
if [ -f "$RESF" ]; then
  cat "$RESF"
  exit 0
fi
if [ -d "$OUTD" ]; then
  python3 - "$JOB_ID" "$OUTD" <<'__FLEET_PULL_SCAN__'
import hashlib, json, os, sys
job_id, out_dir = sys.argv[1], sys.argv[2]
artifacts = []
for root, dirnames, filenames in os.walk(out_dir, followlinks=False):
    dirnames[:] = sorted(d for d in dirnames if not os.path.islink(os.path.join(root, d)))
    for fn in sorted(filenames):
        full = os.path.join(root, fn)
        if os.path.islink(full) or not os.path.isfile(full):
            continue
        rel = os.path.relpath(full, out_dir).replace(os.sep, "/")
        h = hashlib.sha256()
        size = 0
        with open(full, "rb") as fp:
            while True:
                chunk = fp.read(65536)
                if not chunk:
                    break
                h.update(chunk)
                size += len(chunk)
        artifacts.append({"path": rel, "size": size, "sha256": h.hexdigest()})
print(json.dumps({"schema_version": 1, "id": job_id, "out_dir": out_dir, "artifacts": artifacts}, ensure_ascii=False))
__FLEET_PULL_SCAN__
  exit 0
fi
echo "NOT_FOUND" >&2
exit 2
