// A timer on each working session's row: how long it has been working, as m:ss (or h:mm:ss).
// Slot: sidebar.row.trailing. To use it, rename this file to timer.js.
//
// The app calls it with { session, machine, now } about once a second and whenever the data
// changes, and shows what it returns at the end of the row. It returns null for rows it leaves alone.
export default function timer({ session, now }) {
  if (session.status !== "working" || !session.startedAt) return null;
  const seconds = Math.max(0, Math.floor((now - session.startedAt) / 1000));
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const s = String(seconds % 60).padStart(2, "0");
  const text = h > 0 ? `${h}:${String(m).padStart(2, "0")}:${s}` : `${m}:${s}`;
  return { text, tone: "working" };
}
