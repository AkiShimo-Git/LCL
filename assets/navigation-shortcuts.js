const launcherReady = () => document.querySelector('main.launcher:not([inert])');
const supportsOpenSelect = CSS.supports('selector(select:open)');

document.addEventListener('keydown', (event) => {
  if (!launcherReady() || event.isComposing || document.querySelector('dialog[open]')) return;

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
