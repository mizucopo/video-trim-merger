// jsdom doesn't implement modal dialogs. Mirror the focus and asynchronous close event.
export function mockDialogs(): void {
  const previous = new WeakMap<HTMLDialogElement, HTMLElement>();
  Object.assign(HTMLDialogElement.prototype, {
    showModal(this: HTMLDialogElement) {
      if (document.activeElement instanceof HTMLElement) previous.set(this, document.activeElement);
      this.open = true;
      this.querySelector<HTMLElement>("[autofocus]")?.focus();
    },
    close(this: HTMLDialogElement) {
      if (!this.open) return;
      this.open = false;
      if (document.activeElement instanceof HTMLElement && this.contains(document.activeElement)) {
        document.activeElement.blur();
        previous.get(this)?.focus();
      }
      queueMicrotask(() => this.dispatchEvent(new Event("close")));
    },
  });
}
