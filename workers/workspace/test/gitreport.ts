// Reads the answer the outbound handler gives a refused push: git's own report (`ng <ref>
// <reason>`, in side-band 1 when the push asked for it) or a 403's text.

const latin1 = new TextDecoder("latin1");

function pkts(bytes: Uint8Array): Uint8Array[] {
  const out: Uint8Array[] = [];
  let at = 0;
  while (at + 4 <= bytes.length) {
    const len = Number.parseInt(latin1.decode(bytes.subarray(at, at + 4)), 16);
    if (len === 0) {
      at += 4;
      continue;
    }
    out.push(bytes.subarray(at + 4, at + len));
    at += len;
  }
  return out;
}

/** The reason a push was refused, or null when the answer is not a refusal. */
export async function refusalOf(response: Response): Promise<string | null> {
  if (response.status === 403) return response.text();
  if (response.headers.get("content-type") !== "application/x-git-receive-pack-result") return null;
  let bytes = new Uint8Array(await response.arrayBuffer());
  const first = pkts(bytes)[0];
  if (first && first[0] === 1) {
    const parts = pkts(bytes).map((p) => p.subarray(1));
    const joined = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
    let at = 0;
    for (const p of parts) {
      joined.set(p, at);
      at += p.length;
    }
    bytes = joined;
  }
  const lines = pkts(bytes).map((p) => new TextDecoder().decode(p).replace(/\n$/, ""));
  if (lines[0] !== "unpack ok") return null;
  const ng = lines.filter((l) => l.startsWith("ng "));
  return ng.length > 0 ? ng.map((l) => l.split(" ").slice(2).join(" ")).join("\n") : null;
}
