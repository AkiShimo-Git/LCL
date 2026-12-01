const launcher = document.querySelector('main.launcher');
const tooltip = document.createElement('div');
tooltip.id = 'launcher-tooltip';
tooltip.className = 'launcher-tooltip';
tooltip.setAttribute('role', 'tooltip');
tooltip.setAttribute('popover', 'manual');
launcher.append(tooltip);

const triggerFor = (target) => target instanceof Element
  ? target.closest('[data-tooltip]')
  : null;

let trigger;
let timer;
let pointerAnchor;

function hide() {
  clearTimeout(timer);
  observer.disconnect();
  if (tooltip.matches(':popover-open')) tooltip.hidePopover();
  const description = trigger?.getAttribute('aria-describedby')?.split(/\s+/);
  if (description?.includes(tooltip.id)) {
    const otherDescriptions = description.filter((id) => id !== tooltip.id);
    if (otherDescriptions.length) trigger.setAttribute('aria-describedby', otherDescriptions.join(' '));
    else trigger.removeAttribute('aria-describedby');
  }
  trigger = null;
  pointerAnchor = null;
}

function position() {
  const anchor = trigger.getBoundingClientRect();
  const bubble = tooltip.getBoundingClientRect();
  const edge = 8;
  const width = document.documentElement.clientWidth;
  const height = document.documentElement.clientHeight;
  const below = pointerAnchor ? pointerAnchor.y + 15 : anchor.bottom + edge;
  const above = (pointerAnchor?.y ?? anchor.top) - bubble.height - edge;
  const left = pointerAnchor ? pointerAnchor.x + 10 : anchor.left + (anchor.width - bubble.width) / 2;
  const top = below + bubble.height > height - edge && above >= edge ? above : below;
  tooltip.dataset.side = top === above ? 'above' : 'below';
  tooltip.style.left = Math.max(edge, Math.min(left, width - bubble.width - edge)) + 'px';
  tooltip.style.top = Math.max(edge, Math.min(top, height - bubble.height - edge)) + 'px';
}

function show() {
  const text = trigger?.dataset.tooltip?.trim();
  if (!text || !trigger.isConnected) {
    hide();
    return;
  }
  tooltip.textContent = text;
  tooltip.showPopover();
  position();
  const label = trigger.getAttribute('aria-label') ?? trigger.textContent.trim();
  if (label !== text) {
    const description = trigger.getAttribute('aria-describedby');
    trigger.setAttribute('aria-describedby', description ? description + ' ' + tooltip.id : tooltip.id);
  }
}

const observer = new MutationObserver(() => {
  if (!launcher.contains(trigger) || !trigger.dataset.tooltip?.trim()) {
    hide();
  } else if (tooltip.matches(':popover-open') && tooltip.textContent !== trigger.dataset.tooltip.trim()) {
    tooltip.textContent = trigger.dataset.tooltip.trim();
    position();
  }
});

function schedule(next, pointer) {
  if (next === trigger) return;
  hide();
  if (!next?.dataset.tooltip?.trim()) return;
  trigger = next;
  if (pointer && !trigger.matches('.nav-button, .window-controls button')) {
    pointerAnchor = { x: pointer.clientX, y: pointer.clientY };
  }
  observer.observe(launcher, { childList: true, subtree: true, attributes: true, attributeFilter: ['data-tooltip'] });
  timer = setTimeout(show, 180);
}

launcher.addEventListener('pointerover', (event) => {
  if (event.pointerType !== 'touch') schedule(triggerFor(event.target), event);
});
launcher.addEventListener('pointermove', (event) => {
  if (pointerAnchor && !tooltip.matches(':popover-open')) {
    pointerAnchor.x = event.clientX;
    pointerAnchor.y = event.clientY;
  }
});
launcher.addEventListener('pointerout', (event) => {
  if (trigger && triggerFor(event.target) === trigger && triggerFor(event.relatedTarget) !== trigger) hide();
});
launcher.addEventListener('focusin', (event) => {
  if (event.target.matches(':focus-visible')) schedule(triggerFor(event.target));
});
launcher.addEventListener('focusout', (event) => {
  if (trigger && triggerFor(event.target) === trigger) hide();
});
launcher.addEventListener('pointerdown', hide, true);
launcher.addEventListener('scroll', hide, true);
launcher.addEventListener('keydown', (event) => {
  if (event.key === 'Escape') hide();
}, true);
window.addEventListener('resize', hide);
window.addEventListener('blur', hide);
