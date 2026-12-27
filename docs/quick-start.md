# Quick start

[Overview](../README.md) · [Commands](commands.md) · [Running jobs](operations.md) · [Русский](quick-start.ru.md)

Connect a second computer over SSH and run your first command on it. You start commands on a Mac with Apple Silicon or on a Linux x86-64 PC. The computer that runs them is called a worker. It can be a Linux or macOS machine.

An AI agent can do these steps for you. Copy [the instructions](https://kirchik95.github.io/fleet/#quick-start) into Claude Code, Codex or another agent with terminal access.

## 1. Check SSH

Replace `linux-box` with the SSH alias or `user@host` of the worker.

```sh
ssh -o BatchMode=yes linux-box uname -s
```

The command must print `Linux` or `Darwin` without asking for a password. If it fails with `Permission denied`, run `ssh-copy-id linux-box` once. On a Mac worker, first turn on **System Settings → General → Sharing → Remote Login**.

Both computers need rsync. The worker also needs Bash and either `sha256sum` or `shasum`. macOS includes all of them. On Debian or Ubuntu, install rsync with `sudo apt install rsync`.

## 2. Install Fleet

The commands download the archive, check it and start the installer. If the check fails, nothing is installed.

**macOS 14 or later, Apple Silicon**

```sh
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.22.0/fleet-0.22.0-macos-arm64.zip
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.22.0/SHA256SUMS
shasum -a 256 --ignore-missing -c SHA256SUMS &&
  unzip -q fleet-0.22.0-macos-arm64.zip &&
  cd fleet-0.22.0-macos-arm64 &&
  ./install.sh --from-dist --app --skill
```

**Linux x86-64 with glibc 2.39 or later, for example Ubuntu 24.04**

```sh
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.22.0/fleet-0.22.0-linux-x86_64.tar.gz
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.22.0/SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS &&
  tar -xzf fleet-0.22.0-linux-x86_64.tar.gz &&
  cd fleet-0.22.0-linux-x86_64 &&
  ./install.sh --from-dist --skill
```

`--app` installs the Mac app Fleet Next Live. Apple has not notarized it. `--skill` installs [the rules for AI agents](../skill/SKILL.md). You can leave out both.

Check the result with `fleet --version`. If the shell does not find `fleet`, add `~/.local/bin` to `PATH`.

<details>
<summary>Build from source</summary>

Install stable Rust and run the commands below. On macOS, add `--app --skill` to include the app and the rules for AI agents.

```sh
git clone https://github.com/kirchik95/fleet.git
cd fleet
./install.sh
```

</details>

## 3. Add the worker

The installer creates `~/.config/fleet/hosts.json` with two sample machines. Replace them with your own. In the Mac app, use **Settings → Machines**.

```json
[
  {
    "name": "builder",
    "ssh": "linux-box",
    "os": "linux",
    "max_jobs": 2,
    "capabilities": ["linux", "docker"]
  }
]
```

- `name` is the name for Fleet commands.
- `ssh` is the address from step 1.
- `max_jobs` is the number of jobs that may run at the same time.
- `capabilities` are labels. `fleet run --need docker` accepts only a machine with the label `docker`.

[All fields of the catalog](../hosts.example.json)

## 4. Run a command

```sh
fleet status --direct
fleet run -- uname -sm
```

The first command shows the load of the worker. The second one runs a job there and prints its output and exit code.

```text
[fleet] builder 192952-uname--sm-207d6992
Linux x86_64
[fleet] 192952-uname--sm-207d6992 exit=0
```

`builder` is the worker. The text after it is the identifier of the job.

## 5. Run the tests of your project

Open the directory of your project. Replace `cargo test` with your own command. The worker needs the tools of the project, such as Cargo or Node.

```sh
fleet run --sync --dry-run -- cargo test
fleet run --sync -- cargo test
```

The first command only shows the worker and the files to copy. The second one copies the project and runs the tests. Fleet leaves out `.git`, `.env` files and private keys. In a Git project it also leaves out ignored files.

Without `--host`, Fleet picks a free machine from your list. Once the job has started, it keeps running if your laptop goes to sleep.

## What to read next

| Goal | Page |
| --- | --- |
| Run several jobs at once or in the background | [Running jobs](operations.md) |
| Find a command or an option | [Commands](commands.md) |
| Let AI agents share the machines | [AI agents and workers](infrastructure.md) |
| Watch machines and logs in the Mac app | [Mac app](fleet-settings.md) |
| Get live readings from the workers | [Monitoring](monitoring.md) |
