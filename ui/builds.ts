// Building an idea (client-api.md §5.21, APP-001): a numbered brief, which is one version of its page
// and one of a sketch, and the cloud task that makes the app from it.

import { request } from "./hub";
import type { Person } from "./ideas";

export type Pull = { repo: string; number: number; url: string };
export type Build = {
  number: number;
  version: number;
  title: string;
  sketch: { id: string; number: number } | null;
  by: Person;
  created_at_ms: number;
  repos: string[];
  workspace_id: string | null;
  thread_id: string | null;
  pulls: Pull[];
  /** The newest app its task showed (apps.ts), or null. */
  app: string | null;
};
/** What a task starts from: its words, and the files that go with them. */
export type Brief = Pick<Build, "number" | "version" | "title" | "sketch"> & { prompt: string; files: { name: string; mime_type: string; text: string }[] };

const at = (idea: string) => `/v1/ideas/${encodeURIComponent(idea)}/builds`;
/** Those whose task started, newest first. */
export async function listBuilds(idea: string): Promise<Build[]> {
  return (await request<{ builds?: Build[] }>("GET", at(idea)))?.builds ?? [];
}
/** The brief of the idea as it is now. Asked again before its task started, it is the same one. */
export const saveBrief = (idea: string) => request<Brief>("POST", at(idea));
