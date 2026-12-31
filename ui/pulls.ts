// The pull requests a task opened, as GitHub has them now, and merging one (client-api.md §5.2e, APP-005).
// All of it with the GitHub account of whoever is signed in here.

import { ApiError, request } from "./hub";

export type Pull = {
  repo: string;
  number: number;
  /** `unseen`: none of this person's GitHub accounts reaches it. */
  state: "open" | "merged" | "closed" | "unseen";
  can_merge: boolean;
  title?: string;
  head?: string;
  into?: string;
  files?: number;
  checks?: "none" | "running" | "passed" | "failed" | "hidden";
  /** What stands in the way, in words. */
  stop?: { code: string; words: string } | null;
};

export async function listPulls(thread: string): Promise<Pull[]> {
  return (await request<{ pulls?: Pull[] }>("GET", `/v1/threads/${encodeURIComponent(thread)}/pulls`))?.pulls ?? [];
}

/** Merges it at the commit the person saw. */
export const mergePull = (thread: string, pull: Pull) =>
  request<Pull>("POST", `/v1/threads/${encodeURIComponent(thread)}/pulls/merge`, { body: { repo: pull.repo, number: pull.number, head: pull.head ?? "" } });

/** Words of the hub as a sentence. */
export const sentence = (words: string) => {
  const said = words.trim();
  return said ? `${said.charAt(0).toUpperCase()}${said.slice(1)}${/[.!?]$/.test(said) ? "" : "."}` : "";
};

export function mergeFailure(error: unknown): string {
  if (error instanceof ApiError && error.status === 409) return sentence(error.message);
  if (error instanceof ApiError && error.status === 403) return "You can look at this Laelaps, but not merge from it.";
  return "No answer came from GitHub. This looks again by itself.";
}

/** How it stands, in a line under its name; "" when there is nothing to say. */
export function standing(pull: Pull | undefined, running: boolean): string {
  if (!pull || pull.state === "unseen") return "";
  if (pull.state === "merged") return pull.into ? `Merged into ${pull.into}.` : "Merged.";
  if (pull.stop?.code === "closed") return sentence(pull.stop.words);
  if (running) return "The task is still working on it.";
  if (pull.stop) return sentence(pull.stop.words);
  return pull.checks === "passed" ? "Every check passed." : "";
}
