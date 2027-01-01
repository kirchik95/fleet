'use strict';

const $ = id => document.getElementById(id);
const $$ = selector => [...document.querySelectorAll(selector)];
const defaults = new Map($$('[data-ru]').map(el => [el, el.textContent]));
const url = new URL(location.href);
const root = 'https://github.com/kirchik95/fleet';
const version = '0.36.1';
let english = url.searchParams.get('lang') !== 'ru';
let task = 'test';
let platform = 'mac';
let sampleTask = 'test';
const compact = window.matchMedia('(max-width: 805px)');
const continuation = ' \\\n  ';
const t = (ru, en) => english ? en : ru;

function pressed(group, value) {
  $$('[data-' + group + ']').forEach(button => {
    button.setAttribute('aria-pressed', String(button.dataset[group] === value));
  });
}

const updateGallery = createGallery({ $, $$, t, pressed, version });
const guides = new Map($$('[data-doc]').map(el => [el, el.getAttribute('href')]));
const updateMotion = createMotion({ $, $$, t });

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

// The shortest useful commands. The demo below shows more options.
const samples = {
  test: ['--sync', 'cargo test'],
  build: ['--need linux --sync', 'cargo build --release'],
  docker: ['--need docker --sync', 'docker compose build'],
};

function updateSnippet() {
  const [flags, command] = samples[sampleTask];
  const options = document.createElement('span');
  const program = document.createElement('b');
  // Only the command for tests fits one line on a phone.
  options.textContent = ' ' + flags + (compact.matches && sampleTask !== 'test' ? continuation : ' ') + '-- ';
  program.textContent = command;
  $('sample-command').replaceChildren('fleet run', options, program);
  pressed('sample', sampleTask);
}

for (const tab of $$('[data-sample]')) tab.onclick = () => {
  sampleTask = tab.dataset.sample;
  updateSnippet();
};
compact.addEventListener('change', updateSnippet);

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
  return selected && ['run', 'submitted', 'retried'].includes(stage) ? machine.busy : machine.cpu;
}

function updateWorkers(hosts) {
  for (const input of $$('#workers input:not([value="auto"])')) {
    input.disabled = !supportsTask(input.value);
    const label = input.closest('label');
    const selected = hosts.includes(input.value);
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
  $$('#job-steps li').forEach((row, i) => {
    row.classList.toggle('complete', progress > i);
    row.classList.toggle('active', progress === i);
    row.style.setProperty('--time', durations[stages[i]] + 'ms');
    const pending = i === 0 && stage === 'stopped' ? t('Демо остановлено', 'Demo stopped') : '—';
    const status = progress > i ? results[i] : progress === i ? active[i] : pending;
    const field = row.querySelector('samp');
    if (field.textContent !== status) field.textContent = status;
  });
}

// A background launch returns receipts. Only a separate wait reveals each result.
const suites = [
  { target: 'compatibility', host: 'mini', id: '101032-test-compatibility-38ca008e' },
  { target: 'contracts', host: 'forge', id: '101032-test-contracts-c39988ce', retryId: '101455-test-contracts-84c321a8' },
];
const nextParallelStage = { ready: 'submitted', submitted: 'failed', failed: 'retried', retried: 'done', done: 'ready' };

function updateParallel(button) {
  const waiting = stage === 'submitted' || stage === 'retried';
  const retry = stage === 'failed' || stage === 'retried';
  const retried = stage === 'retried' || stage === 'done';
  const latest = suites.map(job => retried && job.retryId
    ? { ...job, host: pickWorker('auto'), id: job.retryId } : job);
  const jobs = retry ? latest.filter(job => job.retryId) : latest;
  updateWorkers(waiting ? jobs.map(job => job.host) : []);
  $('command').textContent = waiting
    ? jobs.map(job => ['fleet wait ' + job.host, job.id + ' --json'].join(continuation)).join('\n')
    : ['fleet test --bg --json', ...jobs.map(job => '--target ' + job.target),
       '-- cargo test --locked', '  -p fleet-next-rs --test'].join(continuation);

  $$('#suite-steps li').forEach((row, i) => {
    const job = latest[i];
    const active = waiting && jobs.includes(job);
    const failed = stage === 'failed' && jobs.includes(job);
    const passed = stage !== 'ready' && !active && !failed;
    row.classList.toggle('active', active);
    row.classList.toggle('failed', failed);
    row.classList.toggle('complete', passed);
    row.querySelector('span').textContent = job.target + ' · ' + job.host;
    row.querySelector('samp').textContent = active ? t('Запущен', 'Started')
      : failed ? t('Ошибка · 101', 'Failed · 101') : passed ? t('Пройден · 0', 'Passed · 0') : '—';
    row.querySelector('code').textContent = 'job_id ' + (stage === 'ready' ? '—' : job.id);
  });

  const [action, info] = {
    ready: [t('Запустить оба набора', 'Run both suites'),
      t('Запустите команду из корня проекта Fleet. С флагом --bg Fleet вернёт идентификаторы задач до завершения тестов.',
        'Run this from the Fleet repository root. With --bg, you get job IDs before the tests finish.')],
    submitted: [t('Проверить результаты', 'Check results'),
      t('Обе задачи запущены. Укажите машину и job_id каждой задачи в команде fleet wait.',
        'Both jobs started. Use fleet wait with each worker name and job_id to get the results.')],
    failed: [t('Повторить contracts', 'Retry contracts'),
      t('Набор contracts завершился с кодом 101. После исправления повторите только этот набор.',
        'The contracts suite exited with code 101. After the fix, retry just that suite.')],
    retried: [t('Проверить contracts', 'Check contracts'),
      t('Для повтора contracts Fleet заново выбрал машину. Проверьте результат по новому job_id.',
        'Fleet picked a worker again for contracts. Check the result using the new job_id.')],
    done: [t('Начать сначала', 'Start over'),
      t('Все тесты прошли. Fleet запустил compatibility один раз, а contracts дважды.',
        'Both suites passed. Fleet ran compatibility once and contracts twice.')],
  }[stage];
  $('command-info').textContent = info;
  button.querySelector('use').setAttribute('href', stage === 'failed' || stage === 'done' ? '#repeat' : '#play');
  button.querySelector('span').textContent = action;
}

function updateExample() {
  const worker = document.querySelector('#workers :checked').value;
  $('build-option').hidden = task !== 'build';
  const parallel = task === 'parallel';
  $('terminal').classList.toggle('two-workers', parallel);
  $('job-steps').hidden = parallel;
  $('suite-steps').hidden = !parallel;
  const progress = stages.indexOf(stage);
  const running = progress >= 0 && stage !== 'done';
  pressed('task', task);
  for (const tab of $$('[data-task]')) tab.disabled = running;
  $('workers').disabled = running || parallel;
  $('commit-only').disabled = running;
  const button = $('run-demo');
  if (parallel) return updateParallel(button);

  const commitOnly = $('commit-only').checked;
  const sample = example(task, worker, commitOnly);
  const host = pickWorker(worker, commitOnly);
  updateWorkers(progress > 0 ? [host] : []);
  updateSteps(host, progress, sample.output);

  const lines = ['fleet run --host ' + worker, ...sample.flags, '-- ' + sample.command];
  $('command').textContent = lines.join(continuation);
  $('command-info').textContent = sample.info;

  const repeat = stage === 'done' || stage === 'stopped';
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
  if (task === 'parallel') {
    stage = nextParallelStage[stage];
    updateExample();
    $('suite-steps').scrollIntoView({ block: 'nearest' });
    return;
  }
  if (!timer) {
    playDemo();
    $('job-steps').scrollIntoView({ block: 'nearest' });
    return;
  }
  clearTimeout(timer);
  timer = null;
  stage = 'stopped';
  updateExample();
};

$('start-demo').onclick = () => {
  clearTimeout(timer);
  task = sampleTask;
  document.querySelector('#workers [value="auto"]').checked = true;
  $('commit-only').checked = false;
  $('feedback').textContent = '';
  playDemo();
};

$('workers').onchange = $('commit-only').onchange = () => {
  stage = 'ready';
  updateExample();
};

function updateInstaller() {
  const mac = platform === 'mac';
  pressed('os', platform);
  $('platform-title').textContent = mac ? 'macOS 14+ · Apple Silicon' : 'Linux · x86_64 · glibc 2.39+';
  $('package-info').textContent = mac
    ? t('Приложение Fleet Next Live, CLI и навык для ИИ-агентов.', 'Fleet Next Live, the CLI and the AI agent skill.')
    : t('CLI и навык для ИИ-агентов. Графический интерфейс доступен на Mac.', 'CLI and AI agent skill. The desktop app runs on macOS.');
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
  const guide = 'https://kirchik95.github.io/fleet/docs/' + t('ru/', '');
  return t(
    `Настрой Fleet на этом компьютере и запусти первую задачу на моей второй машине.
Следуй инструкции ${guide}

1. Проверь, установлен ли Fleet. Сохрани настройки и не понижай версию. Для новой установки выполни curl -fsSL https://kirchik95.github.io/fleet/install.sh | sh. Скрипт сам выберет архив, сверит SHA-256 и установит Fleet в домашнюю папку. Если он остановился, покажи причину. Проверь fleet --version.

2. Спроси у меня SSH-псевдоним или user@host рабочей машины, если я его не указал. Проверь вход по SSH без запроса пароля. Если SSH просит подтвердить ключ машины, не подтверждай его сам. Попроси меня один раз подключиться и сверить ключ. Если нужна другая помощь, объясни следующий шаг. Не проси присылать пароли или закрытые ключи. Проверь наличие rsync на обеих машинах. Если машины ещё нет в ответе fleet hosts, добавь её командой fleet hosts add. Список машин лежит в ~/.config/fleet/hosts.json или в файле из FLEET_CONFIG. Сохрани существующие машины.

3. Подставь имя машины из Fleet вместо NAME. Выполни команды по очереди без передачи файлов проекта.
fleet status --direct NAME
fleet run --host NAME --no-profile -- uname -sm

Покажи имя машины, вывод и код завершения. Если запуск не удался, укажи причину и предложи решение.`,
    `Set up Fleet on this computer and run the first job on my other machine.
Follow the guide at ${guide}

1. Check whether Fleet is installed. Preserve existing settings and never downgrade. For a new installation, run curl -fsSL https://kirchik95.github.io/fleet/install.sh | sh. The script picks the archive, verifies SHA-256 and installs Fleet in the home folder. If it stops, show me the reason. Check fleet --version.

2. Ask me for the worker's SSH alias or user@host if I haven't supplied it. Check that SSH works without an interactive password prompt. If SSH asks to confirm the worker's key, do not confirm it yourself. Ask me to connect once and compare the key. If you need other help, explain the next step. Never ask me to send passwords or private keys. Check for rsync on both machines. If fleet hosts does not list the worker yet, add it with fleet hosts add. The list is in ~/.config/fleet/hosts.json or in the file from FLEET_CONFIG. Preserve existing workers.

3. Replace NAME with the Fleet worker name. Run these commands in order without transferring project files.
fleet status --direct NAME
fleet run --host NAME --no-profile -- uname -sm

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
    'Fleet запускает сборки и тесты, ваши и ваших ИИ-агентов, на ваших компьютерах с Linux и macOS по SSH. Управляйте задачами из приложения для Mac или терминала.',
    "Run builds and tests, yours and those of your AI agents, on your own Linux and macOS computers over SSH. Manage jobs in the Mac app or from the terminal.");
  for (const [el, en] of defaults) el.textContent = t(el.dataset.ru, en);
  for (const el of $$('[data-changes]')) {
    el.href = 'changelog/?lang=' + lang + (el.dataset.changes === 'latest' ? '#v' + version : '');
  }
  for (const [el, en] of guides) el.href = t('docs/ru/' + el.dataset.doc, en);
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
  updateMotion();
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

function markCopied(button) {
  const icon = button.querySelector('use');
  icon.setAttribute('href', '#check');
  setTimeout(() => icon.setAttribute('href', '#copy'), 2500);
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
  if (copied) markCopied(button);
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
