// What was deleted and can still be brought back (client-api.md §5.21, IDEA-011): whole ideas, and the
// files of one.

import { ApiError, request } from "./hub";
import { ideaFailure, type Person } from "./ideas";

/** Who deleted it and when, and when nobody can bring it back any more. */
export type Deleted = { by: Person; at_ms: number; gone_at_ms: number };
/** A row of "Recently deleted": an idea by its title, or a file by its name. */
export type Gone = { id: string; name: string; deleted: Deleted };

const at = (id: string, rest = "") => `/v1/ideas/${encodeURIComponent(id)}${rest}`;
const fileAt = (id: string, file: string, rest = "") => at(id, `/files/${encodeURIComponent(file)}${rest}`);

export async function deletedIdeas(): Promise<Gone[]> {
  const answer = await request<{ ideas?: { id: string; title: string; deleted: Deleted }[] }>("GET", "/v1/ideas?deleted=1");
  // A hub from before this answers with the ideas that are there.
  return (answer?.ideas ?? []).filter((i) => i.deleted).map((i) => ({ id: i.id, name: i.title, deleted: i.deleted }));
}
export const restoreIdea = (id: string) => request("POST", at(id, "/restore"));
export const deleteIdeaForGood = (id: string) => request("DELETE", at(id, "?for_good=1"));

export const deleteFile = (id: string, file: string) => request("DELETE", fileAt(id, file));
export const restoreFile = (id: string, file: string) => request("POST", fileAt(id, file, "/restore"));
export const deleteFileForGood = (id: string, file: string) => request("DELETE", fileAt(id, file, "?for_good=1"));

const DAY_MS = 24 * 60 * 60 * 1000;
/** "for 30 more days", "for less than a day". */
export function howLong(gone_at_ms: number, now = Date.now()): string {
  const days = Math.ceil((gone_at_ms - now) / DAY_MS);
  return days > 1 ? `for ${days} more days` : "for less than a day";
}

/** What a person reads when a delete, or bringing back, did not work. */
export function trashFailure(error: unknown): string {
  if (error instanceof ApiError) {
    if (error.status === 404) return "Too late: this is gone for good.";
    if (error.status === 403) return "You can read this, but not change it.";
    if (error.code === "not_deleted") return "Somebody brought it back, so nothing was deleted.";
    if (error.code === "no_room") return "This idea has as many files as it can hold. Delete another one first.";
  }
  return ideaFailure(error).replace(" Your words are kept on this device.", " Try again in a moment.");
}
