// The pages of the documentation. Their only source is the Markdown files of the repository:
// first the English file, then the Russian one. A page without a Russian file shows the English
// text with a notice. MIGRATION.md is only in Russian, so `src/upgrade.md` is its English page.
export const base = '/fleet/docs';
export const repository = 'https://github.com/kirchik95/fleet';

export const groups = [
  {
    label: ['Start', 'Начало'],
    pages: [
      { slug: 'index', files: ['docs/quick-start.md', 'docs/quick-start.ru.md'], label: ['Quick start', 'Быстрый старт'] },
      { slug: 'overview', files: ['README.md', 'README.ru.md'], label: ['Overview', 'Обзор'], title: ['Overview', 'Обзор'] },
      { slug: 'commands', files: ['docs/commands.md', 'docs/commands.ru.md'], label: ['Commands', 'Команды'] },
      { slug: 'upgrade', files: ['landing/docs/src/upgrade.md', 'MIGRATION.md'], label: ['Upgrade', 'Переход на новую версию'] },
    ],
  },
  {
    label: ['Use Fleet', 'Работа с Fleet'],
    pages: [
      { slug: 'operations', files: ['docs/operations.md', 'docs/operations.ru.md'], label: ['Running jobs', 'Запуск задач'] },
      { slug: 'fleet-settings', files: ['docs/fleet-settings.md', 'docs/fleet-settings.ru.md'], label: ['Mac app', 'Приложение для Mac'] },
      { slug: 'monitoring', files: ['docs/monitoring.md', 'docs/monitoring.ru.md'], label: ['Monitoring', 'Мониторинг'] },
      { slug: 'infrastructure', files: ['docs/infrastructure.md', 'docs/infrastructure.ru.md'], label: ['AI agents and workers', 'ИИ-агенты и машины'] },
      { slug: 'agent-guide', files: ['skill/SKILL.md'], label: ['Rules for AI agents', 'Правила для ИИ-агентов'], title: ['Rules for AI agents'] },
      { slug: 'worker-agent', files: ['docs/worker-agent.md', 'docs/worker-agent.ru.md'], label: ['Worker agent', 'Агент на машине'] },
    ],
  },
  {
    label: ['Inside Fleet', 'Устройство Fleet'],
    pages: [
      { slug: 'agent-protocol', files: ['docs/agent-protocol.md', 'docs/agent-protocol.ru.md'], label: ['Agent protocol', 'Протокол агента'] },
      { slug: 'performance', files: ['docs/performance.md'], label: ['Performance', 'Производительность'], title: ['Performance'] },
      { slug: 'development', files: ['docs/development.md'], label: ['Development', 'Разработка'] },
      { slug: 'design-system', files: ['docs/design-system.md'], label: ['Interface', 'Интерфейс'] },
    ],
  },
];
