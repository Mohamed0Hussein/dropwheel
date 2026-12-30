// The error boundary: what a window does when its own code fails unexpectedly.
//
// Every page imports this first, so that it is in place before the rest runs, and names
// what suits it in <body data-boundary>:
//
//   page     Before the page is ready, a message with Reload and Close replaces it. After
//            that, a bar at the top: the work in the window may well be intact.
//   compact  The shelf, too small for either: the whole window becomes a reload button.
//   hide     The radial menu, which is transparent and on top of everything: a broken one
//            must not stay in the way. It hides, and reloads for the next drop.
//
// Every error also goes to the app's log.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

import { h } from "./dom";
import { describeError, isHarmless } from "./errors";
import { EVENTS } from "./ipc";

/** A page stuck in a loop of errors must not fill the log. */
const MAX_REPORTS = 20;
/** How often the radial menu may reload before it stays hidden. */
const MAX_RELOADS = 3;
const RELOADS_KEY = "boundary-reloads";

let ready = false;
let reports = 0;
let failed = false;

/** Call once the page works, so that a later error does not replace it. */
export function pageReady(): void {
  ready = true;
  sessionStorage.removeItem(RELOADS_KEY);
}

/** Handles an error as if nothing had caught it. */
export function reportError(error: unknown): void {
  const message = describeError(error);
  console.error(error);
  if (reports < MAX_REPORTS) {
    reports += 1;
    invoke("report_error", { message }).catch(() => {});
  }
  const kind = document.body.dataset["boundary"];
  if (kind === "hide") hideAndReload();
  else if (kind === "compact") {
    if (!ready) showCompact();
  } else if (ready) showBar();
  else showPage();
}

function reload(): void {
  window.location.reload();
}

function showPage(): void {
  if (failed) return;
  failed = true;
  const again = h("button", { type: "button", class: "primary" }, "Reload");
  const close = h("button", { type: "button" }, "Close");
  again.addEventListener("click", reload);
  close.addEventListener("click", () => void getCurrentWindow().close());
  document.body.replaceChildren(
    h(
      "main",
      { class: "boundary", role: "alert" },
      h("h1", {}, "This window ran into a problem"),
      h("p", {}, "Your files were not changed. Reloading usually helps."),
      h("div", { class: "boundary__buttons" }, close, again),
    ),
  );
  again.focus();
}

function showBar(): void {
  if (document.querySelector(".boundary-bar")) return;
  const again = h("button", { type: "button" }, "Reload");
  const dismiss = h("button", { type: "button" }, "Dismiss");
  const bar = h("div", { class: "boundary-bar", role: "alert" }, h("span", {}, "Something went wrong in this window."), again, dismiss);
  again.addEventListener("click", reload);
  dismiss.addEventListener("click", () => bar.remove());
  document.body.append(bar);
}

function showCompact(): void {
  if (failed) return;
  failed = true;
  const again = h("button", { type: "button", class: "boundary-compact", role: "alert" }, "Something went wrong. Click to reload.");
  again.addEventListener("click", reload);
  document.body.replaceChildren(again);
}

function hideAndReload(): void {
  if (failed) return;
  failed = true;
  const hide = () => invoke("radial_hide").catch(() => {});
  const reloads = Number(sessionStorage.getItem(RELOADS_KEY) ?? 0);
  if (reloads < MAX_RELOADS) {
    sessionStorage.setItem(RELOADS_KEY, String(reloads + 1));
    void hide().then(reload);
  } else {
    // It fails every time. Get out of the way of each drop.
    void hide();
    void listen(EVENTS.radialOpen, hide);
  }
}

window.addEventListener("error", (e) => {
  if (!isHarmless(e.message)) reportError(e.error ?? e.message);
});
window.addEventListener("unhandledrejection", (e) => reportError(e.reason));
