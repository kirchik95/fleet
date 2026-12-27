'use strict';

const byId = id => document.getElementById(id);
const query = new URL(location.href);
const releases = [...document.querySelectorAll('article.release')];
const latest = 'v' + byId('entries').dataset.latest;
const translations = [...document.querySelectorAll('[data-ru]')].map(el => [el, el.textContent]);
const repository = 'https://github.com/kirchik95/fleet';
const language = byId('language');
const since = byId('since');

function applyFilter() {
  const cutoff = releases.findIndex(item => item.id === since.value);
  releases.forEach((item, index) => {
    item.hidden = cutoff > 0 && index >= cutoff;
  });
  document.querySelector('.comparison').hidden = cutoff < 1;
  if (cutoff > 0) {
    const link = byId('comparison-link');
    link.href = repository + '/compare/' + since.value + '...' + latest;
    link.textContent = (language.value === 'en' ? 'Compare on GitHub' : 'Сравнить на GitHub') +
      ' · ' + since.value + ' → ' + latest + ' ↗';
  }
}

function updateLocation() {
  const url = new URL(location.href);
  url.searchParams.set('lang', language.value);
  if (since.value) url.searchParams.set('since', since.value);
  else url.searchParams.delete('since');
  if (byId(url.hash.slice(1))?.hidden) url.hash = '';
  history.replaceState(null, '', url);
}

function translate() {
  const lang = language.value;
  const en = lang === 'en';
  document.documentElement.lang = lang;
  document.title = en ? 'Changelog — Fleet' : 'История изменений — Fleet';
  document.querySelector('meta[name=description]').content = en
    ? 'Read the release history of Fleet for macOS and Linux. Compare versions and download any release.'
    : 'Что изменилось в каждом выпуске Fleet для macOS и Linux. Сравните версии и скачайте нужную сборку.';
  translations.forEach(([element, text]) => { element.textContent = en ? text : element.dataset.ru; });
  language.setAttribute('aria-label', en ? 'Language' : 'Язык');
  byId('menu').setAttribute('aria-label', en ? 'Menu' : 'Меню');
  document.querySelectorAll('[data-home]').forEach(a => {
    a.href = '../?lang=' + lang + a.hash;
  });
  const ext = en ? '.md' : '.ru.md';
  document.querySelector('[data-doc]').href = '../docs/' + (en ? '' : 'ru/');
  document.querySelector('.source').href = repository + '/blob/main/CHANGELOG' + ext;
  const image = byId('menu-shot');
  image.src = '../docs/screenshots/' + (en ? '' : 'ru/') + 'menu-bar-popover-light.webp?v=' + latest.slice(1);
  image.alt = en ? 'Fleet jobs grouped by project in the macOS menu' : 'Задачи по проектам в меню Fleet';
  document.querySelectorAll('time').forEach(item => {
    item.textContent = new Intl.DateTimeFormat(en ? 'en-US' : 'ru-RU', {
      year: 'numeric', month: 'short', day: 'numeric', timeZone: 'UTC'
    }).format(new Date(item.dateTime));
  });
  applyFilter();
}

function menu(open) {
  byId('links').classList.toggle('visible', open);
  byId('menu').setAttribute('aria-expanded', String(open));
}

byId('menu').onclick = () => menu(!byId('links').classList.contains('visible'));
document.addEventListener('click', event => {
  if (!byId('menu').contains(event.target)) menu(false);
});
document.addEventListener('keydown', event => {
  if (event.key === 'Escape' && byId('links').classList.contains('visible')) {
    menu(false);
    byId('menu').focus();
  }
});
language.value = query.searchParams.get('lang') === 'ru' ? 'ru' : 'en';
const start = query.searchParams.get('since');
if ([...since.options].some(option => option.value === start)) since.value = start;
language.onchange = () => { translate(); updateLocation(); };
since.onchange = () => { applyFilter(); updateLocation(); };
byId('reset').onclick = () => {
  since.value = '';
  since.onchange();
  since.focus();
};
document.querySelector('.picker').hidden = false;
translate();
if (location.hash && byId(location.hash.slice(1))?.hidden) {
  since.value = '';
  since.onchange();
}
