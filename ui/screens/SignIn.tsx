// Signed out (standard §7 Sign in): the hub's address (native only), the email sign-in in a centred
// card, "Check your email" with a pasted link for a link opened elsewhere, and the link's landing
// (`/signin#token=…`). On the hub's own web page, when the hub has it on, "Continue with GitHub"
// under the email form (M2-003i, ui/github.ts) and the landing of GitHub's return.
//
// The hub mails a sign-in link only to the one address it allows, so a redeemed link is that
// person's own sign-in: the session is stored at once, with no confirm step.

import type { JSX } from "nsh";
import { openUrl, platform, Scroll, signal, Text, UrlScheme, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { AppMark, Body, Button, Display, Field, Meta, Note, Trail } from "../components";
import { ApiError, hub, normalizeHub, notice, pageOrigin, request, saveSession, type Session, setHub } from "../hub";
import { signinToken } from "../address";
import { finishGithub, githubFailure, githubHere, githubNote, githubOffNote, signInOptions, startGithub } from "../github";
import { go } from "../store";

/** What a failed sign-in call means to the person. */
export function signInFailure(error: unknown): string {
  if (!(error instanceof ApiError)) return "Can't reach Laelaps. Check your connection and try again.";
  if (error.status === 400) return "Enter your email address.";
  if (error.status === 403) return "This email address has no account on this hub.";
  if (error.status === 410) return "This sign-in link is used or expired. Ask for a new one.";
  if (error.status === 429) return "Too many tries. Wait a minute, then try again.";
  if (error.status === 503) return "Email sign-in is not set up on this hub.";
  return "That didn't go through. Try again.";
}

/** Trades a sign-in token for a session and stores it. Resolves to an error to show, or "". */
async function redeem(token: string): Promise<string> {
  try {
    const granted = await request<Session>("POST", "/v1/auth/email/redeem", { body: { token }, auth: false });
    await saveSession(granted);
    notice.set("");
    return "";
  } catch (error) {
    return signInFailure(error);
  }
}

/** The centred card every signed-out screen sits in (max 380, `panel`, radius 12, padding 32). */
function Card(props: { children?: JSX.Element; below?: JSX.Element }) {
  return (
    <Scroll class="flex-1 bg-background">
      <View class="min-h-full flex-1 items-center justify-center px-4 py-12">
        <View class="w-full max-w-[380px] gap-6 rounded-lg border border-border bg-card p-8 max-wide:p-6">
          <AppMark size="lg" />
          {props.children}
        </View>
        {props.below}
      </View>
    </Scroll>
  );
}

const hostOf = (base: string | null) => (base ?? "").replace(/^https?:\/\//, "");

export function HubAddress() {
  const typed = signal("");
  const error = signal("");
  const save = async () => {
    const base = normalizeHub(typed());
    if (!base) {
      error.set("Enter the hub's address, like https://hub.example.com");
      return;
    }
    error.set("");
    await setHub(base);
  };
  return (
    <Card>
      <View class="gap-2">
        <Display>Connect to your hub</Display>
        <Note>The hub's address, the one `laelaps login --hub` uses.</Note>
      </View>
      <View class="gap-3">
        <Field
          testID="hub"
          label="Hub address"
          value={typed()}
          onChange={(v) => typed.set(v)}
          onSubmit={save}
          placeholder="https://hub.example.com"
          keyboardType="url"
          error={error()}
        />
        <Button testID="hub-save" variant="primary" size="lg" block label="Continue" onPress={save} />
      </View>
    </Card>
  );
}

export function SignIn() {
  const email = signal("");
  const sentTo = signal("");
  const status = signal("");
  const busy = signal(false);
  const pasted = signal("");
  const github = signal(false);
  /** Why GitHub is not offered here, said under the email form instead of a silent gap. */
  const githubOff = signal("");
  const githubUrl = signal("");
  if (githubHere(hub()))
    void signInOptions().then((options) => {
      github.set(options.github);
      githubOff.set(githubOffNote(options));
      githubUrl.set(options.github_off === "other_address" ? (options.github_url ?? "") : "");
    });
  const continueGithub = async () => {
    busy.set(true);
    status.set("");
    notice.set("");
    try {
      await startGithub(hub() ?? "");
    } catch (error) {
      status.set(githubFailure(error));
      busy.set(false);
    }
  };
  const send = async () => {
    const address = email().trim();
    if (!address.includes("@")) {
      status.set("Enter your email address.");
      return;
    }
    busy.set(true);
    status.set("");
    notice.set("");
    try {
      await request("POST", "/v1/auth/email/start", { body: { email: address }, auth: false });
      sentTo.set(address);
    } catch (error) {
      status.set(signInFailure(error));
    }
    busy.set(false);
  };
  const usePasted = async () => {
    const token = signinToken(pasted());
    if (!token) {
      status.set("That is not a sign-in link.");
      return;
    }
    status.set("Signing in…");
    status.set(await redeem(token));
  };
  // A page its own hub serves names no hub (standard §7); anywhere else the hub can be changed.
  const ownHub = platform.os === "web" && pageOrigin(UrlScheme.url()) === hub();
  const hubLine =
    ownHub ? undefined : (
      <View class="mt-4 flex-row items-center gap-1">
        <Meta>{`Hub: ${hostOf(hub())}`}</Meta>
        <Meta>·</Meta>
        <BaseButton testID="hub-change" onPress={() => hub.set(null)} class="rounded-sm focus-visible:outline-2 focus-visible:outline-ring">
          <Text class="text-meta font-medium text-foreground underline">Change</Text>
        </BaseButton>
      </View>
    );
  return (
    <Card below={hubLine}>
      <If when={notice()}>
        <Text class="text-body text-attention">{notice()}</Text>
      </If>
      <If when={!sentTo()}>
        <View testID="signin-email" class="gap-6">
          <View class="gap-2">
            <Display>Sign in to Laelaps</Display>
            <Note>{github() ? "Give a coding agent a task. It works in the cloud and sends you a pull request." : "We'll email you a link."}</Note>
          </View>
          <If when={github()}>
            <View class="gap-3">
              <Button testID="github-signin" variant="primary" size="lg" block label="Continue with GitHub" disabled={busy()} onPress={() => void continueGithub()} />
              <Meta class="text-center">Your repos come with it.</Meta>
              <View class="flex-row items-center gap-3">
                <View class="h-px flex-1 bg-border" />
                <Meta>or</Meta>
                <View class="h-px flex-1 bg-border" />
              </View>
            </View>
          </If>
          <View class="gap-3">
            <Field
              testID="email"
              label="Email"
              value={email()}
              onChange={(v) => email.set(v)}
              onSubmit={send}
              placeholder="you@example.com"
              keyboardType="email-address"
            />
            <Button testID="email-send" variant={github() ? "secondary" : "primary"} size="lg" block label="Email me a link" busy={busy()} disabled={busy()} onPress={() => void send()} />
          </View>
          <If when={githubOff()}>
            <View class="gap-2">
              <Meta testID="github-off">{githubOff()}</Meta>
              <If when={githubUrl()}>
                <Button testID="github-elsewhere" variant="secondary" size="sm" class="self-start" label="Open that address" onPress={() => void openUrl(githubUrl())} />
              </If>
            </View>
          </If>
        </View>
      </If>
      <If when={sentTo()}>
        <View testID="signin-sent" class="gap-6">
          <View class="gap-2">
            <Display>Check your email</Display>
            <Body>{sentTo()}</Body>
            <Note>The link works once and expires in 15 minutes.</Note>
          </View>
          <View class="flex-row flex-wrap gap-2">
            <Button
              testID="email-change"
              variant="ghost"
              size="sm"
              label="Use a different email"
              onPress={() => {
                sentTo.set("");
                status.set("");
              }}
            />
            <Button testID="email-resend" variant="ghost" size="sm" label="Send again" disabled={busy()} onPress={() => void send()} />
          </View>
          <View class="gap-3 border-t border-border pt-5">
            <Field
              testID="signin-link"
              label="Opened the email somewhere else? Paste the link."
              value={pasted()}
              onChange={(v) => pasted.set(v)}
              onSubmit={usePasted}
              placeholder="https://…/signin#token=…"
              keyboardType="url"
            />
            <Button testID="signin-link-use" variant="secondary" size="md" block label="Sign in with the link" onPress={() => void usePasted()} />
          </View>
        </View>
      </If>
      <If when={status()}>
        <Text testID="signin-status" class="text-body text-muted-foreground">
          {status()}
        </Text>
      </If>
    </Card>
  );
}

/** The sign-in link's landing (`/signin#token=…`): redeems the token, then home. */
export function SigningIn(props: { token: string }) {
  const status = signal("Signing you in…");
  const failed = signal(false);
  void redeem(props.token).then((problem) => {
    if (!problem) {
      go({ name: "home" });
      return;
    }
    failed.set(true);
    status.set(problem);
  });
  return (
    <Card>
      <Display>Sign in</Display>
      <View class="flex-row items-center gap-2">
        <Text testID="signing-in" class="shrink text-body text-muted-foreground">
          {status()}
        </Text>
        <If when={!failed()}>
          <Trail />
        </If>
      </View>
      <If when={failed()}>
        <Button testID="signin-again" variant="primary" size="lg" block label="Back to sign in" onPress={() => go({ name: "home" })} />
      </If>
    </Card>
  );
}

/** The hub's return from GitHub (`/#/auth/github?…`): finishes the sign-in (then home) or the link
 * from Settings (then Settings, with what came of it). */
export function GithubLanding(props: { params: string }) {
  const status = signal("Finishing with GitHub…");
  const failed = signal(false);
  void finishGithub(new URLSearchParams(props.params), hub() ?? "").then(
    async (done) => {
      if ("session" in done) {
        await saveSession(done.session);
        notice.set("");
        go({ name: "home" });
        return;
      }
      if (done.back !== "settings") {
        githubNote.set(`GitHub account connected: @${done.linked}.`);
        go({ name: done.back });
        return;
      }
      githubNote.set(`GitHub linked: @${done.linked}. You can sign in with GitHub now.`);
      go({ name: "settings" });
    },
    (error) => {
      failed.set(true);
      status.set(githubFailure(error));
    },
  );
  return (
    <Card>
      <Display>Sign in</Display>
      <View class="flex-row items-center gap-2">
        <Text testID="github-landing" class="shrink text-body text-muted-foreground">
          {status()}
        </Text>
        <If when={!failed()}>
          <Trail />
        </If>
      </View>
      <If when={failed()}>
        <Button testID="github-again" variant="primary" size="lg" block label="Back" onPress={() => go({ name: "home" })} />
      </If>
    </Card>
  );
}
