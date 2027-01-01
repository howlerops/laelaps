// Letting somebody in (AUTH-010; client-api.md §5.9): an invite is for one GitHub account, and the
// person joins by signing in with it. The hub sends nothing: whoever invites them passes on the
// message this makes.

import { ApiError, request } from "./hub";

export type Invite = { id: string; github_login: string; github_id?: number | null; role: string; expires_at_ms: number };
export type GithubPerson = { id: number; login: string; name?: string | null };

/** What each role comes to, in words. Everybody in a small group can do the same things, so that is
 * what an invite offers first. */
export const ACCESS = [
  { role: "admin", label: "Everything you can", detail: "Start tasks, build and put apps live, and invite people. Your own computers, sign-ins and keys stay yours alone." },
  { role: "member", label: "Work on ideas", detail: "Write on ideas, and run tasks on a computer of their own. No cloud tasks, and no inviting." },
  { role: "viewer", label: "Only look", detail: "Read everything, change nothing." },
] as const;
export type Access = (typeof ACCESS)[number]["role"];

/** A typed GitHub username, or the one in a pasted profile address; "" when it can't be one. */
export function loginOf(text: string): string {
  const typed = text.trim().replace(/^(?:https?:\/\/)?(?:www\.)?github\.com\//i, "").replace(/^@/, "").replace(/\/+$/, "");
  return /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,37}[A-Za-z0-9])?$/.test(typed) ? typed : "";
}

/** Who has that username on GitHub now: "unknown" when nobody does, "unchecked" when it couldn't be asked. */
export async function lookUp(login: string): Promise<GithubPerson | "unknown" | "unchecked"> {
  try {
    return await request<GithubPerson>("GET", `/v1/github/users/${encodeURIComponent(login)}`);
  } catch (error) {
    return error instanceof ApiError && error.status === 404 ? "unknown" : "unchecked";
  }
}

export const listInvites = async () => (await request<{ invites?: Invite[] }>("GET", "/v1/invites"))?.invites ?? [];
export const makeInvite = async (who: { login: string; id?: number }, role: Access, email = "") =>
  (await request<{ invite: Invite }>("POST", "/v1/invites", { body: { github_login: who.login, ...(who.id ? { github_id: who.id } : {}), ...(email.trim() ? { apps_email: email.trim() } : {}), role }, key: true })).invite;

const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
/** The last day an invite works: "January 13". */
export const lastDay = (at: number) => `${MONTHS[new Date(at).getMonth()]} ${new Date(at).getDate()}`;

/** The message to pass on. It holds nothing secret: only that GitHub account can use the invite. */
export function inviteMessage(invite: Pick<Invite, "github_login" | "expires_at_ms">, hub: string): string {
  return `I've added you to Laelaps, where we work on ideas and build apps together. Open ${hub} and press Continue with GitHub, signed in to GitHub as ${invite.github_login}. The invite works until ${lastDay(invite.expires_at_ms)}.`;
}

export function inviteFailure(error: unknown): string {
  if (!(error instanceof ApiError)) return "Can't reach Laelaps right now. Try again.";
  if (error.status === 409) return /member/.test(error.message) ? "They are a member already." : "They have an open invite already.";
  if (error.status === 403) return "Your role does not allow that.";
  if (error.status === 400) return "That email address doesn't look right. Check it, or leave it out.";
  return "That didn't go through. Try again.";
}
