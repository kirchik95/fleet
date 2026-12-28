# Upgrade Fleet

On Fleet 0.8.0 and later, open **Settings → Updates** in the app, or follow [the commands for an update](../../../docs/fleet-settings.md#update-fleet). For 0.7.0 or earlier, install the archive for your computer from the [quick start](../../../docs/quick-start.md).

The [changelog](../../../CHANGELOG.md) lists what changed in each release.

## Keep your agent instructions

Run `fleet skill status --json` to check the installed guide. If the state is `outdated`, run `fleet skill sync`. Fleet keeps your `LOCAL.md` file.

If the state is `custom` and `local=false`, run `fleet skill migrate`. Fleet backs up the old guide and copies it to `LOCAL.md`. Keep your personal rules there. If `LOCAL.md` already exists, [follow the manual merge steps](../../../README.md#the-remote-hosts-skill).

The detailed notes for each version exist only in Russian: [Переход на новую версию](https://kirchik95.github.io/fleet/docs/ru/upgrade/).
