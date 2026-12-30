import { h } from "../lib/dom";
import { formatTime, parseTime } from "../lib/time";
import { showSound } from "./sound";
import type { PanelFactory } from "./types";
import { hint, section, slider } from "./widgets";

/** The shortest part that can be kept, in seconds. */
const SHORTEST = 0.1;
const MAX_FADE = 10;

type Edge = "start" | "end";

export const trimPanel: PanelFactory = (ctx) => {
  const sound = ctx.sound;
  if (!sound) return { params: () => null, applyLabel: "Trim" };
  const view = showSound(ctx, sound);
  const total = sound.seconds;
  const shortest = Math.min(SHORTEST, total);
  const range = { start: 0, end: total };
  const fades = { in: 0, out: 0 };

  const before = h("div", { class: "wave__cut" });
  const after = h("div", { class: "wave__cut" });
  const handles = { start: handle("start"), end: handle("end") };
  view.overlay.append(before, after, handles.start, handles.end);

  const fields = { start: field("start"), end: field("end") };
  const kept = h("p", { class: "meta__summary" });

  function set(edge: Edge, seconds: number): void {
    if (edge === "start") range.start = Math.max(0, Math.min(seconds, range.end - shortest));
    else range.end = Math.min(total, Math.max(seconds, range.start + shortest));
    refresh();
  }

  function handle(edge: Edge): HTMLElement {
    const el = h("div", {
      class: `wave__handle wave__handle--${edge}`,
      role: "slider",
      tabindex: 0,
      "aria-label": edge === "start" ? "Start" : "End",
      "aria-valuemin": 0,
      "aria-valuemax": total,
    });
    el.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      el.focus();
      el.setPointerCapture(e.pointerId);
    });
    el.addEventListener("pointermove", (e) => {
      if (!el.hasPointerCapture(e.pointerId)) return;
      const box = view.overlay.getBoundingClientRect();
      set(edge, ((e.clientX - box.left) / box.width) * total);
    });
    el.addEventListener("click", (e) => e.stopPropagation());
    el.addEventListener("keydown", (e) => {
      const step = e.shiftKey ? 1 : 0.1;
      const by = { ArrowLeft: -step, ArrowDown: -step, ArrowRight: step, ArrowUp: step }[e.key];
      if (by === undefined) return;
      e.preventDefault();
      set(edge, range[edge] + by);
    });
    return el;
  }

  function field(edge: Edge): HTMLInputElement {
    const input = h("input", { type: "text", inputmode: "decimal", autocomplete: "off", spellcheck: "false" });
    input.addEventListener("change", () => {
      const seconds = parseTime(input.value);
      if (seconds === null) refresh();
      else set(edge, seconds);
    });
    return input;
  }

  function refresh(): void {
    const share = (seconds: number) => `${(seconds / total) * 100}%`;
    before.style.width = share(range.start);
    after.style.width = share(total - range.end);
    after.style.left = share(range.end);
    for (const edge of ["start", "end"] as const) {
      handles[edge].style.left = share(range[edge]);
      handles[edge].setAttribute("aria-valuenow", range[edge].toFixed(1));
      handles[edge].setAttribute("aria-valuetext", formatTime(range[edge]));
      fields[edge].value = formatTime(range[edge]);
    }
    kept.textContent = `Keeps ${formatTime(range.end - range.start)} of ${formatTime(total)}`;
    fadeIn.setLabel(fades.in ? `${fades.in.toFixed(1)} s` : "Off");
    fadeOut.setLabel(fades.out ? `${fades.out.toFixed(1)} s` : "Off");
    view.setRange(range);
    ctx.changed();
  }

  const fadeIn = slider("Fade in", 0, MAX_FADE, 0, 0.5);
  const fadeOut = slider("Fade out", 0, MAX_FADE, 0, 0.5);
  fadeIn.input.addEventListener("input", () => {
    fades.in = Number(fadeIn.input.value);
    refresh();
  });
  fadeOut.input.addEventListener("input", () => {
    fades.out = Number(fadeOut.input.value);
    refresh();
  });

  ctx.panel.replaceChildren(
    section(
      "Keep",
      h("div", { class: "pair" }, h("label", {}, "From", fields.start), h("label", {}, "To", fields.end)),
      kept,
      hint("Drag the two handles on the waveform, or move them with the arrow keys. Shift moves a second at a time."),
    ),
    section("Fade", fadeIn.element, fadeOut.element),
    ...(ctx.info.files.length > 1 ? [hint("The same times are kept in every file.")] : []),
  );
  refresh();

  return {
    applyLabel: "Trim",
    params: () => {
      const end = range.end >= total - 0.001 ? null : range.end;
      if (range.start === 0 && end === null && !fades.in && !fades.out) return null;
      return { type: "trim", start: range.start, end, fadeIn: fades.in, fadeOut: fades.out };
    },
  };
};
