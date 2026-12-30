/** 83.456 → "1:23.5". Tenths are as fine as a trim needs to be shown. */
export function formatTime(seconds: number): string {
  const tenths = Math.max(0, Math.round(seconds * 10));
  const s = (tenths % 600) / 10;
  const minutes = Math.floor(tenths / 600);
  const rest = s.toFixed(1).padStart(4, "0");
  if (minutes < 60) return `${minutes}:${rest}`;
  return `${Math.floor(minutes / 60)}:${String(minutes % 60).padStart(2, "0")}:${rest}`;
}

/** Reads "83.5", "1:23.5" or "1:02:03" as seconds, or null when it is none of those. */
export function parseTime(text: string): number | null {
  const parts = text.trim().replace(",", ".").split(":");
  if (parts.length > 3 || !parts.every((p, i) => (i === parts.length - 1 ? /^\d+(\.\d*)?$/ : /^\d+$/).test(p))) {
    return null;
  }
  return parts.reduce((total, part) => total * 60 + Number(part), 0);
}
