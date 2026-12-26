// Going back to an earlier wording of an idea, and undoing the last change (standard §7, Earlier
// wordings). Going back is a save like any other: the old words become the newest version, everything in
// between stays, and undoing twice brings the change back. It never goes over words the person has not
// seen: whoever saved since is told of instead.

import { getIdea, getVersion, type Idea, listVersions, saveIdea, type Version } from "./ideas";

/** The page says the old words again. Or nothing changed: somebody saved since (`idea` is theirs), or
 * deleted the old words for good. */
export type Back = { state: "back"; idea: Idea } | { state: "newer"; idea: Idea } | { state: "deleted" };

/** Makes the words of version `id` the page again, over the version the person sees. They are read
 * here, not taken from the screen: words that somebody deleted meanwhile must not come back. */
export async function goBack(seen: Pick<Idea, "id" | "version">, id: string): Promise<Back> {
  const now = await getIdea(seen.id);
  if (now.version !== seen.version) return { state: "newer", idea: now };
  const to = await getVersion(seen.id, id);
  if (to.deleted) return { state: "deleted" };
  const saved = await saveIdea(seen.id, seen.version, to.title, to.body ?? "");
  return saved.state === "saved" ? { state: "back", idea: saved.idea } : { state: "newer", idea: saved.theirs };
}

/** The wording that `of` was written over; null for the first one, and where its words are deleted. */
export async function wordingBefore(idea: string, of: Pick<Version, "base">): Promise<Version | null> {
  if (of.base < 1) return null;
  const all = await listVersions(idea);
  const before = all.find((v) => v.number === of.base);
  return before && !before.deleted ? getVersion(idea, before.id) : null;
}

/** Undoes the newest change the person sees. `before` is the wording it goes back to: null when its
 * words are deleted, and then nothing happened. */
export async function undoLast(seen: Pick<Idea, "id" | "version" | "version_id">): Promise<{ before: Version | null; back: Back | null }> {
  const last = await getVersion(seen.id, seen.version_id);
  const before = await wordingBefore(seen.id, last);
  return { before, back: before && (await goBack(seen, before.id)) };
}
