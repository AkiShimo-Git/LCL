for (const tabs of document.querySelectorAll(".page-tabs:not([data-highlight-ready])")) {
    const highlight = tabs.querySelector(".page-tab-highlight");
    let previous = null;

    function positionHighlight() {
        const selected = tabs.querySelector('.page-tab[aria-pressed="true"]');
        if (!selected) return;
        const left = selected.offsetLeft;
        const right = tabs.clientWidth - left - selected.offsetWidth;

        if (previous !== null && previous !== selected) {
            tabs.dataset.stretch = left > highlight.offsetLeft ? "right" : "left";
        }
        tabs.style.setProperty("--highlight-left", `${left}px`);
        tabs.style.setProperty("--highlight-right", `${right}px`);
        previous = selected;
    }

    positionHighlight();
    tabs.dataset.highlightReady = "";
    const selection = new MutationObserver(positionHighlight);
    selection.observe(tabs, {
        attributes: true,
        attributeFilter: ["aria-pressed"],
        childList: true,
        subtree: true,
    });

    const layout = new ResizeObserver(() => {
        if (!tabs.isConnected) {
            layout.disconnect();
            selection.disconnect();
            return;
        }
        positionHighlight();
    });
    layout.observe(tabs);
}
