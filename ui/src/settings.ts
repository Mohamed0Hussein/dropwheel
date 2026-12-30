import { pageReady, reportError } from "./lib/boundary";

import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open } from "@tauri-apps/plugin-dialog";

import { byId } from "./lib/dom";
import {
  EVENTS,
  checkForUpdates,
  installUpdate,
  openNotices,
  openReleases,
  settingsInfo,
  updateSettings,
  updateStatus,
  type SettingsChange,
  type SettingsInfo,
  type UpdateStatus,
} from "./lib/ipc";
import { lockDownWebview } from "./lib/webview";

lockDownWebview();

const nextRadio = byId<HTMLInputElement>("output-next");
const folderRadio = byId<HTMLInputElement>("output-folder");
const outputPath = byId("output-path");
const chooseButton = byId<HTMLButtonElement>("choose-folder");
const startSwitch = byId<HTMLInputElement>("start-with-windows");
const notifySwitch = byId<HTMLInputElement>("notifications");
const updatesSwitch = byId<HTMLInputElement>("check-for-updates");
const updateText = byId("update-text");
const updateNotes = byId<HTMLButtonElement>("update-notes");
const updateButton = byId<HTMLButtonElement>("update-action");
const shelfSwitch = byId<HTMLInputElement>("shelf-visible");
const status = byId("status");

/** The folder last chosen, kept while "next to the original" is selected. */
let folder: string | null = null;

function show(info: SettingsInfo): void {
  const s = info.settings;
  folder = s.outputDir ?? folder;
  nextRadio.checked = s.outputDir === null;
  folderRadio.checked = s.outputDir !== null;
  outputPath.textContent = folder ?? "No folder chosen";
  startSwitch.checked = s.startWithWindows;
  notifySwitch.checked = s.notifications;
  updatesSwitch.checked = s.checkForUpdates;
  shelfSwitch.checked = s.shelf.visible;
  byId("version").textContent = `Dropwheel ${info.version}`;
  byId("settings-path").textContent = info.path;
  byId("pdf-note").hidden = info.pdf;
}

/** What the update button does next. */
let updateAction: () => Promise<unknown> = checkForUpdates;

function showUpdate(update: UpdateStatus): void {
  let button = "Check now";
  updateAction = checkForUpdates;
  updateButton.disabled = update.state === "checking" || update.state === "downloading";
  updateNotes.hidden = update.state !== "available";
  switch (update.state) {
    case "off":
      // Built from source, or by a run without the signing key.
      byId("updates-switch").hidden = true;
      updateText.textContent = "This build cannot check for updates by itself.";
      button = "Open releases";
      updateAction = openReleases;
      break;
    case "idle":
      updateText.textContent = "";
      break;
    case "checking":
      updateText.textContent = "Checking…";
      break;
    case "current":
      updateText.textContent = "Dropwheel is up to date.";
      break;
    case "available":
      updateText.textContent = `Version ${update.version} is available.`;
      if (update.installable) {
        button = "Install and restart";
        updateAction = installUpdate;
      } else {
        // The download page also has what's new.
        updateNotes.hidden = true;
        button = "Open download page";
        updateAction = openReleases;
      }
      break;
    case "downloading":
      updateText.textContent = `Downloading version ${update.version}…${update.percent === null ? "" : ` ${update.percent}%`}`;
      button = "Install and restart";
      break;
    case "failed":
      updateText.textContent = update.message;
      break;
  }
  updateButton.textContent = button;
}

async function apply(change: SettingsChange): Promise<void> {
  status.textContent = "";
  try {
    show(await updateSettings(change));
  } catch (err) {
    status.textContent = String(err);
    show(await settingsInfo());
  }
}

async function chooseFolder(): Promise<void> {
  const picked = await open({ directory: true, multiple: false, defaultPath: folder ?? undefined, title: "Save results in" });
  if (typeof picked === "string") {
    folder = picked;
    await apply({ output: { mode: "folder", path: picked } });
  } else if (folder === null) {
    // Nothing chosen and nothing before: stay next to the original.
    nextRadio.checked = true;
  }
}

nextRadio.addEventListener("change", () => void apply({ output: { mode: "nextToOriginal" } }));
folderRadio.addEventListener("change", () => {
  if (folder) void apply({ output: { mode: "folder", path: folder } });
  else void chooseFolder();
});
chooseButton.addEventListener("click", () => void chooseFolder());
startSwitch.addEventListener("change", () => void apply({ startWithWindows: startSwitch.checked }));
notifySwitch.addEventListener("change", () => void apply({ notifications: notifySwitch.checked }));
updatesSwitch.addEventListener("change", () => void apply({ checkForUpdates: updatesSwitch.checked }));
updateButton.addEventListener("click", () => {
  status.textContent = "";
  updateAction().catch((err: unknown) => (status.textContent = String(err)));
});
updateNotes.addEventListener("click", () => void openReleases());
shelfSwitch.addEventListener("change", () => void apply({ shelfVisible: shelfSwitch.checked }));
byId("notices").addEventListener("click", () => void openNotices().catch((err: unknown) => (status.textContent = String(err))));
window.addEventListener("keydown", (e) => {
  if (e.key === "Escape") void getCurrentWindow().close();
});
// The shelf can be shown or hidden from the tray while this window is open.
window.addEventListener("focus", () => void settingsInfo().then(show));

async function start(): Promise<void> {
  show(await settingsInfo());
  await listen<UpdateStatus>(EVENTS.updateStatus, ({ payload }) => showUpdate(payload));
  showUpdate(await updateStatus());
}

start().then(pageReady, (err: unknown) => {
  if (typeof err === "string") status.textContent = `Could not load settings: ${err}`;
  else reportError(err);
});
