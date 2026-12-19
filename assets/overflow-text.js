(() => {
  const launcher = document.querySelector('main.launcher');
  if (!launcher || launcher.dataset.overflowReady) return;
  launcher.dataset.overflowReady = 'true';

  const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
  const layer = document.createElement('div');
  const text = document.createElement('span');
  layer.className = 'overflow-text-layer';
  layer.setAttribute('aria-hidden', 'true');
  layer.hidden = true;
  layer.append(text);
  launcher.append(layer);

  let hovered;
  let focused;
  let active;
  let animation;
  let scheduled;
  const inputTypes = new Set(['text', 'search', 'url', 'email', 'tel']);

  function stop() {
    animation?.cancel();
    animation = null;
    active?.removeAttribute('data-overflow-scrolling');
    active = null;
    layer.hidden = true;
    text.textContent = '';
  }

  function candidates(target) {
    if (!(target instanceof Element)) return [];
    const control = target.closest('button, label, a, select, .row, .setting-copy') || target;
    return [...new Set([target, control, ...control.querySelectorAll('input, span, strong, small, h1, h2, h3, p')])];
  }

  function prepare(element) {
    if (!launcher.contains(element) || element.closest('[hidden], [inert], .launcher-tooltip, .overflow-text-layer')) return false;
    const input = element instanceof HTMLInputElement;
    if (input && (!inputTypes.has(element.type) || element.disabled)) return false;
    if (!input && (element.children.length || !element.textContent.trim())) return false;
    if (input && element === document.activeElement && element.value && !element.readOnly) return false;

    const style = getComputedStyle(element);
    if (!input && (style.whiteSpace !== 'nowrap' || !['hidden', 'clip'].includes(style.overflowX))) return false;
    const bounds = element.getBoundingClientRect();
    const left = parseFloat(style.paddingLeft) + parseFloat(style.borderLeftWidth);
    const right = parseFloat(style.paddingRight) + parseFloat(style.borderRightWidth);
    const width = bounds.width - left - right;
    if (width <= 0 || bounds.height <= 0) return false;

    const placeholder = input && !element.value;
    const source = input ? element.value || element.placeholder : element.textContent;
    const textStyle = placeholder ? getComputedStyle(element, '::placeholder') : style;
    text.style.font = textStyle.font;
    text.style.letterSpacing = textStyle.letterSpacing;
    text.style.textTransform = textStyle.textTransform;
    text.style.fontKerning = textStyle.fontKerning;
    text.style.color = textStyle.color;
    text.style.opacity = textStyle.opacity;
    text.textContent = source;
    layer.hidden = false;
    layer.style.left = `${bounds.left + left}px`;
    layer.style.top = `${bounds.top + parseFloat(style.borderTopWidth)}px`;
    layer.style.width = `${width}px`;
    layer.style.height = `${bounds.height - parseFloat(style.borderTopWidth) - parseFloat(style.borderBottomWidth)}px`;
    const distance = text.getBoundingClientRect().width - width;
    if (distance <= 1) {
      layer.hidden = true;
      return false;
    }

    active = element;
    element.setAttribute('data-overflow-scrolling', 'true');
    const travel = Math.max(1200, distance / 28 * 1000);
    const duration = travel * 2 + 2600;
    const pause = 1300 / duration;
    animation = text.animate([
      { transform: 'translateX(0)', offset: 0 },
      { transform: 'translateX(0)', offset: pause },
      { transform: `translateX(-${distance}px)`, offset: .5 },
      { transform: `translateX(-${distance}px)`, offset: .5 + pause },
      { transform: 'translateX(0)', offset: 1 },
    ], { duration, iterations: Infinity, easing: 'linear' });
    return true;
  }

  function refresh() {
    cancelAnimationFrame(scheduled);
    stop();
    if (reducedMotion.matches || launcher.dataset.theme !== 'material-design') return;
    const elements = [...new Set([...candidates(focused), ...candidates(hovered)])];
    elements.some(prepare);
  }

  function schedule() {
    cancelAnimationFrame(scheduled);
    scheduled = requestAnimationFrame(refresh);
  }

  launcher.addEventListener('pointerover', event => {
    if (event.pointerType === 'touch') return;
    hovered = event.target;
    schedule();
  });
  launcher.addEventListener('pointerout', event => {
    if (event.pointerType === 'touch') return;
    hovered = event.relatedTarget instanceof Node && launcher.contains(event.relatedTarget) ? event.relatedTarget : null;
    schedule();
  });
  launcher.addEventListener('focusin', event => { focused = event.target; schedule(); });
  launcher.addEventListener('focusout', () => { focused = null; schedule(); });
  launcher.addEventListener('input', () => { stop(); schedule(); });
  launcher.addEventListener('keydown', event => {
    if (event.target instanceof HTMLInputElement && event.target.value) stop();
  });
  launcher.addEventListener('scroll', stop, true);
  window.addEventListener('resize', schedule);
  window.addEventListener('blur', stop);
  reducedMotion.addEventListener('change', schedule);
  new MutationObserver(records => {
    if (!active) return;
    if (!active.isConnected) {
      stop();
    } else if (records.some(record => active.contains(record.target))) {
      schedule();
    }
  }).observe(launcher, { childList: true, characterData: true, subtree: true });
  new MutationObserver(schedule).observe(launcher, {
    attributes: true, attributeFilter: ['data-theme', 'data-md3-mode', 'data-md3-palette'],
  });
})();
