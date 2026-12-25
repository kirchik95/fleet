'use strict';

const $ = id => document.getElementById(id);
const $$ = selector => [...document.querySelectorAll(selector)];
const defaults = new Map($$('[data-en]').map(el => [el, el.textContent]));
const url = new URL(location.href);
const root = 'https://github.com/kirchik95/fleet';
const version = '0.19.0';
let english = url.searchParams.get('lang') === 'en';
let view = 'main';
let light = true;
let task = 'test';
let platform = 'mac';
let sampleTask = 'build';
const compact = window.matchMedia('(max-width: 805px)');
const narrow = window.matchMedia('(max-width: 359px)');
const continuation = ' \\\n  ';
const t = (ru, en) => english ? en : ru;

function pressed(group, value) {
  $$('[data-' + group + ']').forEach(button => {
    button.setAttribute('aria-pressed', String(button.dataset[group] === value));
  });
}

function updateGallery() {
  const dark = !light;
  const frame = {
    main: dark ? 'main-dark' : 'main-light',
    monitoring: dark ? 'monitoring' : 'monitoring-light',
    'run-task': dark ? 'run-task' : 'run-task-light',
    map: dark ? 'map-dark' : 'map-light',
  }[view];
  const text = {
    map: t('На схеме видно, какие машины подключены и где выполняются задачи.',
           'See connected machines and where tasks are running.'),
    main: t('Загрузка машин и журнал тестов. На снимке показаны демонстрационные данные.',
            'Worker load and test logs. This screenshot uses demo data.'),
    'run-task': t('Укажите имя общего ресурса, например test-db. На одной машине этот ресурс может занять только одна задача за раз.',
                  'Name a shared resource, such as test-db. Only one job at a time can reserve that name on each worker.'),
    monitoring: t('Проверьте трафик и состояние агента. Здесь же можно запустить, остановить или перезапустить агент.',
                  'Check traffic and agent status. Start, stop or restart the agent from this panel.'),
  }[view];
  pressed('view', view);
  $('screen').src = 'screens/' + document.documentElement.lang + '/' + frame + '.png?v=' + version;
  $('screen').alt = text;
  $('caption').textContent = text;
  $('appearance').setAttribute('aria-label', dark ? t('Светлая тема','Light theme') : t('Тёмная тема','Dark theme'));
  $('appearance').querySelector('use').setAttribute('href', dark ? '#sun' : '#moon');
  $('fullscreen').setAttribute('aria-label', t('Увеличить снимок', 'Enlarge screenshot'));
  document.querySelector('.dismiss').setAttribute('aria-label', t('Закрыть', 'Close'));
}

// These workers match the app screenshots. All stages run locally in the page.
const workers = {
  mini: { cpu: 5, busy: 62, docker: false },
  forge: { cpu: 35, busy: 81, docker: true },
};
const stages = ['pick', 'sync', 'run', 'done'];
const durations = { pick: 850, sync: 1100, run: 1800 };
let stage = 'ready';
let timer;

function example(kind, worker = 'auto', commitOnly = false) {
  if (kind === 'docker') return {
    flags: ['--need docker', '--sync --isolated'], command: 'docker compose build',
    info: t('Для сборки образа нужен Docker. В демо он есть только на forge.',
            'This build needs Docker. In this demo, only forge has it installed.'),
    output: t('Образ готов', 'Image built'),
  };
  if (kind === 'build' && commitOnly) return {
    flags: ['--sync --ref HEAD'], command: 'cargo build --release',
    info: t('Fleet соберёт последний коммит Git. Локальные правки останутся на ноутбуке.',
            'Fleet builds the latest Git commit. Local edits stay on your laptop.'),
    output: t('Сборка готова', 'Release built'),
  };
  if (kind === 'build') return {
    flags: worker === 'auto' ? ['--need linux', '--sync'] : ['--sync'],
    command: 'cargo build --release',
    info: worker === 'auto'
      ? t('Fleet выберет машину с Linux и соберёт проект с локальными правками.',
          'Fleet picks a Linux worker and builds the project with your local edits.')
      : t('Fleet соберёт проект на выбранной машине с учётом локальных правок.',
          'Fleet builds your project with local edits on the selected worker.'),
    output: t('Сборка готова', 'Release built'),
  };
  return {
    flags: ['--sync --isolated'], command: 'cargo test --workspace',
    info: t('Fleet запустит тесты в отдельной копии проекта.',
            'Fleet runs the tests in a separate copy of the project.'),
    output: t('Пройдено 24 из 24', '24 of 24 passed'),
  };
}

function updateSnippet() {
  const { flags, command } = example(sampleTask);
  const options = document.createElement('span');
  const program = document.createElement('b');
  if (compact.matches) {
    const splitFlags = narrow.matches || sampleTask === 'docker';
    const prefix = narrow.matches && sampleTask === 'test' ? continuation : ' ';
    options.textContent = prefix + flags.join(splitFlags ? continuation : ' ') + continuation + '-- ';
  } else {
    options.textContent = ' --host auto ' + flags.join(' ') + ' -- ';
  }
  program.textContent = command;
  $('sample-command').replaceChildren('fleet run', options, program);
  pressed('sample', sampleTask);
}

for (const tab of $$('[data-sample]')) tab.onclick = () => {
  sampleTask = tab.dataset.sample;
  updateSnippet();
};
compact.addEventListener('change', updateSnippet);
narrow.addEventListener('change', updateSnippet);

function supportsTask(host) {
  return task !== 'docker' || workers[host].docker;
}

function pickWorker(worker, commitOnly) {
  if (worker !== 'auto') return worker;
  if (task === 'build' && !commitOnly) return 'forge';
  return Object.keys(workers).filter(supportsTask).sort((a, b) => workers[a].cpu - workers[b].cpu)[0];
}

function demoCpu(host, selected) {
  const machine = workers[host];
  return selected && stage === 'run' ? machine.busy : machine.cpu;
}

function updateWorkers(host, progress) {
  for (const input of $$('#workers input:not([value="auto"])')) {
    input.disabled = !supportsTask(input.value);
    const label = input.closest('label');
    const selected = input.value === host && progress > 0;
    label.classList.toggle('picked', selected);
    const cpu = demoCpu(input.value, selected);
    const load = label.querySelector('.load');
    load.style.setProperty('--cpu', cpu + '%');
    load.querySelector('span').textContent = input.disabled ? t('Без Docker', 'No Docker') : 'CPU ' + cpu + '%';
  }
}

function updateSteps(host, progress, output) {
  $('job-label').textContent = document.querySelector('[data-task="' + task + '"]').textContent;
  const reason = task === 'docker' ? 'Docker' : 'CPU ' + demoCpu(host, true) + '%';
  const results = [host + ' · ' + reason, t('128 файлов', '128 files'), output];
  const active = [t('Выбор…', 'Selecting…'), t('Копирование…', 'Copying…'), t('Выполняется…', 'Running…')];
  $$('.steps li').forEach((row, i) => {
    row.classList.toggle('complete', progress > i);
    row.classList.toggle('active', progress === i);
    const pending = i === 0 && stage === 'stopped' ? t('Демо остановлено', 'Demo stopped') : '—';
    const status = progress > i ? results[i] : progress === i ? active[i] : pending;
    const field = row.querySelector('samp');
    if (field.textContent !== status) field.textContent = status;
  });
}

function updateExample() {
  const worker = document.querySelector('#workers :checked').value;
  $('build-option').hidden = task !== 'build';
  const commitOnly = $('commit-only').checked;
  const sample = example(task, worker, commitOnly);
  const host = pickWorker(worker, commitOnly);
  const progress = stages.indexOf(stage);
  const running = progress >= 0 && stage !== 'done';
  pressed('task', task);
  for (const tab of $$('[data-task]')) tab.disabled = running;
  $('workers').disabled = running;
  $('commit-only').disabled = running;
  updateWorkers(host, progress);
  updateSteps(host, progress, sample.output);

  const lines = ['fleet run --host ' + worker, ...sample.flags, '-- ' + sample.command];
  $('command').textContent = lines.join(continuation);
  $('command-info').textContent = sample.info;

  const repeat = stage === 'done' || stage === 'stopped';
  const button = $('run-demo');
  button.querySelector('use').setAttribute('href', running ? '#stop' : repeat ? '#repeat' : '#play');
  button.querySelector('span').textContent = running ? t('Остановить', 'Stop demo')
    : repeat ? t('Повторить', 'Run again') : t('Запустить демо', 'Run demo');
}

function playDemo(index = 0) {
  stage = stages[index];
  updateExample();
  timer = stage === 'done' ? null : setTimeout(() => playDemo(index + 1), durations[stage]);
}

$('run-demo').onclick = () => {
  if (!timer) {
    playDemo();
    document.querySelector('.steps').scrollIntoView({ block: 'nearest' });
    return;
  }
  clearTimeout(timer);
  timer = null;
  stage = 'stopped';
  updateExample();
};

$('start-demo').onclick = event => {
  clearTimeout(timer);
  task = sampleTask;
  document.querySelector('#workers [value="auto"]').checked = true;
  $('commit-only').checked = false;
  $('feedback').textContent = '';
  playDemo();
  if (compact.matches) {
    event.preventDefault();
    if (location.hash !== '#demo') history.pushState(null, '', '#demo');
    document.querySelector('.steps').scrollIntoView({ block: 'end' });
  }
};

$('workers').onchange = $('commit-only').onchange = () => {
  stage = 'ready';
  updateExample();
};

function updateInstaller() {
  const mac = platform === 'mac';
  pressed('os', platform);
  $('platform-title').textContent = mac ? 'macOS 14+ · Apple Silicon' : 'Linux · x86_64 · glibc';
  $('package-info').textContent = mac
    ? t('Приложение Fleet Next Live, CLI и навык для ИИ-агентов.', 'Fleet Next Live, the CLI and the AI agent skill.')
    : t('CLI и навык для ИИ-агентов. Графический интерфейс доступен на Mac.', 'CLI and AI agent skill. The desktop app runs on macOS.');
  const options = document.createElement('span');
  options.textContent = mac ? '--app --skill' : '--skill';
  $('installer').replaceChildren('./install.sh --from-dist ', options);
  const file = 'fleet-' + version + (mac ? '-macos-arm64.zip' : '-linux-x86_64.tar.gz');
  $('archive').href = root + '/releases/download/v' + version + '/' + file;
  $('archive').querySelector('span').textContent = 'Fleet ' + version + (mac ? ' · ZIP' : ' · TAR.GZ');
  $('notice').textContent = mac
    ? t('Сборка имеет локальную подпись и не прошла нотариализацию Apple.',
        'The macOS build is ad hoc signed. Apple has not notarized it.')
    : t('Для подключения нужен SSH. Для передачи файлов установите rsync на обе машины.',
        'Connect over SSH. Install rsync on both machines to transfer files.');
}

function setupInstructions() {
  const release = root + '/releases/tag/v' + version;
  const guide = root + '/blob/v' + version + '/README' + t('.ru.md', '.md');
  return t(
    `Настрой Fleet на этом компьютере и запусти первую задачу на моей второй машине.
Скачай Fleet из ${release}
Следуй инструкции ${guide}

1. Проверь, установлен ли Fleet. Сохрани настройки и не понижай версию. Для новой установки определи ОС и архитектуру. Скачай подходящий архив и SHA256SUMS. Сверь SHA-256 до распаковки. При несовпадении остановись. В распакованной папке выполни ./install.sh --from-dist --skill. На Mac добавь --app. Проверь fleet --version.

2. Спроси у меня SSH-псевдоним или user@host рабочей машины, если я его не указал. Проверь вход по SSH без запроса пароля. Если нужна моя помощь, объясни следующий шаг. Не проси присылать пароли или закрытые ключи. Проверь наличие rsync на обеих машинах. Добавь только выбранную машину в ~/.config/fleet/hosts.json без дубликатов. В новом файле замени примеры. Сохрани существующие машины.

3. Подставь имя машины из Fleet вместо NAME. Выполни команды по очереди без передачи файлов проекта.
fleet status --direct NAME
fleet run --host NAME --no-profile -- uname -s

Покажи имя машины, вывод и код завершения. Если запуск не удался, укажи причину и предложи решение.`,
    `Set up Fleet on this computer and run the first job on my other machine.
Use the release at ${release}
Follow the guide at ${guide}

1. Check whether Fleet is installed. Preserve existing settings and never downgrade. For a new installation, detect the OS and architecture. Download the matching archive and SHA256SUMS from the release above. Verify SHA-256 before extracting. Stop on a mismatch. Run ./install.sh --from-dist --skill in the extracted folder. Add --app on macOS. Check fleet --version.

2. Ask me for the worker's SSH alias or user@host if I haven't supplied it. Check that SSH works without an interactive password prompt. If you need my help, explain the next step. Never ask me to send passwords or private keys. Check for rsync on both machines. Add only the chosen worker to ~/.config/fleet/hosts.json without duplicates. Replace example entries on a fresh install and preserve existing workers.

3. Replace NAME with the Fleet worker name. Run these commands in order without transferring project files.
fleet status --direct NAME
fleet run --host NAME --no-profile -- uname -s

Show the worker name, output and exit code. If the job fails, explain why and suggest a fix.`
  );
}

function showInstructions(show) {
  $('prompt-preview').hidden = !show;
  $('preview-toggle').setAttribute('aria-expanded', String(show));
}

$('preview-toggle').onclick = () => showInstructions($('prompt-preview').hidden);

function updateLanguage() {
  clearFeedback();
  const lang = t('ru','en');
  document.documentElement.lang = lang;
  document.title = t('Fleet — сборки и тесты на ваших машинах','Fleet — builds and tests on your own machines');
  document.querySelector('meta[name=description]').content = t(
    'Fleet запускает сборки и тесты на ваших компьютерах с Linux и macOS через SSH. Управляйте задачами из приложения для Mac или терминала.',
    'Run builds and tests on your Linux and macOS workers over SSH. Manage jobs in the Mac app or from the terminal.');
  for (const [el, ru] of defaults) el.textContent = t(ru, el.dataset.en);
  for (const el of $$('[data-changes]')) el.href = 'changelog/?lang=' + lang;
  for (const el of $$('[data-doc]')) el.href = root + '/blob/v' + version + '/' + el.dataset.doc + t('.ru.md','.md');
  $('agent-prompt').textContent = setupInstructions();
  for (const button of $$('[data-copy]:not([data-copy="agent-prompt"])')) {
    button.setAttribute('aria-label', t('Скопировать команду','Copy command'));
  }
  $('menu').setAttribute('aria-label', t('Меню','Menu'));
  $('language').value = lang;
  $('language').setAttribute('aria-label', t('Язык', 'Language'));
  document.querySelector('.network img').alt = t('Ноутбук по SSH запускает сборку на ПК с Linux и тесты на Mac mini.',
    'A laptop uses SSH to start a build on a Linux PC and tests on a Mac mini.');
  updateGallery();
  updateSnippet();
  updateExample();
  updateInstaller();
}

let resetFeedback;
function clearFeedback() {
  clearTimeout(resetFeedback);
  $('prompt-feedback').textContent = '';
  $('feedback').textContent = '';
}

async function copyText(button) {
  const el = $(button.dataset.copy);
  const prompt = el.id === 'agent-prompt';
  const text = el.textContent;
  let copied = false;
  try {
    await navigator.clipboard.writeText(text);
    copied = true;
  } catch {
    if (prompt) showInstructions(true);
    const range = document.createRange();
    range.selectNodeContents(el);
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    try { copied = document.execCommand('copy'); } catch { /* Leave the selection for manual copying. */ }
    if (copied) selection.removeAllRanges();
  }
  clearFeedback();
  if (copied && prompt) {
    $('prompt-feedback').textContent = t('Задание скопировано', 'Instructions copied');
  } else {
    $('feedback').textContent = copied ? t('Команда скопирована', 'Command copied')
      : t('Текст выделен. Скопируйте его вручную.', 'Text selected. Copy it manually.');
  }
  resetFeedback = setTimeout(clearFeedback, 2500);
}

$('language').onchange = () => {
  english = $('language').value === 'en';
  updateLanguage();
  if (location.protocol.startsWith('http')) {
    const next = new URL(location.href);
    next.searchParams.set('lang', document.documentElement.lang);
    history.replaceState(null, '', next);
  }
};
for (const el of $$('[data-view]')) el.onclick = () => { view = el.dataset.view; updateGallery(); };
for (const el of $$('[data-task]')) el.onclick = () => {
  if (task === el.dataset.task) return;
  task = el.dataset.task;
  // A Mac without Docker cannot be a pinned target for the Docker example.
  const selected = document.querySelector('#workers :checked').value;
  if (selected !== 'auto' && !supportsTask(selected)) {
    document.querySelector('#workers [value="auto"]').checked = true;
  }
  stage = 'ready';
  updateExample();
};
for (const el of $$('[data-os]')) el.onclick = () => { platform = el.dataset.os; updateInstaller(); };
for (const el of $$('[data-copy]')) el.onclick = () => copyText(el);
$('appearance').onclick = () => { light = !light; updateGallery(); };
$('fullscreen').onclick = () => {
  $('zoom-image').src = $('screen').src;
  $('zoom-image').alt = $('screen').alt;
  $('gallery-zoom').showModal();
  const port = $('zoom-port');
  port.scrollLeft = view === 'main' ? 0 : (port.scrollWidth - port.clientWidth) / 2;
  port.scrollTop = 0;
};
$('gallery-zoom').onclick = event => {
  if (event.target === $('gallery-zoom')) $('gallery-zoom').close();
};
function menu(open) {
  $('menu').setAttribute('aria-expanded', String(open));
  $('links').classList.toggle('visible', open);
}
$('menu').onclick = () => menu(!$('links').classList.contains('visible'));
document.addEventListener('click', event => {
  if (!$('menu').contains(event.target)) menu(false);
});
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && $('links').classList.contains('visible')) {
    menu(false);
    $('menu').focus();
  }
});
$('quick-start').hidden = false;
updateLanguage();
