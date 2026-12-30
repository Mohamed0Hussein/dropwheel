import { h } from "../lib/dom";
import { showSound } from "./sound";
import type { PanelFactory } from "./types";
import { hint, section, segmented, slider, toggle } from "./widgets";

const MAX_DB = 20;

export const volumePanel: PanelFactory = (ctx) => {
  const sound = ctx.sound;
  if (!sound) return { params: () => null, applyLabel: "Change volume" };
  showSound(ctx, sound);
  let mode: "even" | "change" = "even";
  let gainDb = 0;
  let mono = false;

  const gain = slider("Change", -MAX_DB, MAX_DB, gainDb, 0.5);
  const about = hint("Makes each file as loud as it can be without distortion. Good for quiet recordings.");
  const warning = h("p", { class: "hint hint--warn" }, "The loudest parts will be distorted.");

  const refresh = () => {
    gain.setLabel(`${gainDb > 0 ? "+" : gainDb < 0 ? "−" : ""}${Math.abs(gainDb)} dB`);
    gain.element.hidden = mode !== "change";
    about.hidden = mode !== "even";
    warning.hidden = mode !== "change" || sound.peak * 10 ** (gainDb / 20) <= 1;
    ctx.changed();
  };
  gain.input.addEventListener("input", () => {
    gainDb = Number(gain.input.value);
    refresh();
  });
  const modes = segmented(
    "Volume",
    [
      { value: "even", text: "Normalise" },
      { value: "change", text: "Louder or quieter" },
    ],
    mode,
    (value) => {
      mode = value;
      refresh();
    },
  );
  const toMono = toggle("Mix to mono", (on) => {
    mono = on;
    refresh();
  });

  ctx.panel.replaceChildren(
    section("Volume", modes, gain.element, about, warning),
    ...(sound.channels > 1 || ctx.info.files.length > 1
      ? [section("Channels", toMono.element, hint("For speech recorded on one side only."))]
      : []),
    ...(sound.playPath ? [hint("Playing here is always the original.")] : []),
  );
  refresh();

  return {
    applyLabel: "Change volume",
    params: () =>
      mode === "change" && gainDb === 0 && !mono
        ? null
        : { type: "volume", gainDb: mode === "change" ? gainDb : 0, normalize: mode === "even", mono },
  };
};
