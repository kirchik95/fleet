//! How the files of a job get from the worker to the client.
use super::*;

#[test]
fn a_link_in_place_of_a_directory_on_the_worker_stops_the_pull() {
    let p = Pool::new();
    // The same bytes, so the hash alone does not notice the change.
    let other = p.root().join("workers/other");
    fs::create_dir_all(other.join("d")).unwrap();
    for name in ["x", "d/x"] {
        fs::write(other.join(name), "same\n").unwrap();
    }
    let cmd = "cd \"$FLEET_OUT\"; mkdir d \"$(printf 'e\\nf')\"; echo same > d/x; \
               echo same > \"$(printf 'e\\nf')/x\"; ln -s d latest; ln -s d/x file";
    for change in ["none", "d", "e\nf", "."] {
        let id = p.launch(cmd);
        p.raw(&["wait", "w1", &id], 0);
        let out = p.state().join("out").join(&id);
        match change {
            "none" => {}
            "." => {
                fs::create_dir_all(other.join("e\nf")).unwrap();
                fs::write(other.join("e\nf/x"), "same\n").unwrap();
                fs::remove_dir_all(&out).unwrap();
                symlink(&other, &out).unwrap();
            }
            dir => {
                fs::remove_dir_all(out.join(dir)).unwrap();
                symlink(&other, out.join(dir)).unwrap();
            }
        }
        // Links that the manifest does not need stay on the worker and change nothing.
        let answer = p.get(&["pull", "w1", &id], i32::from(change != "none"));
        let files = p.root().join("fleet-out/w1");
        assert_eq!(files.join(&id).exists(), change == "none", "{answer}");
        if change == "none" {
            assert_eq!(answer["files"], 2);
            assert!(files.join(&id).join("latest").symlink_metadata().is_err());
        } else {
            let error = answer["error"].as_str().unwrap();
            assert!(error.starts_with("Refusing a link"), "{change:?}: {error}");
            assert_eq!(fs::read_dir(files).unwrap().count(), 1, "{change:?}");
        }
    }
}
