// New task (standard §7 New task): the full view of the form the home's box starts from. The words and their
// files first, then everything else as one line each, filled in from the last task and opened by a
// press: the repo, where it starts from, the agent, what it runs on. A task
// starts in a cloud copy of its own (a workspace, M7-012a) with your sign-ins copied in, and the page goes
// straight to it. What is missing is asked for right above Start, in the gold frame.
//
// Repos are picked from those the connected GitHub accounts reach (M6-001c) or typed as owner/name, with a
// branch and an issue if wanted; several make one draft pull request each. oh-my-pi and Teumi can run
// Claude models on a Claude API key instead of a plan (M4-009d). A 429 is the account's queue: the copy's
// page says its place. The hub enforces every rule; the page shows its refusals in its own words.

import type { JSX } from "nsh";
import { computed, signal, Storage, Text, untracked, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { Button, Field, Icon, ListGroup, ListRow, Meta, PaneBody, PaneHeader } from "../components";
import {
  type AgentId,
  agentLabel,
  AGENTS,
  agentSignins,
  ApiError,
  claudeKeyLine,
  claudeKeyProblem,
  createWorkspace,
  getClaudeKey,
  type KeyRead,
  readDraft,
  saveClaudeKey,
  type SigninKind,
  type Signins,
  takesClaudeKey,
  usesClaudeKey,
  type WorkspaceBody,
  workspaceBody,
} from "../hub";
import { branchChoices, filterRepos, findRepo, type GithubRepo, listBranches, repoLine, type RepoList } from "../repos";
import { cloud, go } from "../store";
import { focused } from "../config/ui";
import { copyName, draft, draftProblem, formOf, launchError, makeRow, freeName, misplacedCommand, nameFrom, type RepoRow, setForm } from "./draft";
import { earlyStart, forgetEarly, usedRepo } from "./early";
import { AttachButtons, FileChips } from "./Files";
import { launch } from "./Starting";
import { DRAFT_KEY, failure, GithubActions, KIND_ACTION, KIND_NAME, SigninButton, SigninNotes, SigninRows, type SigninState, useSignins } from "./signins";

/** Repos offered while what is typed is not one of them, and branches offered. */
const SUGGESTIONS = 5;
const BRANCH_CHOICES = 6;

/** The agent picker (a radio group of buttons): `picked` is shown chosen, a press picks another. */
export function AgentPicker(props: { testID: string; picked: AgentId; onPick: (id: AgentId) => void }) {
  return (
    <View testID={props.testID} role="radiogroup" accessibilityLabel="Agent" class="flex-row flex-wrap gap-2">
      <Each of={AGENTS} key={(a) => a.id}>
        {(a) => (
          <Button
            testID={`${props.testID}-${a().id}`}
            size="sm"
            label={a().label}
            variant={props.picked === a().id ? "primary" : "secondary"}
            selected={props.picked === a().id}
            onPress={() => props.onPick(a().id)}
          />
        )}
      </Each>
    </View>
  );
}

/** One line of the form: its name, what is chosen, and its choices when it is open. */
function Choice(props: { testID: string; label: string; value: string; mono?: boolean; open: boolean; onPress: () => void; children?: JSX.Element }) {
  return (
    <View class="border-b border-border">
      <BaseButton
        testID={props.testID}
        accessibilityLabel={`${props.label}: ${props.value}`}
        onPress={props.onPress}
        class="min-h-11 flex-row items-center gap-3 rounded-sm py-2 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
      >
        <Text class="text-body text-foreground max-wide:text-input">{props.label}</Text>
        <Text class={`flex-1 text-right text-body text-foreground truncate ${props.mono ? "font-mono text-row" : "max-wide:text-input"}`}>{props.value}</Text>
        <Icon name={props.open ? "chevron-down" : "chevron"} tone="muted-foreground" />
      </BaseButton>
      <If when={props.open}>
        <View class="gap-3 pb-4 pt-1">{props.children}</View>
      </If>
    </View>
  );
}

export function NewTask() {
  const { name, rows, prompt, agent, claudeKey, noCredentialCheck, files, noRepo, forkFrom } = draft;
  /** A full copy (M4-013a) of one with repos keeps those: their clones come with its files. */
  const ownRepos = () => !!forkFrom() && (cloud().find((w) => w.workspace_id === forkFrom())?.repos ?? []).length > 0;
  /** A start that came back refused says why here, once. */
  const message = signal(untracked(launchError));
  launchError.set("");
  const busy = signal(false);
  /** The saved Claude API key (M4-009d), read once the key is chosen; the key typed (never kept
   * past its save) and whether it is being replaced. */
  const keyRead = signal<KeyRead>("idle");
  const keyText = signal("");
  const keyReplacing = signal(false);
  const keySaving = signal(false);
  const keyMessage = signal("");
  /** The line that is open ("repo-1", "agent"…): one at a time. */
  const opened = signal(rows()[0]?.repo() || noRepo() ? "" : `repo-${rows()[0]?.key}`);
  const toggle = (id: string) => opened.set(opened() === id ? "" : id);
  /** Focused (IDEA-028) asks for the repo; who does the work, what pays and the rest open from one line. */
  const more = signal(false);
  const moreShown = () => !focused() || more();

  // ---- repos ----
  /** Loads the branches of the repo a row names, once per repo; the default goes in an empty
   * branch field. */
  const loadBranches = (row: RepoRow, repo: GithubRepo) => {
    if (row.branchesFor() === repo.repo) return;
    row.branchesFor.set(repo.repo);
    row.branches.set(null);
    if (!row.branch() && repo.default_branch) row.branch.set(repo.default_branch);
    void listBranches(repo.repo).then(
      (branches) => {
        // Kept even when the page was left meanwhile: the row is the form's, kept for the way back.
        if (row.branchesFor() !== repo.repo) return;
        row.branches.set(branches);
        if (!row.branch() && branches.default_branch) row.branch.set(branches.default_branch);
      },
      () => {},
    );
  };
  /** Each row whose repo is one of the connected accounts' gets its branches. */
  const loadAllBranches = (repos: RepoList) => {
    for (const row of rows()) {
      const found = findRepo(repos.repos, row.repo());
      if (found) loadBranches(row, found);
    }
  };
  const s = useSignins("new-workspace", loadAllBranches);
  const repoList = () => s.github()?.repos ?? [];
  const typeRepo = (row: RepoRow, text: string) => {
    row.repo.set(text);
    const found = findRepo(repoList(), text);
    if (found) loadBranches(row, found);
  };
  const pick = (row: RepoRow, repo: GithubRepo) => {
    row.repo.set(repo.repo);
    if (row.branchesFor() !== repo.repo) row.branch.set("");
    loadBranches(row, repo);
  };
  // Back from GitHub: the form as it was, once.
  void Storage.getItem(DRAFT_KEY).then(async (kept) => {
    if (!kept) return;
    await Storage.removeItem(DRAFT_KEY);
    const form = readDraft(kept, Date.now());
    if (!form || !s.isAlive()) return;
    setForm(form);
    if (s.github()) loadAllBranches(s.github()!);
  }, () => {});

  // ---- the Claude API key (M4-009d) ----
  const onKey = () => usesClaudeKey({ agent: agent(), claudeKey: claudeKey() });
  const readKey = async () => {
    if (keyRead() === "checking") return;
    keyRead.set("checking");
    try {
      const saved = await getClaudeKey();
      if (s.isAlive()) keyRead.set({ saved });
    } catch {
      if (s.isAlive()) keyRead.set("unknown");
    }
  };
  const chooseKey = (on: boolean) => {
    claudeKey.set(on);
    message.set("");
    if (on && keyRead() === "idle") void readKey();
  };
  const keySaved = () => {
    const read = keyRead();
    return typeof read === "object" && !!read.saved;
  };
  const saveKey = async () => {
    if (keySaving()) return;
    const problem = claudeKeyProblem(keyText());
    if (problem) {
      keyMessage.set(problem);
      return;
    }
    keyMessage.set("");
    keySaving.set(true);
    try {
      const saved = await saveClaudeKey(keyText());
      if (!s.isAlive()) return;
      keyText.set("");
      keyReplacing.set(false);
      keyRead.set({ saved });
      forgetEarly();
    } catch (error) {
      if (s.isAlive()) keyMessage.set(failure(error) || "Could not save the key. Try again.");
    }
    if (s.isAlive()) keySaving.set(false);
  };
  // A form kept from before (a trip to GitHub) that was on the key reads it again.
  if (onKey()) void readKey();

  // ---- creating ----
  const needs = () => agentSignins(agent());
  const heldSignin = (held: Signins | null) => !!held && needs().some((kind) => held[kind]);
  const signinReady = (): SigninKind | SigninState => {
    const states = needs().map((kind) => [kind, s.stateOf(kind)] as const);
    if (states.some(([, state]) => state === "checking")) return "checking";
    // The copied Claude token wins for oh-my-pi and Teumi when both sign-ins are there.
    if (states.some(([kind, state]) => kind === "claude" && state === "on")) return "claude";
    if (states.some(([kind, state]) => kind === "chatgpt" && state === "on")) return "chatgpt";
    if (states.some(([, state]) => state === "unknown")) return "unknown";
    return "off";
  };
  // ---- started while it is typed (M7-020) ----
  /** The workspace whose sign-ins `submit` copies: "" on the key, null while one is missing. */
  const signinFrom = () => {
    if (onKey()) {
      const read = keyRead();
      return typeof read === "object" && !read.saved ? null : "";
    }
    const from = s.source();
    const read = from ? s.reads()[from] : undefined;
    return !from || (typeof read === "object" && !heldSignin(read)) ? null : from;
  };
  const typing = earlyStart(signinFrom, (repo) => !!findRepo(repoList(), repo) || usedRepo(repo));
  /** Opens the task's page at once and sends the create from there (Starting.tsx); a refusal or a
   * 429 comes back here, with the form as it was. */
  const create = async (body: WorkspaceBody) => {
    message.set("");
    busy.set(true);
    await launch(
      () => body,
      (error) => {
        // The copy to start from was stopped, not asleep: its files went with it.
        const gone = !!body.fork_from && error instanceof ApiError && error.status === 409 && /cannot copy the workspace's files/.test(error.message);
        return gone ? `Couldn't copy ${copyName(body.fork_from)}'s files. If it was stopped, they are gone: open Copy of and start clean instead.` : failure(error);
      },
    );
  };
  const submit = async () => {
    if (busy()) return;
    const problem = draftProblem();
    if (problem) {
      message.set(problem);
      return;
    }
    const hasTask = !!prompt().trim();
    if (!hasTask && !name().trim()) {
      message.set("Write what you want done.");
      return;
    }
    // Not kept in the form: the words may change before it goes. A name of its own: its branch,
    // and so its pull request, are made from it.
    const base = name().trim() || nameFrom(prompt());
    const form = { ...formOf(), name: !name().trim() || forkFrom() ? freeName(base, cloud()) : base, agent: agent() };
    if (onKey()) {
      // On the key: no sign-in is copied or borrowed. Unread (the hub could not say): send it,
      // and the hub checks the key is there.
      const read = keyRead();
      if (typeof read === "object" && !read.saved) {
        message.set("Save your Claude API key first, or pick ChatGPT for this agent.");
        return;
      }
      const built = workspaceBody({ ...form, loginFrom: "", claudeKey: true });
      if ("error" in built) {
        message.set(built.error);
        return;
      }
      return create(built.body);
    }
    const from = s.source();
    const read = from ? s.reads()[from] : undefined;
    const held = typeof read === "object" ? read : null;
    // Tasks copy the sign-ins from the sign-in workspace: Claude Code needs the Claude one, the
    // others the ChatGPT one. Unread (the hub could not say): send it, and the hub checks.
    if (hasTask && (!from || (held && !heldSignin(held)))) {
      const kind = needs()[0]!;
      message.set(
        needs().length === 1
          ? `${agentLabel(agent())} needs your ${KIND_NAME[kind]} sign-in first: press ${KIND_ACTION[kind]}.`
          : `${agentLabel(agent())} needs your Claude or ChatGPT sign-in first: press ${KIND_ACTION.claude} or ${KIND_ACTION.chatgpt}.`,
      );
      return;
    }
    const copy = !from ? "" : !held ? from : hasTask ? from : held.claude || held.chatgpt ? from : "";
    const built = workspaceBody({ ...form, loginFrom: copy, claudeKey: false });
    if ("error" in built) {
      message.set(built.error);
      return;
    }
    return create(built.body);
  };
  const removeRow = (key: number) => {
    const left = rows().filter((r) => r.key !== key);
    rows.set(left.length > 0 ? left : [makeRow()]);
  };
  /** Back to the home: the form is its box's too, so nothing typed or attached is lost. */
  const leave = () => go({ name: "home" });
  const paysWith = () => {
    if (onKey()) return "Your Claude API key";
    const ready = signinReady();
    if (ready === "claude") return "Your Claude plan";
    if (ready === "chatgpt") return "Your ChatGPT plan";
    return ready === "off" ? "Not signed in" : ready === "checking" ? "Checking…" : "Couldn't check";
  };
  const moreLine = () => [agentLabel(agent()), paysWith(), noCredentialCheck() ? "no key check" : ""].filter(Boolean).join(", ");
  const missing = computed(() => (!onKey() && signinReady() === "off" ? needs().join(" ") : ""));
  const gateKind = (): SigninKind => (needs().includes("claude") ? "claude" : needs()[0]!);
  const hasRepo = () => rows().some((r) => r.repo().trim());
  return (
    <View testID="new-workspace-page" class="flex-1">
      <PaneHeader title="New task" onBack={leave} />
      <PaneBody measure="list">
        <View class="min-h-32 gap-1 rounded-md bg-raised p-4 pb-2">
          <View class="flex-row">
            <Text class="w-5 pt-px font-mono text-body leading-[1.5] text-attention">❯</Text>
            <Input
              testID="workspace-prompt"
              multiline
              autoFocus={!prompt()}
              value={prompt()}
              onChange={(e: { value: string }) => {
                prompt.set(e.value);
                typing();
              }}
              placeholder="What should we work on?"
              accessibilityLabel="What should we work on?"
              class="min-h-24 flex-1 text-body leading-[1.5] text-foreground placeholder:text-muted-foreground max-wide:text-input"
            />
          </View>
          <FileChips of={files} />
          <View class="-ml-2 flex-row items-center gap-1">
            <AttachButtons id="task-" of={files} onNote={(text) => message.set(text)} />
          </View>
        </View>
        <If when={misplacedCommand(prompt())}>
          <Meta testID="command-hint">{`Commands like /${misplacedCommand(prompt())} only run when the task starts with them.`}</Meta>
        </If>

        <View>
          <If when={!!forkFrom()}>
            <Choice testID="row-copy" label="Copy of" value={copyName(forkFrom())} open={opened() === "copy"} onPress={() => toggle("copy")}>
              <Meta>Its files and changes come along. Its conversation stays there, and nothing in it changes.</Meta>
              <Button testID="copy-clean" size="sm" label="Start clean instead" class="self-start" onPress={() => forkFrom.set("")} />
            </Choice>
          </If>
          <Each of={rows()} key={(r) => r.key}>
            {(r) => {
              // Test ids by place (repo-1, repo-2, …), the same in every run.
              const at = () => rows().indexOf(r()) + 1;
              const picked = () => findRepo(repoList(), r().repo());
              const suggestions = () => (picked() ? [] : filterRepos(repoList(), r().repo(), SUGGESTIONS));
              // The branch list, filtered by a typed branch that is not one of them yet.
              const branches = () => {
                const branchList = picked() && r().branchesFor() === picked()!.repo ? r().branches() : null;
                return branchChoices(branchList, branchList?.branches.includes(r().branch()) ? "" : r().branch(), BRANCH_CHOICES);
              };
              const id = () => `repo-${r().key}`;
              return (
                <View>
                  <If when={ownRepos()}>
                    <View testID={`copy-repo-${at()}`} accessibilityLabel={`Repo: ${r().repo()}`} class="min-h-11 flex-row items-center gap-3 border-b border-border py-2">
                      <Text class="text-body text-foreground max-wide:text-input">Repo</Text>
                      <Text class="flex-1 text-right font-mono text-row text-foreground truncate">{r().repo()}</Text>
                    </View>
                  </If>
                  <If when={!ownRepos()}>
                    <Choice testID={`row-repo-${at()}`} label="Repo" value={r().repo() || (noRepo() ? "None" : "Choose one")} mono={!!r().repo()} open={opened() === id()} onPress={() => toggle(id())}>
                      <Field
                        testID={`repo-${at()}`}
                        label={repoList().length > 0 ? "Search your repos, or type owner/name" : "Type owner/name"}
                        value={r().repo()}
                        onChange={(v) => typeRepo(r(), v)}
                        placeholder="owner/name"
                        keyboardType="url"
                        mono
                      />
                      <If when={!!picked()}>
                        <Meta testID={`repo-info-${at()}`}>{picked() ? repoLine(picked()!) : ""}</Meta>
                      </If>
                      <If when={suggestions().length > 0}>
                        <ListGroup testID={`repo-options-${at()}`}>
                          <Each of={suggestions()} key={(s) => s.repo}>
                            {(s) => (
                              <ListRow
                                testID={`repo-option-${at()}-${s().owner}-${s().name}`}
                                row={{ title: s().repo, subtitle: repoLine(s()) }}
                                fields={["title", "subtitle"]}
                                onPress={() => pick(r(), s())}
                              />
                            )}
                          </Each>
                        </ListGroup>
                      </If>
                      <If when={!s.accounts().some((a) => a.connected) || !picked()}>
                        <GithubActions of={s} />
                      </If>
                      <If when={rows().length > 1}>
                        <Button testID={`repo-remove-${at()}`} variant="ghost" size="sm" label="Remove this repo" class="self-start" onPress={() => removeRow(r().key)} />
                      </If>
                    </Choice>
                  </If>
                  <If when={!ownRepos() && !!r().repo()}>
                    <Choice
                      testID={`row-branch-${at()}`}
                      label="Start from"
                      value={[r().branch() || "The default branch", r().issue() ? `issue #${r().issue().replace(/^#/, "")}` : ""].filter(Boolean).join(", ")}
                      mono={!!r().branch()}
                      open={opened() === `branch-${r().key}`}
                      onPress={() => toggle(`branch-${r().key}`)}
                    >
                      <View class="flex-row gap-2">
                        <Field class="flex-1" testID={`repo-branch-${at()}`} label="Branch (optional)" value={r().branch()} onChange={(v) => r().branch.set(v)} placeholder="main" keyboardType="url" mono />
                        <Field class="w-28" testID={`repo-issue-${at()}`} label="Issue (optional)" value={r().issue()} onChange={(v) => r().issue.set(v)} placeholder="42" mono />
                      </View>
                      <If when={branches().length > 0}>
                        <View testID={`repo-branches-${at()}`} role="radiogroup" accessibilityLabel="Branch" class="flex-row flex-wrap gap-2">
                          <Each of={branches()} key={(b) => b}>
                            {(b) => (
                              <Button
                                testID={`repo-branch-${at()}-pick-${b()}`}
                                size="sm"
                                label={b() === picked()?.default_branch ? `${b()} (default)` : b()}
                                variant={r().branch() === b() ? "primary" : "secondary"}
                                selected={r().branch() === b()}
                                onPress={() => r().branch.set(b())}
                              />
                            )}
                          </Each>
                        </View>
                      </If>
                    </Choice>
                  </If>
                </View>
              );
            }}
          </Each>
          {/* Focused says what they come to in one line, and opens them from it. */}
          <If when={!moreShown()}>
            <Choice testID="row-more" label="More choices" value={moreLine()} open={false} onPress={() => more.set(true)} />
          </If>
          <If when={moreShown()}>
            <Choice testID="row-agent" label="Agent" value={agentLabel(agent())} open={opened() === "agent"} onPress={() => toggle("agent")}>
              <AgentPicker
                testID="workspace-agent"
                picked={agent()}
                onPick={(id) => {
                  agent.set(id);
                  message.set("");
                  if (claudeKey() && takesClaudeKey(id) && keyRead() === "idle") void readKey();
                }}
              />
            </Choice>
            <Choice testID="row-pays" label="Pays with" value={paysWith()} open={opened() === "pays"} onPress={() => toggle("pays")}>
              <If when={takesClaudeKey(agent())}>
                <View testID="workspace-models" role="radiogroup" accessibilityLabel="Models" class="flex-row flex-wrap gap-2">
                  <Button
                    testID="models-chatgpt"
                    size="sm"
                    label="Claude plan or ChatGPT"
                    variant={onKey() ? "secondary" : "primary"}
                    selected={!onKey()}
                    onPress={() => chooseKey(false)}
                  />
                  <Button
                    testID="models-claude-key"
                    size="sm"
                    label="Claude models with an API key (billed per use by Anthropic)"
                    variant={onKey() ? "primary" : "secondary"}
                    selected={onKey()}
                    onPress={() => chooseKey(true)}
                  />
                </View>
              </If>
              <If when={onKey()}>
                <View testID="claude-key" class="gap-2">
                  <Text testID="claude-key-state" class={typeof keyRead() === "object" && !keySaved() ? "text-meta text-attention" : "text-meta text-muted-foreground"}>
                    {claudeKeyLine(keyRead())}
                  </Text>
                  <If when={typeof keyRead() === "object" && (!keySaved() || keyReplacing())}>
                    <View class="gap-2">
                      <Input
                        testID="claude-key-input"
                        value={keyText()}
                        onChange={(e: { value: string }) => keyText.set(e.value)}
                        onSubmit={() => void saveKey()}
                        masked
                        autoComplete="off"
                        autoCorrect={false}
                        autoCapitalize="none"
                        placeholder="sk-ant-api03-…"
                        accessibilityLabel="Claude API key"
                        class="h-9 max-wide:h-11 rounded-md border border-border bg-raised px-3 font-mono text-body max-wide:text-input text-foreground placeholder:text-muted-foreground focus:border-border-strong"
                      />
                      <View class="flex-row flex-wrap gap-2">
                        <Button testID="claude-key-save" size="sm" variant="primary" label="Save key" busy={keySaving()} disabled={keySaving()} onPress={() => void saveKey()} />
                        <If when={keyReplacing()}>
                          <Button
                            testID="claude-key-keep"
                            size="sm"
                            variant="ghost"
                            label="Keep the saved key"
                            onPress={() => {
                              keyReplacing.set(false);
                              keyText.set("");
                              keyMessage.set("");
                            }}
                          />
                        </If>
                      </View>
                    </View>
                  </If>
                  <If when={keySaved() && !keyReplacing()}>
                    <Button testID="claude-key-replace" size="sm" variant="ghost" class="self-start" label="Replace the key" onPress={() => keyReplacing.set(true)} />
                  </If>
                  <If when={keyMessage()}>
                    <Text testID="claude-key-message" class="text-meta text-destructive">
                      {keyMessage()}
                    </Text>
                  </If>
                  <Meta testID="claude-key-note">
                    {`${agentLabel(agent())} runs Claude models on your Claude API key, billed per use by Anthropic. This never uses your Claude plan: Claude Code needs the Claude sign-in instead. A task on the key copies none of your sign-ins, and Claude Code's sign-in is off in it.`}
                  </Meta>
                </View>
              </If>
              <If when={!onKey()}>
                <SigninRows of={s} />
              </If>
            </Choice>
            <Choice
              testID="row-checks"
              label="Key check"
              value={noCredentialCheck() ? "Off" : "On"}
              open={opened() === "checks"}
              onPress={() => toggle("checks")}
            >
              <View testID="credential-check" role="radiogroup" accessibilityLabel="Key check" class="gap-2">
                <Text class="text-meta text-muted-foreground">
                  Laelaps refuses a commit or a push to GitHub that carries a key, a sign-in or a private file like .env. Changes to AGENTS.md and CLAUDE.md still wait for your yes either way.
                </Text>
                <View class="flex-row flex-wrap gap-2">
                  <Button
                    testID="credential-check-on"
                    size="sm"
                    label="Check commits and pushes"
                    variant={noCredentialCheck() ? "secondary" : "primary"}
                    selected={!noCredentialCheck()}
                    onPress={() => noCredentialCheck.set(false)}
                  />
                  <Button
                    testID="credential-check-off"
                    size="sm"
                    label="Don't check"
                    variant={noCredentialCheck() ? "primary" : "secondary"}
                    selected={noCredentialCheck()}
                    onPress={() => noCredentialCheck.set(true)}
                  />
                </View>
              </View>
            </Choice>
            <Choice testID="row-name" label="Name" value={name() || "From your words"} open={opened() === "name"} onPress={() => toggle("name")}>
              <Field testID="workspace-name" value={name()} onChange={(v) => name.set(v)} placeholder={prompt().trim() ? nameFrom(prompt()) : "pricing-page"} />
            </Choice>
          </If>
        </View>
        <If when={hasRepo() && !ownRepos() && moreShown()}>
          <Button
            testID="repo-add"
            size="sm"
            variant="ghost"
            label="Add another repo"
            icon="plus"
            class="self-start"
            onPress={() => {
              const row = makeRow();
              rows.set([...rows(), row]);
              opened.set(`repo-${row.key}`);
            }}
          />
        </If>

        <If when={!!missing() && opened() !== "pays"}>
          <View testID="agent-signin" class="gap-3 rounded-md border-2 border-attention p-4">
            <Text testID="agent-signin-line" class="text-body font-semibold text-foreground max-wide:text-input">
              {`${agentLabel(agent())} needs your ${needs().map((kind) => KIND_NAME[kind]).join(" or ")} sign-in`}
            </Text>
            <Meta>You sign in once. Every task after this starts signed in.</Meta>
            {() => <SigninButton of={s} kind={gateKind()} testID="agent-signin-go" size="lg" block />}
            <SigninNotes of={s} />
          </View>
        </If>
        <If when={!missing() && opened() !== "pays"}>
          <SigninNotes of={s} />
        </If>

        <If when={message() || s.message()}>
          <Text testID="new-workspace-message" class="text-body text-destructive">
            {message() || s.message()}
          </Text>
        </If>
        <View class="gap-3">
          <Meta testID="new-task-note">{hasRepo() ? "Runs in a cloud copy of its own and ends in a draft pull request." : "Runs in a cloud copy of its own. Choose a repo to get a pull request."}</Meta>
          <Button testID="workspace-create" variant="primary" size="lg" block label="Start" busy={busy()} disabled={busy()} onPress={() => void submit()} />
        </View>
      </PaneBody>
    </View>
  );
}
