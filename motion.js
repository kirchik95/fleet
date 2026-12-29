'use strict';

// The moving parts of the home page: the drawing at the top, the film and the four steps.
function createMotion({ $, $$, t }) {
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  const network = $('network');
  const film = $('film-video');
  const cover = $('film-cover');
  const chapters = $$('#chapters button');
  const starts = chapters.map(button => Number(button.dataset.at));
  let paused = false;

  // The drawing stops outside the screen. All its parts share one clock, so they stay in step.
  new IntersectionObserver(([entry]) => network.classList.toggle('away', !entry.isIntersecting)).observe(network);

  const steps = $('steps');
  if (!reduced.matches) {
    steps.classList.add('ready');
    const watcher = new IntersectionObserver(entries => {
      for (const { isIntersecting, target } of entries) {
        if (!isIntersecting) continue;
        target.classList.add('play');
        watcher.unobserve(target);
      }
    }, { threshold: .6 });
    for (const step of steps.children) watcher.observe(step);
  }

  function showChapter() {
    const now = film.currentTime;
    const current = Math.max(0, starts.findLastIndex(start => now >= start - .05));
    chapters.forEach((button, i) => {
      const end = starts[i + 1] ?? (film.duration || 60);
      const part = i === current ? Math.min(1, Math.max(0, (now - starts[i]) / (end - starts[i]))) : 0;
      button.style.setProperty('--p', part.toFixed(3));
      if (i === current) button.setAttribute('aria-current', 'true');
      else button.removeAttribute('aria-current');
    });
  }

  // Nothing of the film loads before the first click.
  function playFilm(at) {
    if (at !== undefined) film.currentTime = at;
    showChapter();
    film.play().catch(() => { film.controls = true; });
  }

  film.controls = false;
  cover.hidden = false;
  film.onplay = () => {
    film.controls = true;
    cover.hidden = true;
  };
  film.ontimeupdate = film.onseeked = showChapter;
  cover.onclick = () => {
    playFilm();
    film.focus({ preventScroll: true });
  };
  $('start-film').onclick = () => playFilm();
  chapters.forEach((button, i) => { button.onclick = () => playFilm(starts[i]); });
  showChapter();

  $('network-toggle').onclick = () => { paused = !paused; update(); };
  reduced.addEventListener('change', update);

  function update() {
    network.classList.toggle('paused', paused);
    $('network-toggle').hidden = reduced.matches;
    $('network-toggle').setAttribute('aria-label', paused
      ? t('Включить анимацию', 'Play animation') : t('Приостановить анимацию', 'Pause animation'));
    $('network-toggle').querySelector('path').setAttribute('d', paused ? 'M7 4v16l12-8z' : 'M8 5v14m8-14v14');
    cover.setAttribute('aria-label', t('Смотреть видео, 1 минута', 'Watch the video, 1 minute'));
  }
  return update;
}
