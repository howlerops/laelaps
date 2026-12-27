// Repositories (M1A-017e): a Settings sub-page with each repository's CI-file switch. When it is
// on (the default for every repository), agents may add or change files under
// .github/workflows/ there; owners and admins can turn it off. A CI file runs on GitHub with the
// repository's saved keys in reach, which the page says beside the switches. When the Laelaps
// GitHub App lacks the Workflows permission on an owner, the page says so: the switch can't help
// there until the app's owner adds it. Changing a switch needs a Laelaps owner or admin who is
// also an admin of the repository on GitHub. The hub enforces it
// (crates/hub/src/github/ci_files.rs); the screen only hides what would be refused.

import { cleanup, signal, Text, View } from "nsh";
import { Switch } from "nsh/base";
import { Meta, PaneBody, PaneHeader, SectionLabel } from "../components";
import { ApiError, request, session } from "../hub";
import { type GithubRepo, listGithubRepos } from "../repos";
import { go } from "../store";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");
const FOCUS = "focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";

export type RepoSettings = {
  /** Repositories with the switch off, `owner/name` in lowercase. */
  off: string[];
  /** Owners whose GitHub App installation lacks the Workflows permission. */
  missing: string[];
  canChange: boolean;
};

const OWNER = /^[a-z0-9-]{1,39}$/;
const FULL = /^[a-z0-9-]{1,39}\/[a-z0-9._-]{1,100}$/;

/** What `GET /v1/github/repo-settings` answers, with anything malformed left out. */
export function readRepoSettings(raw: unknown): RepoSettings {
  const body = (raw ?? {}) as Record<string, unknown>;
  const off = Array.isArray(body.ci_files_off) ? body.ci_files_off.filter((r): r is string => typeof r === "string" && FULL.test(r)) : [];
  const missing = Array.isArray(body.app_missing)
    ? body.app_missing
        .map((m) => (m ?? {}) as Record<string, unknown>)
        .filter((m) => m.permission === "workflows" && typeof m.owner === "string" && OWNER.test(m.owner))
        .map((m) => m.owner as string)
    : [];
  return { off, missing, canChange: body.can_change === true };
}

/** Whether agents may change `repo`'s CI files: on unless turned off. */
export function ciFilesOn(settings: RepoSettings, repo: string): boolean {
  return !settings.off.includes(repo.toLowerCase());
}

/** The line about owners whose GitHub App lacks the Workflows permission; empty when none. */
export function missingLine(owners: string[]): string {
  if (owners.length === 0) return "";
  const names = owners.length === 1 ? owners[0] : `${owners.slice(0, -1).join(", ")} and ${owners[owners.length - 1]}`;
  return `The Laelaps GitHub App on ${names} doesn't have the Workflows permission yet, so agents still can't change CI files there, whatever the switch says. Whoever manages the app adds it in GitHub.`;
}

export function reposFailure(error: unknown): string {
  if (!(error instanceof ApiError)) return "Can't reach Laelaps right now. Try again.";
  if (error.status === 403) return /on GitHub/.test(error.message) ? "Only an admin of that repository on GitHub can change this. Connect a GitHub account that is one." : "Only Laelaps owners and admins can change this.";
  return "That didn't go through. Try again.";
}

export function Repos() {
  const settings = signal<RepoSettings>({ off: [], missing: [], canChange: false });
  const repos = signal<GithubRepo[]>([]);
  const message = signal("");
  const loaded = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const load = async () => {
    try {
      const [s, list] = await Promise.all([request("GET", "/v1/github/repo-settings"), listGithubRepos()]);
      if (!alive) return;
      settings.set(readRepoSettings(s));
      repos.set(list.repos);
    } catch (error) {
      if (alive && !(error instanceof ApiError && error.status === 401)) message.set("Could not load the repositories. Try again.");
    }
    if (alive) loaded.set(true);
  };
  const flip = async (repo: GithubRepo, on: boolean) => {
    message.set("");
    try {
      await request("PUT", `/v1/github/repo-settings/${encodeURIComponent(repo.owner)}/${encodeURIComponent(repo.name)}`, { body: { ci_files: on } });
    } catch (error) {
      message.set(reposFailure(error));
    }
    await load();
  };
  // Repos turned off that the person's accounts no longer list still show, so they can be turned on.
  const shown = (): GithubRepo[] => {
    const listed = repos();
    const extra = settings()
      .off.filter((full) => !listed.some((r) => r.repo.toLowerCase() === full))
      .map((full) => {
        const [owner, name] = full.split("/");
        return { repo: full, owner, name, account_login: "", private: true, default_branch: null, push: false };
      });
    return [...listed, ...extra];
  };
  void load();
  return (
    <View class="flex-1">
      <PaneHeader title="Repositories" subtitle={session()?.org?.name ?? ""} onBack={() => go({ name: "settings" })} />
      <PaneBody measure="list">
        <If when={message()}>
          <Text testID="repos-message" class="text-body text-attention">
            {message()}
          </Text>
        </If>
        <If when={missingLine(settings().missing)}>
          <Text testID="repos-missing" class="px-4 text-body text-attention">
            {missingLine(settings().missing)}
          </Text>
        </If>
        <View class="gap-2">
          <SectionLabel class="px-4">CI files</SectionLabel>
          <Meta testID="repos-warning" class="px-4">
            When a repository's switch is on, agents may add or change its CI files (.github/workflows). A CI file runs on GitHub with that repository's saved keys in reach, so a change there can read them.
          </Meta>
          <View class="overflow-hidden rounded-lg bg-card">
            <Each of={shown()} key={(r) => r.repo.toLowerCase()}>
              {(r) => {
                const on = () => ciFilesOn(settings(), r().repo);
                return (
                  <View testID={`repo-${r().repo.toLowerCase()}`} class="ml-4 min-h-14 flex-row items-center gap-3 border-t border-border py-2 pr-4 first:border-t-0">
                    <View class="flex-1 gap-0.5">
                      <Text class="text-body font-medium text-foreground truncate max-wide:text-input">{r().repo}</Text>
                      <Text testID={`ci-state-${r().repo.toLowerCase()}`} class="text-meta text-muted-foreground">
                        {on() ? "Agents may change CI files" : "Agents can't change CI files"}
                      </Text>
                    </View>
                    <Switch
                      testID={`ci-files-${r().repo.toLowerCase()}`}
                      checked={on()}
                      disabled={!settings().canChange}
                      accessibilityLabel={`CI files in ${r().repo}`}
                      onChange={({ checked }) => void flip(r(), checked)}
                      hitSlop={8}
                      class={join("rounded-full", FOCUS)}
                      trackClass="h-6 w-10 rounded-full bg-border-strong p-0.5 transition-colors checked:bg-primary disabled:opacity-50"
                      thumbClass="size-5 rounded-full bg-background shadow-sm transition-transform checked:translate-x-4"
                    />
                  </View>
                );
              }}
            </Each>
          </View>
        </View>
        <If when={loaded() && shown().length === 0}>
          <Meta class="px-4">No repositories yet. Connect GitHub on a new task to choose some.</Meta>
        </If>
        <If when={loaded() && settings().canChange}>
          <Meta class="px-4">Changing a repository's switch also needs you to be an admin of it on GitHub.</Meta>
        </If>
        <If when={loaded() && !settings().canChange}>
          <Meta class="px-4">Only Laelaps owners and admins can change these switches.</Meta>
        </If>
      </PaneBody>
    </View>
  );
}
