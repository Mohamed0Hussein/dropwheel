// The stage for sound files: a waveform with playback.
import { convertFileSrc } from "@tauri-apps/api/core";

import { h, svg } from "../lib/dom";
import type { FileKind, SoundInfo } from "../lib/ipc";
import { formatTime } from "../lib/time";
import type { PanelContext } from "./types";

const SOUND: ReadonlySet<FileKind> = new Set(["mp3", "m4a", "aac", "wav", "aiff", "flac", "ogg", "opus"]);

export function isSound(kind: FileKind): boolean {
  return SOUND.has(kind);
}

export interface Range {
  start: number;
  end: number;
}

export interface SoundView {
  /** Holds things laid over the waveform, positioned by share of its width. */
  overlay: HTMLElement;
  /** Playback stays within this part. */
  setRange(range: Range): void;
}

function drawing(sound: SoundInfo): SVGSVGElement {
  const n = sound.waveform.length;
  const image = svg("svg", { class: "wave__drawing", viewBox: `0 -1 ${n} 2`, preserveAspectRatio: "none", "aria-hidden": "true" });
  const d = sound.waveform
    .map((peak, i) => {
      const y = Math.max(0.012, Math.min(1, peak)).toFixed(3);
      return `M${i + 0.5} -${y}V${y}`;
    })
    .join("");
  image.append(svg("path", { d }));
  return image;
}

/** Fills the stage with the first file's waveform and, where the WebView can, a player. */
export function showSound(ctx: PanelContext, sound: SoundInfo): SoundView {
  const overlay = h("div", { class: "wave__overlay" });
  const cursor = h("div", { class: "wave__cursor", hidden: true });
  const wave = h("div", { class: "wave" }, drawing(sound), overlay, cursor);
  const channels = sound.channels === 1 ? "mono" : sound.channels === 2 ? "stereo" : `${sound.channels} channels`;
  const facts = [sound.kindLabel, formatTime(sound.seconds), `${sound.rate / 1000} kHz`, channels];
  if (sound.kbps) facts.push(`${sound.kbps} kbps`);
  const position = h("span", { class: "player__time" }, formatTime(0));
  const play = h("button", { type: "button", class: "player__play" }, "Play");
  const player = h("div", { class: "player" }, play, position, h("span", { class: "player__facts" }, facts.join(" · ")));
  ctx.stage.replaceChildren(h("div", { class: "sound" }, wave, player));

  let range: Range = { start: 0, end: sound.seconds };
  if (!sound.playPath) {
    play.hidden = true;
    position.hidden = true;
    return { overlay, setRange: (r) => (range = r) };
  }

  const audio = new Audio(convertFileSrc(sound.playPath));
  audio.preload = "metadata";
  const inRange = () => audio.currentTime >= range.start && audio.currentTime < range.end - 0.02;

  const place = () => {
    cursor.style.left = `${Math.min(100, (audio.currentTime / sound.seconds) * 100)}%`;
    position.textContent = formatTime(audio.currentTime);
  };
  const follow = () => {
    if (audio.paused) return;
    if (audio.currentTime >= range.end) {
      audio.pause();
      audio.currentTime = range.start;
    }
    place();
    requestAnimationFrame(follow);
  };
  play.addEventListener("click", () => {
    if (!audio.paused) {
      audio.pause();
      return;
    }
    if (!inRange()) audio.currentTime = range.start;
    audio.play().catch(() => {
      play.disabled = true;
      position.textContent = "This file cannot be played here.";
    });
  });
  audio.addEventListener("play", () => {
    cursor.hidden = false;
    play.textContent = "Pause";
    follow();
  });
  audio.addEventListener("pause", () => (play.textContent = "Play"));
  audio.addEventListener("seeked", place);
  // Click the waveform to listen from there. Trim's handles stop their own clicks.
  wave.addEventListener("click", (e) => {
    const box = wave.getBoundingClientRect();
    audio.currentTime = ((e.clientX - box.left) / box.width) * sound.seconds;
    cursor.hidden = false;
    place();
  });

  return {
    overlay,
    setRange(r) {
      range = r;
      if (!audio.paused && !inRange()) audio.currentTime = range.start;
    },
  };
}
