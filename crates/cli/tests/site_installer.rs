//! `landing/install.sh`, the script behind `curl … | sh`, with a local release and a fake system.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const SCRIPT: &str = include_str!("../../../landing/install.sh");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAC: [(&str, &str); 2] = [("uname -s", "Darwin"), ("uname -m", "arm64")];
const LINUX: [(&str, &str); 2] = [("uname -s", "Linux"), ("uname -m", "x86_64")];

struct Computer(tempfile::TempDir);
impl Computer {
    /// A computer that answers these commands, and a release with a stub of the real installer.
    fn new(answers: &[(&str, &str)]) -> Self {
        let computer = Self(tempfile::tempdir().unwrap());
        let root = computer.0.path();
        for folder in ["bin", "home", "work"] {
            fs::create_dir(root.join(folder)).unwrap();
        }
        let answers: String = [
            ("sw_vers -productVersion", "15.1"),
            ("getconf GNU_LIBC_VERSION", "glibc 2.39"),
            ("sysctl -n hw.optional.arm64", "0"),
        ]
        .iter()
        .chain(answers)
        .rev()
        .map(|(command, answer)| format!("  '{command}') echo '{answer}' ;;\n"))
        .collect();
        for program in ["uname", "sw_vers", "getconf", "sysctl"] {
            let script =
                format!("#!/bin/sh\ncase \"{program} $*\" in\n{answers}  *) exit 1 ;;\nesac\n");
            computer.program(program, &script);
        }
        // The archives of the test are tar files, because Linux machines can lack zip.
        computer.program("unzip", "#!/bin/sh\nexec tar -xf \"$2\"\n");
        let release = root.join(format!("v{VERSION}"));
        fs::create_dir(&release).unwrap();
        let mut sums = String::new();
        for (platform, suffix) in [("linux-x86_64", "tar.gz"), ("macos-arm64", "zip")] {
            let name = format!("fleet-{VERSION}-{platform}");
            let folder = root.join("work").join(&name);
            fs::create_dir(&folder).unwrap();
            let stub = "#!/bin/sh\necho \"$PWD\" > \"$HOME/folder\"\necho \"$*\" > \"$HOME/arguments\"\ncat >> \"$HOME/arguments\"\n";
            fs::write(folder.join("install.sh"), stub).unwrap();
            fs::set_permissions(folder.join("install.sh"), PermissionsExt::from_mode(0o755))
                .unwrap();
            let archive = release.join(format!("{name}.{suffix}"));
            let mut tar = Command::new("tar");
            tar.arg(if suffix == "zip" { "-cf" } else { "-czf" });
            let made = tar.arg(&archive).arg(&name).current_dir(root.join("work"));
            assert!(made.status().unwrap().success());
            let digest = Sha256::digest(fs::read(&archive).unwrap());
            let digest: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
            sums += &format!("{digest}  {name}.{suffix}\n");
        }
        fs::write(release.join("SHA256SUMS"), sums).unwrap();
        computer
    }

    fn program(&self, name: &str, script: &str) {
        let path = self.0.path().join("bin").join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, PermissionsExt::from_mode(0o755)).unwrap();
    }

    /// Send a script to `sh` the way `curl … | sh -s -- OPTIONS` does.
    fn pipe(&self, script: &str, options: &[&str], version: Option<&str>) -> Output {
        let root = self.0.path();
        let mut command = Command::new("/bin/sh");
        command.args(["-s", "--"]).args(options).env_clear();
        command.env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("bin").display()),
        );
        command.env("HOME", root.join("home")).env("TMPDIR", root);
        command.env("FLEET_DOWNLOADS", format!("file://{}", root.display()));
        if let Some(version) = version {
            command.env("FLEET_VERSION", version);
        }
        let pipes = command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = pipes.stderr(Stdio::piped()).spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    /// What the installer of the archive received.
    fn arguments(&self) -> Option<String> {
        fs::read_to_string(self.0.path().join("home/arguments")).ok()
    }

    fn refuses(&self, options: &[&str], reason: &str) {
        let output = self.pipe(SCRIPT, options, None);
        let message = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{message}");
        assert!(message.contains(reason), "{reason:?} is not in {message:?}");
        assert_eq!(self.arguments(), None);
    }
}

#[test]
fn manual_downloads_point_to_the_same_release_as_the_installer() {
    let base = format!("https://github.com/kirchik95/fleet/releases/download/v{VERSION}");
    for (name, guide) in [
        ("README.md", include_str!("../../../README.md")),
        ("README.ru.md", include_str!("../../../README.ru.md")),
        (
            "quick-start.md",
            include_str!("../../../docs/quick-start.md"),
        ),
        (
            "quick-start.ru.md",
            include_str!("../../../docs/quick-start.ru.md"),
        ),
    ] {
        for asset in [
            format!("fleet-{VERSION}-macos-arm64.zip"),
            format!("fleet-{VERSION}-linux-x86_64.tar.gz"),
            "SHA256SUMS".to_owned(),
        ] {
            let url = format!("{base}/{asset}");
            assert!(guide.contains(&url), "{name} is missing {url}");
        }
    }
}

#[test]
fn each_system_gets_its_archive_and_the_chosen_parts() {
    for (system, options, expected) in [
        (MAC, &[][..], "--from-dist --app --skill\n"),
        (MAC, &["--no-app"], "--from-dist --skill\n"),
        (MAC, &["--no-app", "--no-skill"], "--from-dist\n"),
        (LINUX, &[], "--from-dist --skill\n"),
        (LINUX, &["--no-skill"], "--from-dist\n"),
    ] {
        let computer = Computer::new(&system);
        let output = computer.pipe(SCRIPT, options, None);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(computer.arguments().as_deref(), Some(expected));
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(text.contains(&format!("Downloading Fleet {VERSION}")));
        assert!(text.contains("Add the command to PATH"));
        // The unpacked archive does not stay on the computer.
        let folder = fs::read_to_string(computer.0.path().join("home/folder")).unwrap();
        assert!(!Path::new(folder.trim()).exists());
    }
}

#[test]
fn a_wrong_checksum_stops_before_the_installer() {
    let computer = Computer::new(&LINUX);
    let release = computer.0.path().join(format!("v{VERSION}"));
    let archive = release.join(format!("fleet-{VERSION}-linux-x86_64.tar.gz"));
    let mut file = fs::OpenOptions::new().append(true).open(archive).unwrap();
    file.write_all(b"x").unwrap();
    computer.refuses(&[], "the checksum of");
    fs::write(release.join("SHA256SUMS"), "").unwrap();
    computer.refuses(&[], "SHA256SUMS does not list");
    fs::remove_dir_all(release).unwrap();
    computer.refuses(&[], "the download of");
}

#[test]
fn an_unsupported_computer_gets_the_reason() {
    let linux = |answer| [LINUX[0], LINUX[1], answer];
    let old = Computer::new(&linux(("getconf GNU_LIBC_VERSION", "glibc 2.35")));
    old.refuses(&[], "needs glibc 2.39 or later");
    let musl = Computer::new(&linux(("getconf GNU_LIBC_VERSION", "")));
    musl.refuses(&[], "needs glibc 2.39 or later");
    let arm = Computer::new(&linux(("uname -m", "aarch64")));
    arm.refuses(&[], "no Linux build for aarch64");
    Computer::new(&[("uname -s", "FreeBSD")]).refuses(&[], "no build for FreeBSD");

    let mac = |answer| [MAC[0], MAC[1], answer];
    let intel = Computer::new(&mac(("uname -m", "x86_64")));
    intel.refuses(&[], "no build for Intel Macs");
    let ventura = Computer::new(&mac(("sw_vers -productVersion", "13.7.1")));
    ventura.refuses(&[], "needs macOS 14 or later");
    ventura.refuses(&["--cli"], "unknown option --cli");
    assert!(ventura.pipe(SCRIPT, &["--no-app"], None).status.success());
    let rosetta = [
        MAC[0],
        ("uname -m", "x86_64"),
        ("sysctl -n hw.optional.arm64", "1"),
    ];
    let output = Computer::new(&rosetta).pipe(SCRIPT, &[], None);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn a_newer_fleet_stays_unless_the_version_is_named() {
    let computer = Computer::new(&LINUX);
    computer.program("fleet", "#!/bin/sh\necho 'fleet 99.0.0'\n");
    computer.refuses(&[], "version 99.0.0 is already installed");
    let output = computer.pipe(SCRIPT, &[], Some(VERSION));
    assert!(output.status.success(), "{output:?}");
    // The version of a release build replaces an older one.
    computer.program("fleet", "#!/bin/sh\necho 'fleet 0.9.0'\n");
    assert!(computer.pipe(SCRIPT, &[], None).status.success());
}

#[test]
fn half_of_the_script_does_nothing() {
    let computer = Computer::new(&LINUX);
    let lines: Vec<&str> = SCRIPT.lines().collect();
    assert_eq!(lines.last(), Some(&"main \"$@\""));
    for count in [lines.len() / 2, lines.len() - 1] {
        let output = computer.pipe(&lines[..count].join("\n"), &[], None);
        assert!(output.stdout.is_empty(), "{output:?}");
        assert_eq!(computer.arguments(), None);
    }
}
