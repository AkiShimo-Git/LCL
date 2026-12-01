(() => {
  if (!CSS.supports('appearance: base-select') || !CSS.supports('selector(select::picker(select))')) return;

  let pressed;
  const openKeys = new Set([' ', 'Enter', 'ArrowUp', 'ArrowDown', 'F4']);
  const getSelect = event => event.target.closest?.('select.download-select');

  function animatePicker(select) {
    requestAnimationFrame(() => {
      if (!select.isConnected || !select.matches(':open') || select.hasAttribute('data-picker-pressed')) return;
      const position = getComputedStyle(select, '::picker(select)').positionArea;
      select.dataset.pickerDirection = position?.startsWith('self-start ') ? 'up' : 'down';
    });
  }

  document.addEventListener('pointerdown', event => {
    const select = getSelect(event);
    if (!select || !event.isPrimary || event.button !== 0 || select.matches(':open')) return;
    delete select.dataset.pickerDirection;
    select.dataset.pickerPressed = '';
    pressed = { select, pointerId: event.pointerId };
  }, true);

  function releasePointer(event) {
    if (pressed?.pointerId !== event.pointerId) return;
    const { select } = pressed;
    pressed = undefined;
    delete select.dataset.pickerPressed;
    if (event.type === 'pointerup') animatePicker(select);
  }

  window.addEventListener('pointerup', releasePointer, true);
  window.addEventListener('pointercancel', releasePointer, true);
  window.addEventListener('blur', () => {
    if (!pressed) return;
    delete pressed.select.dataset.pickerPressed;
    pressed = undefined;
  });

  document.addEventListener('keydown', event => {
    const select = getSelect(event);
    if (!select || !openKeys.has(event.key) || select.matches(':open')) return;
    delete select.dataset.pickerDirection;
    animatePicker(select);
  }, true);
})();
