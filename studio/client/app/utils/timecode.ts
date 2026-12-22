// A time in seconds as the screen shows it, minutes and seconds to the millisecond; nothing where there is none.
export function timecode(seconds: number | null): string {
  if (seconds === null) return "";
  const ms = Math.round(seconds * 1000);
  return `${Math.floor(ms / 60000).toString().padStart(2, "0")}:${((ms % 60000) / 1000).toFixed(3).padStart(6, "0")}`;
}
