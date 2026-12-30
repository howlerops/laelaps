// What changed between two texts, line by line: the one comparison behind a diff on a page, its counts and
// the sorting of files (filekinds.ts).

/** Lines `a[from, to)` that became `b[at, end)`. */
export type LineChange = { from: number; to: number; at: number; end: number };

/** Up to this many pairs of lines are compared each with each. */
const MAX_CELLS = 250_000;

/** The changes between `a` and `b`, in order. A long text is first cut at the lines that stand once in
 * both, so that a small change at each end of a long file stays two small changes. */
export function lineChanges(a: string[], b: string[]): LineChange[] {
  const out: LineChange[] = [];
  const add = (from: number, to: number, at: number, end: number) => {
    if (from === to && at === end) return;
    const last = out.at(-1);
    if (last && last.to === from && last.end === at) {
      last.to = to;
      last.end = end;
    } else out.push({ from, to, at, end });
  };
  const walk = (from: number, to: number, at: number, end: number) => {
    while (from < to && at < end && a[from] === b[at]) {
      from += 1;
      at += 1;
    }
    while (to > from && end > at && a[to - 1] === b[end - 1]) {
      to -= 1;
      end -= 1;
    }
    const n = to - from;
    const m = end - at;
    if (n === 0 || m === 0) return add(from, to, at, end);
    if (n * m > MAX_CELLS) {
      const anchors = commonOnce(a, b, from, to, at, end);
      if (anchors.length === 0) return add(from, to, at, end);
      let i = from;
      let j = at;
      for (const [x, y] of anchors) {
        walk(i, x, j, y);
        i = x + 1;
        j = y + 1;
      }
      return walk(i, to, j, end);
    }
    // lcs[i][j]: the longest common run of a[from + i..] and b[at + j..].
    const lcs = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
    for (let i = n - 1; i >= 0; i -= 1) for (let j = m - 1; j >= 0; j -= 1) lcs[i]![j] = a[from + i] === b[at + j] ? lcs[i + 1]![j + 1]! + 1 : Math.max(lcs[i + 1]![j]!, lcs[i]![j + 1]!);
    let i = 0;
    let j = 0;
    while (i < n && j < m) {
      if (a[from + i] === b[at + j]) {
        i += 1;
        j += 1;
      } else if (lcs[i + 1]![j]! >= lcs[i]![j + 1]!) {
        add(from + i, from + i + 1, at + j, at + j);
        i += 1;
      } else {
        add(from + i, from + i, at + j, at + j + 1);
        j += 1;
      }
    }
    add(from + i, to, at + j, end);
  };
  walk(0, a.length, 0, b.length);
  return out;
}

/** The lines that stand once in both ranges, in an order that holds in both (the longest such run). */
function commonOnce(a: string[], b: string[], from: number, to: number, at: number, end: number): [number, number][] {
  const seen = new Map<string, { a: number; b: number; na: number; nb: number }>();
  for (let i = from; i < to; i += 1) {
    const line = seen.get(a[i]!);
    if (line) line.na += 1;
    else seen.set(a[i]!, { a: i, b: -1, na: 1, nb: 0 });
  }
  for (let j = at; j < end; j += 1) {
    const line = seen.get(b[j]!);
    if (line) {
      line.nb += 1;
      line.b = j;
    }
  }
  const pairs = [...seen.values()].filter((line) => line.na === 1 && line.nb === 1).sort((x, y) => x.a - y.a);
  // Patience sorting: the longest run whose places in `b` go up.
  const piles: number[] = [];
  const before = new Array<number>(pairs.length).fill(-1);
  pairs.forEach((pair, k) => {
    let low = 0;
    let high = piles.length;
    while (low < high) {
      const mid = (low + high) >> 1;
      if (pairs[piles[mid]!]!.b < pair.b) low = mid + 1;
      else high = mid;
    }
    if (low > 0) before[k] = piles[low - 1]!;
    piles[low] = k;
  });
  const out: [number, number][] = [];
  for (let k = piles.at(-1) ?? -1; k >= 0; k = before[k]!) out.push([pairs[k]!.a, pairs[k]!.b]);
  return out.reverse();
}
