// The repo picker's data and lines (ui/repos.ts, M6-001c): what the hub's repo list is read as,
// the search over it, the branches offered and what the screen says above the rows.
import { expect, test } from "nsh/test";
import { ApiError } from "../hub";
import { branchChoices, filterRepos, findRepo, githubLine, githubUrl, partialInstallations, readRepoList, repoLine, repoListFailure, type RepoList } from "../repos";

const answer = {
  accounts: [
    { id: "gha_1", login: "ann-personal", connected: true },
    { id: "gha_2", login: "ann-work", connected: false, problem: "GitHub answered 500" },
    { id: 7, login: "bad id" },
  ],
  installations: [
    { id: 1, account_login: "ann-personal", owner: "ann-personal", owner_type: "User", repository_selection: "all", manage_url: "https://github.com/settings/installations/1" },
    { id: 2, account_login: "ann-work", owner: "acme", owner_type: "Organization", repository_selection: "selected", manage_url: "https://github.com/organizations/acme/settings/installations/2" },
    { id: 3, account_login: "ann-work", owner: "widgets", owner_type: "Organization", manage_url: "https://evil.example.com/x" },
  ],
  repos: [
    { repo: "acme/app", owner: "acme", name: "app", account_login: "ann-work", private: true, default_branch: "main", push: true },
    { repo: "acme/lib", owner: "acme", name: "lib", account_login: "ann-work", private: false, default_branch: "trunk", push: false },
    { repo: "ann-personal/dots", owner: "ann-personal", name: "dots", account_login: "ann-personal", private: true, default_branch: "main", push: true },
    { repo: "widgets/app-site", account_login: "ann-work", push: true },
    { repo: "not a repo" },
  ],
  install_url: "https://github.com/apps/laelaps/installations/select_target",
  master_key: true,
  truncated: false,
};

test("the hub's repo list is read with anything malformed left out", () => {
  const list = readRepoList(answer);
  expect(list.accounts.map((a) => a.login)).toEqual(["ann-personal", "ann-work"]);
  expect(list.accounts[1]).toEqual({ id: "gha_2", login: "ann-work", connected: false, problem: "GitHub answered 500" });
  expect(list.repos.map((r) => r.repo)).toEqual(["acme/app", "acme/lib", "ann-personal/dots", "widgets/app-site"]);
  expect(list.repos[3]).toEqual({ repo: "widgets/app-site", owner: "widgets", name: "app-site", account_login: "ann-work", private: true, default_branch: null, push: true });
  // Only github.com addresses are kept.
  expect(list.installations[2].manage_url).toBe(null);
  expect(list.install_url).toBe(answer.install_url);
  expect(readRepoList(null)).toEqual({ accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false });
});

test("only https://github.com addresses may be opened", () => {
  expect(githubUrl("https://github.com/settings/installations/1")).toBe("https://github.com/settings/installations/1");
  for (const bad of ["http://github.com/x", "https://github.com.evil.example/x", "https://evil.example/github.com/", "javascript:alert(1)", 7, null]) {
    expect(githubUrl(bad)).toBe(null);
  }
});

test("the search finds any part of owner/name, best first", () => {
  const { repos } = readRepoList(answer);
  expect(filterRepos(repos, "app").map((r) => r.repo)).toEqual(["acme/app", "widgets/app-site"]);
  expect(filterRepos(repos, "ACME").map((r) => r.repo)).toEqual(["acme/app", "acme/lib"]);
  expect(filterRepos(repos, "acme/lib").map((r) => r.repo)).toEqual(["acme/lib"]);
  expect(filterRepos(repos, "https://github.com/acme/app").map((r) => r.repo)).toEqual(["acme/app"]);
  expect(filterRepos(repos, "dots").map((r) => r.repo)).toEqual(["ann-personal/dots"]);
  expect(filterRepos(repos, "nothing")).toEqual([]);
  expect(filterRepos(repos, "", 2).length).toBe(2);
  expect(findRepo(repos, " Acme/App ")?.repo).toBe("acme/app");
  expect(findRepo(repos, "acme/ap")).toBe(null);
});

test("each repo says how it is reached", () => {
  const { repos } = readRepoList(answer);
  expect(repoLine(repos[0])).toBe("Private · via @ann-work");
  expect(repoLine(repos[1])).toBe("Public · via @ann-work · read only");
  expect(repoLine(repos[2])).toBe("Private");
});

test("the branches offered: the default first, then those that match", () => {
  const list = { default_branch: "main", branches: ["main", "dev", "release-1", "release-2"], truncated: false };
  expect(branchChoices(list, "")).toEqual(["main", "dev", "release-1", "release-2"]);
  expect(branchChoices(list, "rel")).toEqual(["release-1", "release-2"]);
  expect(branchChoices(list, "", 2)).toEqual(["main", "dev"]);
  expect(branchChoices(null, "")).toEqual([]);
});

test("installations that cover only some repos get Add repos on GitHub", () => {
  expect(partialInstallations(readRepoList(answer)).map((i) => i.owner)).toEqual(["acme"]);
});

test("the line above the rows says what to do", () => {
  const list = readRepoList(answer);
  const empty: RepoList = { ...list, accounts: [], repos: [] };
  expect(githubLine(null, "")).toBe("Looking for your GitHub repos…");
  expect(githubLine(empty, "")).toBe("Connect GitHub to choose from your repos, or type owner/name.");
  expect(githubLine({ ...list, master_key: false }, "")).toContain("master key");
  expect(githubLine({ ...list, accounts: list.accounts.map((a) => ({ ...a, connected: false })) }, "")).toBe("Reconnect GitHub to choose from your repos, or type owner/name.");
  expect(githubLine({ ...list, repos: [] }, "")).toBe("No repos found: install the Laelaps GitHub App where your repos are.");
  expect(githubLine(list, "")).toBe("");
  expect(githubLine(list, "Could not list")).toBe("Could not list");
  expect(repoListFailure(new ApiError(404, { error: "not_found" }))).toBe("This hub cannot list GitHub repos yet. Type owner/name.");
  expect(repoListFailure(new ApiError(401, {}))).toBe("");
  expect(repoListFailure(new Error("offline"))).toContain("Could not list your GitHub repos");
});
