'use strict';

// The preview uses local examples only. Never send searches or SSH addresses to a worker.
function createGallery({ $, $$, t, pressed, version }) {
  const preview = $('preview');
  const dialog = $('gallery-zoom');
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  const refreshDashboard = createDashboard({ $, $$, t, pressed });
  let view = 'main';
  let dark = false;
  let paused = false;

  // Centers of the sidebar rows in the 1160 x 800 demo window.
  const sections = [
    ['workers', 172, 'Машины', 'Machines'],
    ['monitoring', 212, 'Мониторинг', 'Monitoring'],
    ['statistics', 252, 'Статистика', 'Statistics'],
    ['appearance', 334, 'Интерфейс', 'Appearance'],
    ['notifications', 374, 'Уведомления', 'Notifications'],
    ['integrations', 414, 'Интеграции', 'Integrations'],
    ['updates', 454, 'Обновления', 'Updates'],
  ];
  const statsTabs = [
    ['statistics-analytics', 'Статистика · Аналитика', 'Statistics · Analytics'],
    ['worker-performance', 'Статистика · Отправка', 'Statistics · Submission'],
    ['statistics-submission', 'Статистика · Один запуск', 'Statistics · One run'],
    ['forecast-result', 'Статистика · Прогноз', 'Statistics · Forecast'],
    ['launch-delay', 'Статистика · Задержка', 'Statistics · Delay'],
    ['statistics-savings', 'Статистика · Этот Mac', 'Statistics · This Mac'],
    ['statistics-workers', 'Статистика · Две машины', 'Statistics · Two workers'],
  ];
  const forecastGuides = {
    'worker-forecast': ['прогноз-по-машинам', 'worker-forecast'],
    'map-forecast': ['прогноз-на-схеме', 'map-forecast'],
    'forecast-result': ['прогноз-и-результат', 'forecast-and-result'],
  };
  for (const [name, y] of sections) {
    $('setting').add(new Option(name, name));
    if (name === 'statistics') {
      for (const [tab] of statsTabs) $('setting').add(new Option(tab, tab));
    }
    const button = document.createElement('button');
    button.type = 'button';
    button.dataset.section = name;
    button.style.top = (y - 19) / 8 + '%';
    button.onclick = () => {
      $('setting').value = name;
      update();
    };
    $('settings-nav').append(button);
  }

  function showView(name) {
    view = name;
    update();
    if (dialog.open) centerZoom();
  }

  function motion() {
    const stopped = paused || reduced.matches;
    $('map-motion').classList.toggle('paused', stopped);
    $('motion-toggle').hidden = reduced.matches;
    $('motion-toggle').setAttribute('aria-label', stopped
      ? t('Включить анимацию', 'Play animation') : t('Приостановить анимацию', 'Pause animation'));
    $('motion-toggle').querySelector('path').setAttribute('d', stopped ? 'M6 4v16l13-8z' : 'M8 5v14m8-14v14');
  }

  function update() {
    const settings = view === 'settings';
    const tasks = view === 'run-task';
    const name = settings ? $('setting').value : tasks ? $('task-screen').value : view;
    const frame = name === 'main' || name === 'map' ? name + (dark ? '-dark' : '-light')
      : name === 'run-task' || name === 'monitoring' ? name + (dark ? '' : '-light')
      : name + (dark ? '-dark' : '');
    const src = 'docs/screenshots/' + t('ru/', '') + frame + '.webp?v=' + version;
    const text = {
      main: t('На машине forge выберите «Ошибка». Нажмите имя теста в сводке, чтобы перейти к ошибке в журнале.',
              'Choose Failure on forge. Click the test name in the summary to jump to the error in the log.'),
      map: t('На forge и studio выполняются задачи. Машина mini свободна.',
             'Jobs are running on forge and studio. The mini is available.'),
      'run-task': t('Выберите машину или оставьте «Авто». Укажите папку и команду для запуска.',
                    'Choose a worker or leave Auto selected. Enter the working directory and command.'),
      'why-worker': t('Проверьте, почему Fleet выбрал эту машину и что помешало выбрать другие. Задача ещё не запущена.',
                       'See why Fleet chose this worker and what ruled out the others before starting your job.'),
      'worker-forecast': t('В «Новой задаче» нажмите «Почему эта машина?». В примере прогноз для mini составляет 75 секунд, для forge — 50. Фактическое время может отличаться.',
                           'In New task, click Why this worker? The estimates here are 75 seconds on mini and 50 on forge. Actual times may vary.'),
      'map-forecast': t('Нажмите «На схеме», чтобы сравнить автовыбор с рекомендацией. Просмотр сохраняет выбор машины и не запускает задачу.',
                        'Click Show on map to compare the automatic choice with the recommendation. This keeps your selection and starts no job.'),
      'forecast-result': t('В статистике откройте «Один запуск». В этом примере этапы заняли на 6,32 секунды больше прогноза. Из них 4,22 секунды пришлись на отправку.',
                           'Open One run in Statistics. In this example the stages took 6.32 seconds longer than forecast. Submission accounted for 4.22 seconds of the difference.'),
      'measured-pick': t('В режиме «Авто» можно учесть время похожих запусков. Если данных мало, Fleet сохранит обычный выбор.',
                          'Let Auto consider similar runs. Fleet keeps its usual choice when there is too little history.'),
      'task-template-edit': t('Измените настройки или создайте копию шаблона с другим именем. Сохранение не запускает команду.',
                               'Edit the settings or make a copy with a different name. Saving a template does not run its command.'),
      'history-filters': t('Выберите проект, машину, агента и результат, чтобы найти нужный запуск.',
                            'Combine project, worker, caller and outcome filters to find a specific run.'),
      'command-palette': t('Нажмите ⇧⌘P, введите часть названия и выберите действие. Нажмите Esc, чтобы закрыть палитру.',
                           'Press ⇧⌘P, type part of a name and choose an action. Press Esc to dismiss the palette.'),
      'parallel-tests': t('Проверьте план запуска. Fleet отправит каждый набор на отдельную машину. После запуска можно повторить только наборы с ошибками.',
                          'Preview the plan. Fleet sends each suite to a different worker. Retry failed suites without rerunning the others.'),
      'task-templates': t('Откройте шаблон в окне «Новая задача». Проверьте параметры перед запуском.',
                          'Open a template in New task and review its settings before starting the job.'),
      priority: t('Выберите приоритет, чтобы дождаться свободной машины. По умолчанию Fleet запускает задачи без очереди.',
                  'Choose a priority to wait for a free worker. Jobs skip the queue by default.'),
      'queue-drafts': t('Fleet сохраняет параметры ожидающей заявки без команды. Введите команду заново и подтвердите отправку.',
                        'Fleet saves the waiting request without its command. Enter the command again and confirm to submit.'),
      queue: t('В локальной очереди можно отменить ожидание до начала подготовки задачи. Запущенные задачи продолжат работать.',
               'Cancel a request in the local queue before preparation starts. Running jobs keep their slots.'),
      history: t('Нажмите «Повторить» для задачи из текущего сеанса. Если вы включили копирование, Fleet отправит текущие файлы проекта.',
                 'Click Run again for a job from this app session. If copying is enabled, Fleet sends the current project files.'),
      forecast: t('Fleet оценивает оставшееся время по трём или более похожим успешным запускам на этой машине.',
                  'Fleet estimates time remaining from at least three similar successful runs on this worker.'),
      onboarding: t('Нажмите «Добавить машину». Укажите псевдоним SSH или user@host и нажмите «Проверить SSH». Проверьте данные и сохраните машину.',
                    'Click Add machine. Enter an SSH alias or user@host and click Check SSH. Review the details and save the worker.'),
      notifications: t('Оба уведомления по умолчанию выключены. Включите «Машина снова в сети» отдельно. «Завершение задач» действует для задач от 20 секунд.',
                       'Both alerts are off by default. Enable Machine back online separately. Task completion covers jobs lasting at least 20 seconds.'),
      monitoring: t('Проверьте состояние агента и откройте управление подключением.',
                    'Check agent status and manage the connection.'),
      'statistics-analytics': t('Выберите период, чтобы посмотреть, сколько времени заняли подготовка и выполнение задач.',
                                'Choose a period to see how long jobs spent on preparation and execution.'),
      'statistics-workers': t('Сравните два запуска одинаковой задачи. Проверьте, на каком этапе машины потратили разное время.',
                              'Compare two runs of the same job. See how waiting, transfer and execution contributed to the difference.'),
      'worker-performance': t('Сравните типичное время отправки на разные машины. Чем дальше отметка P95 от медианы, тем сильнее разброс.',
                              'Compare typical submission times across workers. A wider gap between the median and P95 means more variation.'),
      'statistics-submission': t('Выберите запуск, чтобы проверить размер запроса, время его подготовки и обмена по SSH.',
                                 'Choose a run to see its request size, preparation time and SSH round trip.'),
      'launch-delay': t('Посмотрите, какой этап занял больше времени, чем в похожих запусках на этой машине.',
                        'See which phase took longer than in similar runs on this worker.'),
      'statistics-savings': t('Укажите, сколько секунд та же задача заняла на вашем компьютере. Fleet учтёт время отправки задачи.',
                              'Enter the time in seconds for the same job on your computer. Fleet includes the time spent sending the job.'),
    }[name] ?? t('Выберите раздел, чтобы посмотреть его настройки.', 'Choose a section to preview its settings.');
    pressed('view', view);
    pressed('forecast', name);
    const guide = forecastGuides[name];
    $('forecast-guide').hidden = !guide;
    if (guide) $('forecast-guide').href = 'docs/' + t('ru/', '') + 'fleet-settings/#' + t(...guide);
    preview.classList.toggle('dark', dark);
    $('dashboard').hidden = view !== 'main';
    $('gallery-shot').hidden = view === 'main';
    $('map-motion').hidden = view !== 'map';
    $('settings-nav').hidden = $('settings-label').hidden = !settings;
    $('task-label').hidden = !tasks;
    $('setting-picker').hidden = !settings && !tasks;
    $('native-shot').hidden = view !== 'main' && !guide;
    $('native-shot').href = src;
    $('caption').textContent = text;
    if (view === 'main') refreshDashboard();
    else {
      for (const [i, [key, , ru, en]] of sections.entries()) {
        $('setting').querySelector('[value="' + key + '"]').text = t(ru, en);
        $('settings-nav').children[i].setAttribute('aria-label', t(ru, en));
      }
      for (const [key, ru, en] of statsTabs) {
        $('setting').querySelector('[value="' + key + '"]').text = t(ru, en);
      }
      const section = statsTabs.some(([key]) => key === name) ? 'statistics' : name;
      pressed('section', settings ? section : '');
      $('screen').src = src;
      $('screen').alt = settings && !guide ? t('Настройки', 'Settings') + ' · ' + $('setting').selectedOptions[0].text : text;
    }
    motion();
    $('appearance').setAttribute('aria-label', dark ? t('Светлая тема', 'Light theme') : t('Тёмная тема', 'Dark theme'));
    $('appearance').querySelector('use').setAttribute('href', dark ? '#sun' : '#moon');
    $('fullscreen').setAttribute('aria-label', t('Увеличить', 'Enlarge preview'));
    dialog.querySelector('.dismiss').setAttribute('aria-label', t('Закрыть', 'Close'));
  }

  function centerZoom() {
    const port = $('zoom-port');
    port.scrollLeft = view === 'map' || view === 'settings' ? 0 : (port.scrollWidth - port.clientWidth) / 2;
    port.scrollTop = 0;
  }

  for (const el of $$('[data-view], [data-open]')) el.onclick = () => {
    if (el.dataset.open === 'run-task') $('task-screen').value = 'run-task';
    showView(el.dataset.view || el.dataset.open);
  };
  function showForecast(name) {
    const result = name === 'forecast-result';
    $(result ? 'setting' : 'task-screen').value = name;
    showView(result ? 'settings' : 'run-task');
  }
  for (const el of $$('[data-forecast]')) el.onclick = () => showForecast(el.dataset.forecast);
  if (location.hash === '#forecast') showForecast('worker-forecast');
  $('screen').onload = () => {
    if (!reduced.matches) $('screen').animate({ opacity: [.3, 1] }, { duration: 260, easing: 'ease-out' });
  };
  $('task-screen').onchange = update;
  $('setting').onchange = update;
  $('appearance').onclick = () => { dark = !dark; update(); };
  $('motion-toggle').onclick = () => { paused = !paused; motion(); };
  reduced.addEventListener('change', motion);
  // Move the same controls into the dialog so search, selection and log height survive zoom.
  $('fullscreen').onclick = () => {
    const frame = $('gallery-frame');
    frame.style.height = frame.offsetHeight + 'px';
    $('zoom-port').append(preview);
    dialog.showModal();
    centerZoom();
  };
  dialog.onclick = event => { if (event.target === dialog) dialog.close(); };
  dialog.onclose = () => {
    $('gallery-frame').append(preview);
    $('gallery-frame').style.height = '';
  };
  return update;
}

function createDashboard({ $, $$, t, pressed }) {
  const machines = [
    { name: 'forge', code: 'LNX', icon: 'pc', model: 'Linux · Ryzen 9', ssh: 'build@forge',
      free: 3, slots: 4, cpu: 35, memory: 41, disk: 60, task: 'catalog',
      command: 'cargo test --release --test integration -- --nocapture',
      processes: [['integration --nocapture', 94, '1.3 GB'], ['postgres catalog_test', 27, '524 MB'], ['docker compose', 8, '192 MB']],
      log: ['Running tests/integration.rs', 'running 12 tests',
        ...['search_by_category', 'sort_by_price', 'apply_discount', 'update_stock', 'find_by_sku', 'load_page',
            'filter_by_brand', 'load_cart', 'reserve_items', 'confirm_order'].map(test => `test catalog::${test} ... ok`)] },
    { name: 'studio', code: 'M4', icon: 'studio', model: 'macOS · M4 Max', ssh: 'ci@studio',
      free: 0, slots: 2, cpu: 78, memory: 66, disk: 79, task: 'search',
      command: 'cargo bench --bench index',
      processes: [['index --bench', 98, '4.1 GB'], ['search-worker', 64, '820 MB'], ['cargo bench', 7, '95 MB']],
      log: ['Running benches/index.rs', 'Indexing 128,000 documents', 'Building index ... ok',
        'Warming up for 3 s', 'Collecting 100 samples', 'Analyzing query latency', 'lookup ... 0.7 ms', 'prefix ... 2.4 ms', 'batch ... 7.3 ms'] },
    { name: 'mini', code: 'M2', icon: 'mini', model: 'macOS · M2', ssh: 'ci@mini',
      free: 2, slots: 2, cpu: 5, memory: 27, disk: 44,
      processes: [['WindowServer', 3, '142 MB'], ['fleet-agent', 1, '18 MB']] },
    { name: 'atlas', code: 'ATL', icon: 'rack', model: 'Linux · EPYC', ssh: 'build@atlas', offline: true },
  ];
  let selected = machines[0];
  let filter = 'all';
  const testCase = $('test-case');
  const log = $('machine-log');
  const jump = $('test-error');
  let atError = false;
  const search = $('machine-search');
  const cards = machines.map(machine => {
    const button = document.createElement('button');
    button.type = 'button';
    button.dataset.machine = machine.name;
    button.onclick = () => {
      selected = machine;
      pressed('machine', selected.name);
      atError = false;
      detail();
      $('machine-processes').scrollTop = 0;
    };
    $('machine-cards').append(button);
    return button;
  });

  function filterMachines() {
    const query = search.value.trim().toLowerCase();
    let count = 0;
    machines.forEach((m, i) => {
      const match = filter === 'all' || (filter === 'available' && m.free > 0) ||
        (filter === 'running' && m.task) || (filter === 'offline' && m.offline);
      cards[i].hidden = !match || ![m.name, m.code, m.ssh].some(s => s.toLowerCase().includes(query));
      if (!cards[i].hidden) count++;
    });
    $('machine-count').textContent = t(`${count} из ${machines.length}`, `${count} of ${machines.length}`);
    $('no-machines').hidden = count !== 0;
    pressed('filter', filter);
  }

  function detail() {
    const m = selected;
    const online = !m.offline;
    const state = online ? t('В сети', 'Online') : t('Нет связи', 'Offline');
    $('machine-name').textContent = m.name;
    $('machine-status').textContent = state;
    $('machine-status').classList.toggle('offline', !online);
    $('machine-ssh').textContent = m.ssh;
    $('machine-model').textContent = m.model;
    $('machine-metrics').innerHTML = [['CPU', m.cpu], [t('Память', 'Memory'), m.memory], [t('Диск', 'Disk'), m.disk]]
      .map(([label, percent]) => `<div>${label}<b>${online ? percent + '%' : '—'}</b><i style="--level:${percent || 0}%"></i></div>`).join('');
    const idle = online ? t('Нет активных задач', 'No active jobs') : t('Машина недоступна', 'Machine unavailable');
    const title = m.task === 'catalog' ? t('Тесты каталога', 'Integration tests') : t('Замер скорости поиска', 'Index benchmark');
    const tests = m.task === 'catalog' ? testCase.value : 'live';
    $('test-preview').hidden = m.task !== 'catalog';
    $('machine-job').innerHTML = m.task
      ? `<strong>${m.task} / ${title}</strong><code>${m.command}${tests === 'empty' ? ' archived' : ''}</code>`
      : `<strong>${idle}</strong>`;
    $('machine-processes').innerHTML = `<div><strong>${t('Процессы', 'Processes')}</strong><span>CPU</span><span>${t('Память','Memory')}</span></div>` +
      (m.processes || []).map(([name, cpu, memory]) =>
        `<div><span>${name}</span><span>${cpu}%</span><span>${t(memory.replace('GB','ГБ').replace('MB','МБ').replace('.',','), memory)}</span></div>`).join('');
    $('log-file').textContent = m.task ? `${m.name} · ${m.task}.log` : m.name;
    $('test-summary').hidden = tests === 'live';
    $('test-summary').classList.toggle('empty', tests === 'empty');
    jump.hidden = tests !== 'failed';
    const lines = tests === 'live' ? m.log || [idle] : testLog(tests, m.log);
    log.replaceChildren(...lines.map(line => {
      const row = document.createElement('div');
      row.textContent = line;
      if (line.endsWith('... ok')) row.className = 'log-success';
      if (line.includes('panicked at')) row.className = 'log-error';
      return row;
    }));
    if (tests === 'failed') positionError();
    else log.scrollTop = tests === 'live' ? 0 : log.scrollHeight;
  }

  function testLog(tests, live) {
    const counts = $('test-counts');
    if (tests === 'empty') {
      counts.textContent = t('Тесты не запускались · Фильтр исключил 12', 'No tests ran · 12 filtered out');
      return [live[0], 'running 0 tests', 'test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 12 filtered out', 'exit code: 0'];
    }
    const failed = tests === 'failed' ? 1 : 0;
    const passed = 11 - failed;
    counts.textContent = t(`Успешно ${passed} · С ошибкой ${failed} · Пропущено 1`, `${passed} passed · ${failed} failed · 1 skipped`);
    const lines = [...live, 'test catalog::bulk_order ... ignored'];
    if (failed) lines.splice(5, 0, "thread 'catalog::tax' panicked at tests/integration.rs:42:5:",
      'assertion failed: expected 120, got 100', 'test catalog::tax ... FAILED');
    else lines.push('test catalog::tax ... ok');
    lines.push(`test result: ${failed ? 'FAILED' : 'ok'}. ${passed} passed; ${failed} failed; 1 ignored; 0 measured; 0 filtered out`);
    if (failed) lines.push('error: test failed, to rerun pass `--test integration`');
    return lines;
  }

  function positionError() {
    jump.textContent = atError ? t('К концу ↓', 'Back to end ↓') : '↳ catalog::tax';
    jump.title = atError ? jump.textContent : t('Найти в журнале', 'Show in log');
    jump.setAttribute('aria-label', atError ? jump.title : jump.title + ' · catalog::tax');
    log.scrollTop = atError ? log.querySelector('.log-error').offsetTop : log.scrollHeight;
  }
  jump.onclick = () => { atError = !atError; positionError(); };
  testCase.onchange = () => { atError = false; detail(); };

  search.oninput = filterMachines;
  search.onkeydown = event => {
    if (event.key === 'Escape' && search.value) {
      event.preventDefault();
      search.value = '';
      filterMachines();
    }
  };
  for (const button of $$('[data-filter]')) button.onclick = () => {
    filter = button.dataset.filter;
    filterMachines();
  };
  $('no-machines').querySelector('button').onclick = () => {
    search.value = '';
    filter = 'all';
    filterMachines();
    search.focus();
  };

  const resize = logDivider($, t);
  return function refresh() {
    const label = t('Имя, код или SSH', 'Name, code or SSH');
    search.placeholder = label;
    search.setAttribute('aria-label', label);
    document.querySelector('.machine-filters').setAttribute('aria-label', t('Состояние машин', 'Machine status'));
    machines.forEach((m, i) => {
      const status = m.offline ? t('Нет связи', 'Offline') : m.free
        ? t(`${m.free} из ${m.slots}`, `${m.free} of ${m.slots}`) : t('Резерв', 'Reserved');
      cards[i].innerHTML = `<img loading="lazy" src="machines/${m.icon}.svg" alt="">
        <strong>${m.name}</strong><span class="slot-status">${status}</span>
        <span class="card-model">${m.model}</span>
        <span class="card-load">CPU ${m.offline ? '—' : m.cpu + '%'}<i style="--level:${m.cpu || 0}%"></i>${m.code}</span>`;
    });
    pressed('machine', selected.name);
    filterMachines();
    detail();
    resize();
  };
}

function logDivider($, t) {
  const handle = $('log-handle');
  const pane = $('machine-split');
  const initial = 54;
  let height = initial;
  let drag;
  function setHeight(value = height) {
    height = Math.round(Math.max(+handle.ariaValueMin, Math.min(+handle.ariaValueMax, value)));
    pane.style.setProperty('--log-height', height + '%');
    handle.ariaValueNow = String(height);
    handle.ariaValueText = t(`Журнал занимает ${height}%`, `Log height ${height}%`);
    handle.title = t('Потяните или нажмите ↑ и ↓. Двойной щелчок вернёт исходную высоту.',
                     'Drag or use ↑ and ↓. Double-click to reset.');
    handle.setAttribute('aria-label', t('Высота журнала', 'Log height'));
    $('machine-log').setAttribute('aria-label', t('Журнал', 'Log'));
    $('log-size').title = height > initial ? t('Вернуть исходную высоту', 'Reset height') : t('Увеличить журнал', 'Expand log');
    $('log-size').classList.toggle('expanded', height > initial);
  }
  handle.onpointerdown = event => {
    if (!event.isPrimary || event.button !== 0) return;
    drag = { y: event.clientY, height };
    handle.setPointerCapture(event.pointerId);
  };
  handle.onpointermove = event => {
    if (drag && handle.hasPointerCapture(event.pointerId)) {
      setHeight(drag.height + 100 * (drag.y - event.clientY) / pane.clientHeight);
    }
  };
  handle.onlostpointercapture = () => { drag = null; };
  handle.ondblclick = () => setHeight(initial);
  handle.onkeydown = event => {
    const value = { ArrowUp: height + 5, ArrowDown: height - 5, Home: 25, End: 77, Enter: initial }[event.key];
    if (value !== undefined) {
      event.preventDefault();
      setHeight(value);
    }
  };
  $('log-size').onclick = () => setHeight(height > initial ? initial : 77);
  return setHeight;
}
