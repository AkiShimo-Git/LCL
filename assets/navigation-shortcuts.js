const launcherReady = () => document.querySelector('main.launcher:not([inert])');
const supportsOpenSelect = CSS.supports('selector(select:open)');
const compactPane = matchMedia('(max-width: 1007px)');
const syncPane = () => dioxus.send(compactPane.matches ? 'compact' : 'wide');
compactPane.addEventListener('change', syncPane);
syncPane();

document.addEventListener('visibilitychange', () => {
  const video = document.querySelector('video.dynamic-background');
  if (!video) return;
  if (document.hidden) video.pause();
  else { video.muted = true; video.play().catch(() => {}); }
});

const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
function syncStarryNight() {
  const video = document.querySelector('.winui-starry video');
  if (!video) return;
  if (document.hidden || reducedMotion.matches) video.pause();
  else { video.muted = true; video.play().catch(() => {}); }
}
document.addEventListener('loadstart', event => {
  if (event.target.matches('.winui-starry video')) syncStarryNight();
}, true);
document.addEventListener('visibilitychange', syncStarryNight);
reducedMotion.addEventListener('change', syncStarryNight);
syncStarryNight();

document.addEventListener('keydown', (event) => {
  if (!launcherReady() || event.isComposing || document.querySelector('dialog[open]')) return;

  if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.code === 'KeyK') {
    const command = document.querySelector('.command-trigger');
    if (command) {
      event.preventDefault();
      if (!event.repeat) command.click();
    }
    return;
  }

  let action;
  if (event.key === 'BrowserBack' || (event.altKey && !event.shiftKey && !event.ctrlKey && !event.metaKey && event.key === 'ArrowLeft')) {
    action = 'back';
  } else if (event.key === 'BrowserForward' || (event.altKey && !event.shiftKey && !event.ctrlKey && !event.metaKey && event.key === 'ArrowRight')) {
    action = 'forward';
  } else if (event.key === 'Escape') {
    if (event.target.matches('.pagination-page-input')) return;
    if (supportsOpenSelect && document.querySelector('select:open')) return;
    const directory = document.querySelector('.directory-trigger[aria-expanded="true"]');
    if (directory) {
      if (directory.closest('.library-directory').contains(event.target)) return;
      event.preventDefault();
      if (!event.repeat) directory.click();
      return;
    }
    action = 'escape';
  } else {
    return;
  }

  event.preventDefault();
  if (!event.repeat) dioxus.send(action);
}, true);

document.addEventListener('pointerup', (event) => {
  if (event.button !== 3 && event.button !== 4) return;
  if (!launcherReady() || document.querySelector('dialog[open]')) return;
  event.preventDefault();
  dioxus.send(event.button === 3 ? 'back' : 'forward');
}, true);

await dioxus.recv();
