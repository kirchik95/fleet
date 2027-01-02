# Upgrade Fleet

On Fleet 0.8.0 and later, open **Settings → Updates** in the app, or follow [the commands for an update](../../../docs/fleet-settings.md#update-fleet). For 0.7.0 or earlier, install the archive for your computer from the [quick start](../../../docs/quick-start.md).

The [changelog](../../../CHANGELOG.md) lists what changed in each release.

## From 0.36.1 to 0.37.0

Update the app and CLI together. You can keep your worker agents and settings. Running jobs continue on the workers.

If your project uses [images](../../../docs/operations.md#project-images), check their input files. Fleet stops the job with exit code `2` if it cannot read an input file or directory, or if a name has a line break. Before, Fleet skipped such files and could use an old image.

## From 0.36.0 to 0.36.1

Update the app and CLI together. You can keep your worker agents and settings. Running jobs continue on the workers.

If a worker stops answering during a copy, the command now fails after about a minute instead of an hour. The limit depends on `ServerAliveCountMax` in your SSH config. If you share SSH connections, [check their settings](../../../docs/operations.md#optional-ssh-connection-reuse).

## From 0.35.1 to 0.36.0

Update the app and CLI together. You can keep your settings. Running jobs continue on the workers.

To copy large projects faster on macOS workers, [update their agents](../../../docs/worker-agent.md#upgrade-or-stop). With older agents Fleet copies files as before.

Check scripts that call `fleet kill JOB_ID` without a worker. If the job is not in the local history, Fleet needs an answer from every worker. If one stays silent, Fleet stops nothing and prints the command with the worker name. Use `fleet kill HOST JOB_ID` to avoid this.

If a worker is unreachable, `fleet status --json` and `fleet jobs --json` can return the error of the last attempt by the daemon. The field `last_try_s` gives its age in seconds. Run `fleet status --direct` for a new check.

## From 0.35.0 to 0.35.1

Update the app and CLI together. You can keep your worker agents and settings. Running jobs continue on the workers.

The fixes for the local daemon take effect after it restarts. An update through the app or `fleet update` restarts it for you.

## From 0.34.0 to 0.35.0

Update the app and CLI together. You can keep your worker agents and settings. Running jobs continue on the workers. Use `fleet wait HOST JOB_ID` to check a job after the update.

Check **Confidence** in **New Task** or run [`fleet predict`](../../../docs/commands.md#fleet-predict). Confidence depends on the number and spread of comparable timings. Fleet can adjust sync estimates when transfer speeds change consistently. Jobs that use the Cargo cache or container images may need fresh runs with matching cache signals.

Open [**Statistics → Analytics**](../../../docs/fleet-settings.md#forecast-accuracy) or run `fleet stats` to check forecast errors. Fleet also compares **Auto** with accepted recommendations for comparable jobs on different workers up to 24 hours apart. The rules for automatic selection stay the same.

## Keep your agent instructions

Run `fleet skill status --json` to check the installed guide. If the state is `outdated`, run `fleet skill sync`. Fleet keeps your `LOCAL.md` file.

If the state is `custom` and `local=false`, run `fleet skill migrate`. Fleet backs up the old guide and copies it to `LOCAL.md`. Keep your personal rules there. If `LOCAL.md` already exists, [follow the manual merge steps](../../../README.md#the-remote-hosts-skill).

The detailed notes for each version exist only in Russian: [Переход на новую версию](https://kirchik95.github.io/fleet/docs/ru/upgrade/).
