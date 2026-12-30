//! A lost connection or a killed client must not cost the data that has already arrived.
use super::*;
use std::os::unix::fs::MetadataExt;

const SIZE: u64 = 12_000_000;

/// The real rsync. Its log shows how many bytes it received. Its worker side leaves the PID
/// and can be slow enough to interrupt it.
fn slow_rsync(p: &Pool) -> PathBuf {
    let shim = p.root().join("bin/slow-rsync");
    let log = p.root().join("rsync.log");
    executable(
        &shim,
        &format!(
            "#!/bin/sh\n[ \"$1\" = --version ] && exec rsync --version\n\
             exec rsync --stats \"$@\" > '{}'\n",
            log.display()
        ),
    );
    let ssh = include_str!("../fixtures/ssh.sh").replace(
        "exec /bin/sh",
        r#"case "$*" in "rsync --server --sender "*)
  echo $$ > "$FLEET_FAKE_ROOT/sender"
  shift 3
  [ -f "$FLEET_FAKE_ROOT/slow" ] && set -- --bwlimit=4000 "$@"
  exec rsync --server --sender "$@" ;;
esac
exec /bin/sh"#,
    );
    executable(&p.root().join("ssh"), &ssh);
    shim
}

fn received(p: &Pool) -> u64 {
    let log = fs::read_to_string(p.root().join("rsync.log")).unwrap();
    let count = log.split("received ").nth(1).unwrap();
    let digits = count.split_whitespace().next().unwrap().replace(',', "");
    digits.parse().unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn an_interrupted_pull_continues_with_the_received_data() {
    let p = Pool::new();
    let rsync = slow_rsync(&p);
    let id = p.launch(&format!(
        "cd \"$FLEET_OUT\"; mkdir a; echo small > a/first; chmod 755 a/first; \
         head -c {SIZE} /dev/urandom > big"
    ));
    p.raw(&["wait", "w1", &id], 0);
    let source = p.state().join("out").join(&id);
    let parent = p.root().join("fleet-out/w1");
    let pull = || {
        let mut c = p.cmd(CLI);
        c.env("FLEET_RSYNC", &rsync)
            .args(["--json", "pull", "w1", &id])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    };
    let slow = p.root().join("workers/slow");
    for cut in ["connection", "client", "all"] {
        fs::write(&slow, "").unwrap();
        let mut child = pull().spawn().unwrap();
        // More than half of the file has arrived, also under a temporary name of rsync.
        eventually(|| {
            let dir = parent.join(names(&parent).pop()?);
            let part = names(&dir).into_iter().find(|name| name.contains("big"))?;
            let size = dir.join(part).metadata().ok()?.len();
            (size > SIZE / 2).then_some(())
        });
        let sender = fs::read_to_string(p.root().join("workers/sender")).unwrap();
        if cut != "connection" {
            child.kill().unwrap();
        }
        if cut != "client" {
            let kill = Command::new("kill").arg(sender.trim()).status().unwrap();
            assert!(kill.success(), "{cut}");
        }
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success());
        assert!(!parent.join(&id).exists(), "{cut}: unverified files");
        if cut == "connection" {
            let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(answer["stage"], "pull");
        } else if cut == "all" {
            // The rsync of the client ends a moment after its worker side.
            let dir = parent.join(names(&parent).pop().unwrap());
            eventually(|| fs::File::open(&dir).unwrap().try_lock().ok());
        }
        fs::remove_file(&slow).unwrap();
        let output = pull().output().unwrap();
        assert!(output.status.success(), "{cut}: {output:?}");
        if cut == "client" {
            // The rsync of the killed client still writes. The new pull has to work alone.
            assert!(received(&p) > SIZE, "{cut}: {}", received(&p));
            let alive = || Command::new("kill").args(["-0", sender.trim()]).output();
            eventually(|| (!alive().unwrap().status.success()).then_some(()));
        } else {
            assert!(received(&p) < SIZE / 2, "{cut}: {}", received(&p));
        }
        let target = parent.join(&id);
        assert_eq!(names(&target), ["a", "big", "result.json"]);
        assert_eq!(names(&target.join("a")), ["first"]);
        assert!(fs::read(target.join("big")).unwrap() == fs::read(source.join("big")).unwrap());
        let info = |dir: &Path| {
            let info = dir.join("a/first").metadata().unwrap();
            (info.mode(), info.mtime())
        };
        assert_eq!(info(&target), info(&source));
        if cut != "client" {
            assert_eq!(names(&parent), [id.as_str()]);
        }
        fs::remove_dir_all(&parent).unwrap();
    }
}
