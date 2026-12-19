const menu = document.getElementById('launcher-commands');
const search = menu.querySelector('input');
const options = [...menu.querySelectorAll('.picker-item')];
const empty = menu.querySelector('[role="status"]');

function filter() {
  const query = search.value.trim().toLowerCase();
  for (const option of options) option.hidden = !option.textContent.toLowerCase().includes(query);
  empty.hidden = options.some(option => !option.hidden);
  menu.querySelector('.command-options').scrollTop = 0;
}

search.addEventListener('input', filter);
menu.addEventListener('close', () => {
  search.value = '';
  filter();
});
menu.addEventListener('click', event => {
  if (event.target.closest('.picker-item')) menu.close();
  if (event.target !== menu) return;
  const rect = menu.getBoundingClientRect();
  if (event.clientX < rect.left || event.clientX > rect.right ||
      event.clientY < rect.top || event.clientY > rect.bottom) menu.close();
});
menu.addEventListener('keydown', event => {
  if (event.isComposing) return;
  const visible = options.filter(option => !option.hidden);
  if (event.key === 'Enter' && event.target === search) {
    event.preventDefault();
    visible[0]?.click();
  } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    event.preventDefault();
    const items = [search, ...visible];
    const next = items.indexOf(event.target) + (event.key === 'ArrowDown' ? 1 : -1);
    items[(next + items.length) % items.length].focus();
  }
});
