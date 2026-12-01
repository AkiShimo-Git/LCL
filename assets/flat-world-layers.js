const list = document.getElementById('flat-world-layers');
if (!list) return;

const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
let rows = Array.from(list.children);
let tops = new Map(rows.map(row => [row, row.offsetTop]));
const animations = new Map();
let drag;
let frame = 0;
let suppressClick = false;

function visualOffset(row) {
    const transform = getComputedStyle(row).transform;
    return transform === 'none' ? 0 : new DOMMatrixReadOnly(transform).m42;
}

function moveVisually(row, to, from = visualOffset(row)) {
    const previous = animations.get(row);
    if (previous?.to === to) return;
    previous?.animation.cancel();
    animations.delete(row);
    row.style.transform = to ? `translateY(${to}px)` : '';
    if (reducedMotion.matches || Math.abs(from - to) < 0.5) return;
    const animation = row.animate(
        [{ transform: `translateY(${from}px)` }, { transform: `translateY(${to}px)` }],
        { duration: 170, easing: 'cubic-bezier(.22,.8,.3,1)' },
    );
    const entry = { animation, to };
    animations.set(row, entry);
    animation.onfinish = () => {
        if (animations.get(row) === entry) animations.delete(row);
    };
}

function clearDrag() {
    const previous = drag;
    drag = undefined;
    cancelAnimationFrame(frame);
    frame = 0;
    if (!previous) return;
    delete previous.row.dataset.layerDragging;
    if (previous.handle.hasPointerCapture(previous.id)) previous.handle.releasePointerCapture(previous.id);
}

function syncRows() {
    const next = Array.from(list.children);
    if (next.length === rows.length && next.every((row, i) => row === rows[i])) return;

    // Keyed rows keep their current animated offsets across a change to the DOM order.
    const before = new Map(next.filter(row => tops.has(row)).map(row => [row, tops.get(row) + visualOffset(row)]));
    for (const { animation } of animations.values()) animation.cancel();
    animations.clear();
    clearDrag();
    rows = next;
    tops = new Map(rows.map(row => [row, row.offsetTop]));
    for (const row of rows) {
        const top = tops.get(row);
        moveVisually(row, 0, (before.get(row) ?? top) - top);
    }
}

function updateDrag() {
    const { row, start, y, startY, scrollTop, startOffset } = drag;
    const originalTop = tops.get(row);
    const position = originalTop + startOffset + y - startY + list.scrollTop - scrollTop;
    const top = Math.max(tops.get(rows[0]), Math.min(tops.get(rows.at(-1)), position));
    row.style.transform = `translateY(${top - originalTop}px)`;

    const center = top + row.offsetHeight / 2;
    let target = start;
    while (target < rows.length - 1 && center > tops.get(rows[target + 1])) target++;
    while (target > 0 && center < tops.get(rows[target - 1]) + rows[target - 1].offsetHeight) target--;
    if (drag.target === target) return;
    drag.target = target;

    rows.forEach((other, index) => {
        if (other === row) return;
        let offset = 0;
        if (start < index && index <= target) offset = -row.offsetHeight;
        if (target <= index && index < start) offset = row.offsetHeight;
        moveVisually(other, offset);
    });
}

function scrollWhileDragging() {
    if (!drag?.active) return;
    const { top, bottom } = list.getBoundingClientRect();
    const edge = 28;
    const speed = Math.max(0, Math.min(edge, drag.y - bottom + edge))
        - Math.max(0, Math.min(edge, top + edge - drag.y));
    const previous = list.scrollTop;
    if (speed) list.scrollTop += speed / 3;
    if (list.scrollTop !== previous) updateDrag();
    frame = requestAnimationFrame(scrollWhileDragging);
}

function finishDrag(commit) {
    if (!drag) return;
    const { active, row, start, target } = drag;
    clearDrag();
    if (!active) return;
    suppressClick = true;

    if (commit && target !== start) {
        const destination = rows[target];
        moveVisually(row, tops.get(destination) - tops.get(row));
        dioxus.send([Number(row.dataset.layerKey), Number(destination.dataset.layerKey)]);
    } else {
        for (const layer of rows) moveVisually(layer, 0);
    }
}

list.addEventListener('pointerdown', event => {
    if (!event.isPrimary || event.button !== 0) return;
    suppressClick = false;
    const handle = event.target.closest('.flat-world-layer-handle');
    if (!handle || handle.closest('button')?.disabled || rows.length < 2) return;
    const row = handle.closest('[data-layer-key]');
    const start = rows.indexOf(row);
    if (start < 0) return;
    drag = {
        row, handle, start, target: start,
        startY: event.clientY, y: event.clientY, scrollTop: list.scrollTop,
        startOffset: 0, id: event.pointerId, active: false,
    };
    handle.setPointerCapture(event.pointerId);
});

list.addEventListener('pointermove', event => {
    if (drag?.id !== event.pointerId) return;
    drag.y = event.clientY;
    if (!drag.active) {
        if (Math.abs(drag.y - drag.startY) < 5) return;
        drag.active = true;
        drag.startOffset = visualOffset(drag.row);
        drag.row.dataset.layerDragging = '';
        const animation = animations.get(drag.row);
        animation?.animation.cancel();
        animations.delete(drag.row);
        frame = requestAnimationFrame(scrollWhileDragging);
    }
    updateDrag();
});

list.addEventListener('scroll', () => {
    if (drag?.active) updateDrag();
}, { passive: true });

list.addEventListener('pointerup', event => {
    if (drag?.id === event.pointerId) finishDrag(!drag.handle.closest('button')?.disabled);
});

for (const type of ['pointercancel', 'lostpointercapture']) {
    list.addEventListener(type, event => {
        if (drag?.id === event.pointerId) finishDrag(false);
    });
}

list.addEventListener('click', event => {
    if (!suppressClick || !event.detail) return;
    suppressClick = false;
    event.preventDefault();
    event.stopImmediatePropagation();
}, true);

function cancelWithEscape(event) {
    if (!drag?.active || event.key !== 'Escape') return;
    event.preventDefault();
    event.stopPropagation();
    finishDrag(false);
}

function cancelOnBlur() {
    finishDrag(false);
}

window.addEventListener('keydown', cancelWithEscape, true);
window.addEventListener('blur', cancelOnBlur);
const changes = new MutationObserver(records => {
    if (!list.isConnected) {
        changes.disconnect();
        clearDrag();
        window.removeEventListener('keydown', cancelWithEscape, true);
        window.removeEventListener('blur', cancelOnBlur);
        dioxus.send(null);
    } else if (records.some(record => record.target === list)) {
        syncRows();
    }
});
changes.observe(document.body, { childList: true, subtree: true });

await dioxus.recv();
