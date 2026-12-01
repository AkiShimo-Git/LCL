const input = document.getElementById('pagination-page-input');
if (!input) return;

let accepted = input.value;
input.addEventListener('input', event => {
    if (event.isComposing) return;
    const value = input.value;
    if (value === '') {
        accepted = '';
    } else if (/^[0-9]+$/.test(value) && /[1-9]/.test(value)) {
        const digits = value.replace(/^0+/, '');
        const max = input.dataset.maxPage;
        accepted = digits.length > max.length || (digits.length === max.length && digits > max)
            ? max : digits;
    }
    if (input.value !== accepted) input.value = accepted;
});

input.focus();
input.select();
