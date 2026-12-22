// jsdom has no media queries, and Svelte reads one when the shared components load.
window.matchMedia ??= () => new EventTarget() as MediaQueryList;
