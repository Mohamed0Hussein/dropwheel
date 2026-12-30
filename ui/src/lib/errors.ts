/** What to write in the log: the stack where there is one, else the message. */
export function describeError(error: unknown): string {
  if (error instanceof Error) {
    const title = `${error.name}: ${error.message}`;
    // Chromium's stacks start with the title; do not say it twice.
    return error.stack?.startsWith(title) ? error.stack : [title, error.stack].filter(Boolean).join("\n");
  }
  if (typeof error === "string") return error;
  try {
    return JSON.stringify(error) ?? String(error);
  } catch {
    return String(error);
  }
}

/** Chromium reports a resize it finishes a frame later as an error. Nothing is wrong. */
export function isHarmless(message: string): boolean {
  return message.startsWith("ResizeObserver loop");
}
