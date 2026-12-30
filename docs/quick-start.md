# Quick start

[Overview](../README.md) · [Commands](commands.md) · [Running jobs](operations.md) · [Русский](quick-start.ru.md)

Connect a second computer over SSH and run your first command on it. You start commands on a Mac with Apple Silicon or on a Linux x86-64 PC. The computer that runs them is called a worker. It can be a Linux or macOS machine.

An AI agent can do these steps for you. Copy [the instructions](https://kirchik95.github.io/fleet/#quick-start) into Claude Code, Codex or another agent with terminal access.

## 1. Check SSH

Replace `linux-box` with the SSH alias or `user@host` of the worker.

```sh
ssh linux-box uname -s
```

On the first connection, SSH shows the key of the worker and asks whether to continue. Compare the key and answer `yes`. Fleet cannot answer this question for you. On a Mac worker, first turn on **System Settings → General → Sharing → Remote Login**.

Now check that SSH needs no answers from you.

```sh
ssh -o BatchMode=yes linux-box uname -s
```

The command must print `Linux` or `Darwin`. If it fails, find the message in the table.

| Message | What to do |
| --- | --- |
| `Host key verification failed` | Run the first command and confirm the key. |
| `REMOTE HOST IDENTIFICATION HAS CHANGED` | The worker has another key than before. Find out why before you connect. |
| `Permission denied` | Check the user name. Run `ssh-copy-id linux-box` once. |
| `Could not resolve hostname` | Check the address and `~/.ssh/config`. |
| `Connection refused`, `Operation timed out` | Check that the machine is on and that SSH runs there. |

Both computers need rsync. The worker also needs Bash and either `sha256sum` or `shasum`. macOS includes all of them. On Debian or Ubuntu, install rsync with `sudo apt install rsync`.

## 2. Install Fleet

```sh
curl -fsSL https://kirchik95.github.io/fleet/install.sh | sh
```

The script downloads the archive for your system, compares it with `SHA256SUMS` and installs Fleet in your home folder. It needs no password. If the checksum is wrong, nothing is installed. [Read the script](../landing/install.sh)

- **macOS 14 or later, Apple Silicon.** You get the `fleet` command, the Mac app Fleet Next Live and [the rules for AI agents](../skill/SKILL.md). Apple has not notarized the app.
- **Linux x86-64 with glibc 2.39 or later, for example Ubuntu 24.04.** You get the `fleet` command and the rules for AI agents.

To install only the command, leave out the other parts.

```sh
curl -fsSL https://kirchik95.github.io/fleet/install.sh | sh -s -- --no-app --no-skill
```

Check the result with `fleet --version`. If the shell does not find `fleet`, add `~/.local/bin` to `PATH`.

<details>
<summary>Install by hand</summary>

Download the archive, check it and start the installer. You can leave out `--app` and `--skill`.

**macOS 14 or later, Apple Silicon**

```sh
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.35.1/fleet-0.35.1-macos-arm64.zip
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.35.1/SHA256SUMS
shasum -a 256 --ignore-missing -c SHA256SUMS &&
  unzip -q fleet-0.35.1-macos-arm64.zip &&
  cd fleet-0.35.1-macos-arm64 &&
  ./install.sh --from-dist --app --skill
```

**Linux x86-64 with glibc 2.39 or later, for example Ubuntu 24.04**

```sh
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.35.1/fleet-0.35.1-linux-x86_64.tar.gz
curl -fLO https://github.com/kirchik95/fleet/releases/download/v0.35.1/SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS &&
  tar -xzf fleet-0.35.1-linux-x86_64.tar.gz &&
  cd fleet-0.35.1-linux-x86_64 &&
  ./install.sh --from-dist --skill
```

</details>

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

The installer preserves your existing worker catalog. You can run your first job without a worker agent.

**With the Mac app.** On a fresh install with `--app`, Fleet prompts you to connect a worker. Click **Add machine**, enter the address from step 1 and click **Check SSH**. Review the details and save the worker. To add more workers, open **Settings → Machines**.

**CLI only, Fleet 0.33.0 or later.** Give the address from step 1. Fleet checks the machine over SSH and adds it to `~/.config/fleet/hosts.json`.

```sh
fleet hosts add linux-box --name builder
```

Fleet finds the system, the CPU, the memory and Docker by itself. `--name` is the name for Fleet commands. `--max-jobs` changes the number of jobs that may run at the same time.

**By hand.** You can also edit the file. For example, use the following catalog for one Linux worker. Fleet 0.32.0 and earlier create the file with two sample machines. Replace them with your own.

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
