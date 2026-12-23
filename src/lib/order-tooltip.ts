/** Share one filename tooltip outside the scrolling list of order cards. */
export function createOrderTooltip(tip: HTMLElement) {
  let owner: HTMLElement | null = null;
  let listeners: AbortController | undefined;

  function hide() {
    listeners?.abort();
    owner?.removeAttribute("aria-describedby");
    owner = null;
    tip.hidden = true;
  }

  function position(anchor: DOMRect) {
    const gap = 8;
    const left = anchor.left + (anchor.width - tip.offsetWidth) / 2;
    const above = anchor.top - gap - tip.offsetHeight;
    const top = above >= gap ? above : anchor.bottom + gap;
    tip.style.left = Math.max(gap, Math.min(left, innerWidth - tip.offsetWidth - gap)) + "px";
    tip.style.top = Math.max(gap, Math.min(top, innerHeight - tip.offsetHeight - gap)) + "px";
  }

  function reposition() {
    if (owner) position(owner.getBoundingClientRect());
  }

  function show(card: HTMLElement, name: string) {
    if (owner === card) return;
    hide();
    owner = card;
    tip.textContent = name;
    tip.hidden = false;
    card.setAttribute("aria-describedby", tip.id);
    reposition();

    listeners = new AbortController();
    const { signal } = listeners;
    window.addEventListener("blur", hide, { signal });
    window.addEventListener("resize", hide, { signal });
    // Tab and keyboard reordering can scroll the newly focused card into view.
    window.addEventListener(
      "scroll",
      (event) => {
        const scroller = event.target;
        if (!(scroller instanceof Element)) return hide();
        if (!scroller.contains(card)) return;
        if (!card.matches(":focus-visible")) return hide();
        const rect = card.getBoundingClientRect();
        const bounds = scroller.getBoundingClientRect();
        if (
          rect.right <= bounds.left ||
          rect.left >= bounds.right ||
          rect.bottom <= bounds.top ||
          rect.top >= bounds.bottom
        )
          return hide();
        position(rect);
      },
      { capture: true, signal },
    );
  }

  function bind(card: HTMLElement, name: string) {
    function dismiss() {
      if (owner === card) hide();
    }
    // WebKit also sends pointermove under a stationary cursor after keyboard scrolling.
    card.addEventListener("pointermove", (event) => {
      if (event.buttons || event.pointerType === "touch") return;
      if (event.movementX === 0 && event.movementY === 0) return;
      show(card, name);
    });
    card.addEventListener("pointerleave", dismiss);
    card.addEventListener("pointerdown", hide);
    card.addEventListener("focus", () => {
      if (card.matches(":focus-visible")) show(card, name);
    });
    card.addEventListener("blur", dismiss);
    card.addEventListener("keydown", (event) => {
      if (event.key === "Escape") hide();
    });
  }

  return { bind, hide, reposition };
}
