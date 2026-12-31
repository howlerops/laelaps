// The repo picker's data (M6-001c; client-api.md §5.19, the hub's side in
// crates/hub/src/github/accounts.rs): the GitHub accounts the person connected, the repos those
// accounts reach through the Laelaps GitHub App, a repo's branches, and the plain-words lines the
// New task screen shows. The hub enforces who may use which repo; this only helps choose.

import { ApiError, request } from "./hub";

export type GithubAccount = { id: string; login: string; connected: boolean; problem?: string };
export type GithubInstallation = { id: number; account_login: string; owner: string; owner_type: string; repository_selection?: string; manage_url: string | null; /** Laelaps can make a repo there. */ can_create: boolean };
export type GithubRepo = { repo: string; owner: string; name: string; account_login: string; private: boolean; default_branch: string | null; push: boolean };
export type RepoList = {
  accounts: GithubAccount[];
  installations: GithubInstallation[];
  repos: GithubRepo[];
  /** Where to install the app on another account or org; null when the hub does not know it. */
  install_url: string | null;
  /** False when the hub has no master key: accounts are connected but their tokens not kept. */
  master_key: boolean;
  truncated: boolean;
};
export type Branches = { default_branch: string | null; branches: string[]; truncated: boolean };

const REPO = /^[A-Za-z0-9-]{1,39}\/[A-Za-z0-9._-]{1,100}$/;
const LOGIN = /^[A-Za-z0-9-]{1,39}$/;

/** A GitHub address the screen may open: https://github.com/… only, nothing else. */
export function githubUrl(url: unknown): string | null {
  return typeof url === "string" && /^https:\/\/github\.com\/[A-Za-z0-9._~\/-]*$/.test(url) ? url : null;
}

const str = (v: unknown) => (typeof v === "string" ? v : "");

function account(raw: unknown): GithubAccount | null {
  const a = (raw ?? {}) as Record<string, unknown>;
  if (typeof a.id !== "string" || !LOGIN.test(str(a.login))) return null;
  return { id: a.id, login: str(a.login), connected: a.connected === true, ...(typeof a.problem === "string" ? { problem: a.problem } : {}) };
}

function installation(raw: unknown): GithubInstallation | null {
  const i = (raw ?? {}) as Record<string, unknown>;
  if (typeof i.id !== "number" || !LOGIN.test(str(i.owner))) return null;
  return {
    id: i.id,
    account_login: str(i.account_login),
    owner: str(i.owner),
    owner_type: str(i.owner_type) || "User",
    ...(typeof i.repository_selection === "string" ? { repository_selection: i.repository_selection } : {}),
    manage_url: githubUrl(i.manage_url),
    can_create: i.can_create === true,
  };
}

function repo(raw: unknown): GithubRepo | null {
  const r = (raw ?? {}) as Record<string, unknown>;
  const full = str(r.repo);
  if (!REPO.test(full)) return null;
  const [owner, name] = full.split("/");
  return {
    repo: full,
    owner,
    name,
    account_login: str(r.account_login),
    private: r.private !== false,
    default_branch: typeof r.default_branch === "string" && r.default_branch ? r.default_branch : null,
    push: r.push === true,
  };
}

const listOf = <T>(raw: unknown, read: (v: unknown) => T | null): T[] => (Array.isArray(raw) ? raw.map(read).filter((v): v is T => v !== null) : []);

/** What `GET /v1/github/repos` answers, with anything malformed left out. */
export function readRepoList(raw: unknown): RepoList {
  const body = (raw ?? {}) as Record<string, unknown>;
  return {
    accounts: listOf(body.accounts, account),
    installations: listOf(body.installations, installation),
    repos: listOf(body.repos, repo),
    install_url: githubUrl(body.install_url),
    master_key: body.master_key !== false,
    truncated: body.truncated === true,
  };
}

/** Makes a private repo in the organization `owner`, named after `title` (APP-006). `push`: this person's
 * GitHub account can work on it. */
export const makeRepo = (owner: string, title: string) => request<{ repo: string; push: boolean }>("POST", "/v1/github/repos", { body: { owner, title } });

/** The repos the person's connected GitHub accounts reach (`GET /v1/github/repos`). */
export async function listGithubRepos(): Promise<RepoList> {
  return readRepoList(await request("GET", "/v1/github/repos"));
}

/** A repo's branches (`GET /v1/github/branches?repo=`), the default first. */
export async function listBranches(full: string): Promise<Branches> {
  const body = (await request<Record<string, unknown>>("GET", `/v1/github/branches?repo=${encodeURIComponent(full)}`)) ?? {};
  const names = Array.isArray(body.branches) ? body.branches.filter((b): b is string => typeof b === "string" && b.length > 0) : [];
  const fallback = typeof body.default_branch === "string" && body.default_branch ? body.default_branch : null;
  const ordered = fallback ? [fallback, ...names.filter((b) => b !== fallback)] : names;
  return { default_branch: fallback, branches: ordered, truncated: body.truncated === true };
}

/** Disconnects one of the person's GitHub accounts (`DELETE /v1/github/accounts/{id}`). */
export async function removeGithubAccount(id: string): Promise<void> {
  await request("DELETE", `/v1/github/accounts/${encodeURIComponent(id)}`);
}

/** The repos that match what is typed (any part of owner/name, any case), best first: an exact
 * match, then those starting with it, then the rest, each by name. At most `limit`. */
export function filterRepos(repos: GithubRepo[], typed: string, limit = 8): GithubRepo[] {
  const q = typed.trim().toLowerCase().replace(/^https:\/\/github\.com\//, "");
  const rank = (r: GithubRepo) => {
    const full = r.repo.toLowerCase();
    if (!q) return 2;
    if (full === q) return 0;
    if (full.startsWith(q) || r.name.toLowerCase().startsWith(q)) return 1;
    return full.includes(q) ? 2 : -1;
  };
  return repos
    .map((r) => ({ r, at: rank(r) }))
    .filter((x) => x.at >= 0)
    .sort((a, b) => a.at - b.at || a.r.repo.toLowerCase().localeCompare(b.r.repo.toLowerCase()))
    .slice(0, limit)
    .map((x) => x.r);
}

/** The repo the list has for `typed` exactly (any case), or null. */
export function findRepo(repos: GithubRepo[], typed: string): GithubRepo | null {
  const q = typed.trim().toLowerCase();
  return repos.find((r) => r.repo.toLowerCase() === q) ?? null;
}

/** Under a repo: whose it is and which connected account reaches it. */
export function repoLine(r: GithubRepo): string {
  return [r.private ? "Private" : "Public", r.account_login && r.account_login !== r.owner ? `via @${r.account_login}` : "", r.push ? "" : "read only"].filter(Boolean).join(" · ");
}

/** The branches to offer for what is typed: the default first, then those that match, at most
 * `limit`. */
export function branchChoices(list: Branches | null, typed: string, limit = 8): string[] {
  if (!list) return [];
  const q = typed.trim().toLowerCase();
  const fits = list.branches.filter((b) => !q || b.toLowerCase().includes(q));
  return fits.slice(0, limit);
}

/** Installations that cover only some of their account's repos: there "Add repos on GitHub". */
export function partialInstallations(list: RepoList): GithubInstallation[] {
  return list.installations.filter((i) => i.repository_selection !== "all" && i.manage_url);
}

/** The line above the repo rows, or "" for none. */
export function githubLine(list: RepoList | null, error: string): string {
  if (error) return error;
  if (!list) return "Looking for your GitHub repos…";
  if (list.accounts.length === 0) return "Connect GitHub to choose from your repos, or type owner/name.";
  if (!list.master_key) return "This hub keeps no GitHub sign-ins yet (it needs its master key set up), so repos can only be typed as owner/name.";
  if (list.accounts.every((a) => !a.connected)) return "Reconnect GitHub to choose from your repos, or type owner/name.";
  if (list.repos.length === 0) return "No repos found: install the Laelaps GitHub App where your repos are.";
  return "";
}

/** What a failed repo list says. A hub without the route (404) says nothing worse than "type it". */
export function repoListFailure(error: unknown): string {
  if (error instanceof ApiError && error.status === 404) return "This hub cannot list GitHub repos yet. Type owner/name.";
  if (error instanceof ApiError && error.status === 401) return "";
  if (error instanceof ApiError && error.status === 0) return error.message;
  return "Could not list your GitHub repos. Type owner/name, or reload to try again.";
}
