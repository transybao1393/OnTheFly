// The ghost-pointer overlay (window label "overlay"): a transparent,
// click-through window the shell lays over one display. It draws OnTheFly's
// own pointer so the person can see what is being done without their real
// pointer moving.
//
// Purely event-driven. Movement is a CSS transition and the cues are one-shot
// CSS animations: there is no animation loop, no timer, and no work at all
// while the pointer is still or hidden.

import { events, type PointerKind } from "./api";
import { ensureBackend } from "./dom";

/** Room the name tag and cues need to the right of and below the tip, in px.
 *  Closer to the edge than this and they flip to the other side, so they
 *  never leave the screen. */
const ROOM_X = 104;
const ROOM_Y = 56;

let ghost: HTMLElement;
let shown = false;
let fx = 0;
let fy = 0;

function clamp01(n: unknown): number {
  const v = typeof n === "number" && Number.isFinite(n) ? n : 0;
  return Math.min(1, Math.max(0, v));
}

function place(): void {
  const x = Math.round(fx * window.innerWidth);
  const y = Math.round(fy * window.innerHeight);
  ghost.style.transform = `translate3d(${x}px, ${y}px, 0)`;
}

/** Restart a one-shot CSS animation. */
function cue(name: "cue-click" | "cue-scroll"): void {
  ghost.classList.remove(name);
  void ghost.offsetWidth; // let the browser see the class go, so the animation starts again
  ghost.classList.add(name);
}

function onPointer(p: { x: number; y: number; pointer: PointerKind }): void {
  const x = clamp01(p.x);
  const y = clamp01(p.y);
  const moved = shown && (x !== fx || y !== fy);
  fx = x;
  fy = y;

  ghost.classList.toggle("flip-x", fx * window.innerWidth > window.innerWidth - ROOM_X);
  ghost.classList.toggle("flip-y", fy * window.innerHeight > window.innerHeight - ROOM_Y);
  ghost.classList.remove("cue-click", "cue-scroll");
  // A cue plays when the pointer arrives, not while it is still travelling.
  ghost.style.setProperty("--cue-delay", moved ? "280ms" : "0ms");

  place();
  if (!shown) {
    void ghost.offsetWidth; // commit the position first, so it fades in where it belongs
    ghost.classList.add("visible");
    shown = true;
  }

  switch (p.pointer) {
    case "click":
      ghost.classList.remove("held");
      cue("cue-click");
      break;
    case "press":
    case "drag":
      ghost.classList.add("held"); // stays until release
      break;
    case "release":
      ghost.classList.remove("held");
      cue("cue-click");
      break;
    case "scroll":
      cue("cue-scroll");
      break;
    default: // "move", and any kind added later
      ghost.classList.remove("held");
  }
}

function onHide(): void {
  shown = false;
  ghost.classList.remove("visible", "held", "cue-click", "cue-scroll");
}

async function main(): Promise<void> {
  await ensureBackend("overlay");
  const el = document.getElementById("ghost");
  if (!el) return;
  ghost = el;
  await Promise.all([events.onGhostPointer(onPointer), events.onGhostPointerHide(onHide)]);
  // The shell may move the window to another display or the resolution may change.
  window.addEventListener("resize", () => {
    if (shown) place();
  });
}

void main();
