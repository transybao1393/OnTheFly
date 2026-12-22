// Tiny DOM helpers shared by both windows. Dynamic text is only ever set
// through textContent (never innerHTML): much of it comes from the model or
// from other apps' window titles and is untrusted.

export function $<T extends HTMLElement = HTMLElement>(id: string): T {
  const el = document.getElementById(id);
  if (!el) throw new Error(`missing element #${id}`);
  return el as T;
}

type Attrs = Record<string, string | boolean | undefined>;

/** Create an element. `text` is set as textContent. */
export function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attrs: Attrs = {},
  text?: string,
): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === undefined || v === false) continue;
    if (k === "class") el.className = String(v);
    else el.setAttribute(k, v === true ? "" : v);
  }
  if (text !== undefined) el.textContent = text;
  return el;
}

/** Turn anything thrown by invoke() into a short readable message. */
export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  if (e && typeof e === "object" && "message" in e) return String((e as { message: unknown }).message);
  return String(e);
}

/** True inside the Tauri webview, false in a plain browser (dev preview). */
export function inTauri(): boolean {
  return "__TAURI_INTERNALS__" in window;
}

/**
 * In a plain browser during `pnpm dev`, load the mock shell so the UI can be
 * looked at without Rust. The import.meta.env.DEV guard lets the bundler drop
 * the mock from production builds entirely.
 */
export async function ensureBackend(label: "bar" | "settings" | "overlay"): Promise<void> {
  if (import.meta.env.DEV && !inTauri()) {
    const mock = await import("./dev/mock");
    mock.install(label);
  }
}
