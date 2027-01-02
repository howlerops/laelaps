// Add a computer (standard §7): a dialog on wide screens, a bottom sheet on phones. The person
// types the 8-character code `sm login` shows (OtpInput, ABCD-EFGH), Check code looks it up
// (POST /v1/devices/lookup), the request's origin (time, country, IP) shows in a muted panel, and
// only then Deny or Approve (/v1/devices/deny, /approve).
//
// Above the code: what to type on the computer, whole, with this hub's address in it, and how to get
// Laelaps there. After Approve: what is left to do on the computer. Closing goes back to the page the
// person came from (an idea, their computer).
//
// Anti-phishing (PR #73): the code is never taken from a link alone. A link that names a code
// (`/device?user_code=…`) only shows it for comparison; the person still types the code their own
// computer shows, and a looked-up code that differs from the link's is called out.

import { Clipboard, signal, Text, View } from "nsh";
import { OtpInput } from "nsh/base";
import { Button, ButtonRow, Dialog, Field, isWide, Note, Sheet } from "../components";
import { ApiError, hub, request } from "../hub";
import { age } from "../status";
import { AddThisMac } from "./ThisMac";

type Pending = { user_code: string; requested_at: string; expires_at: string; ip?: string | null; country?: string | null };

/** The comparable form of a user code: upper case, letters and digits only. */
export const plainCode = (code: string) => code.toUpperCase().replace(/[^A-Z0-9]/g, "");
/** ABCDEFGH as the hub writes it: ABCD-EFGH. */
const dashed = (code: string) => (code.length > 4 ? `${code.slice(0, 4)}-${code.slice(4)}` : code);

const when = (iso: string | undefined) => {
  if (!iso) return "";
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) return iso;
  const ago = age(iso);
  const time = at.toLocaleString(undefined, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
  return ago ? `${time} (${ago === "now" ? "just now" : `${ago} ago`})` : time;
};

function failure(error: unknown) {
  const e = error instanceof ApiError ? error : null;
  return e?.status === 404
    ? "No computer is waiting with that code (unknown, expired or already answered)."
    : e?.status === 400
      ? "That code does not look right. It looks like ABCD-EFGH."
      : e?.status === 429
        ? "Too many tries. Wait a minute, then try again."
        : e?.status === 403
          ? "Your role does not allow that."
          : "Can't reach Laelaps right now. Try again.";
}

/** Puts Laelaps on a computer. There is no package yet: it is built from its source, by Rust. */
const GET_LAELAPS = "cargo install --locked --git https://github.com/howlerops/laelaps runner";

/** A command to run on the computer, whole: no word of it is cut. Copy is for an app on that computer. */
export function Command(props: { children: string; testID?: string }) {
  const copied = signal(false);
  const copy = () => {
    void Clipboard.writeText(props.children).then(
      (is) => copied.set(is !== "failed"),
      () => {},
    );
  };
  return (
    <View class="flex-row items-center gap-2 rounded-sm bg-raised py-1 pl-3 pr-1">
      <Text testID={props.testID} class="flex-1 py-1 font-mono text-row leading-[1.5] text-foreground">
        {props.children}
      </Text>
      <Button testID={props.testID && `${props.testID}-copy`} variant="ghost" size="sm" label={copied() ? "Copied" : "Copy"} onPress={copy} />
    </View>
  );
}

/** One line of the origin panel: a muted label and its value. */
function Origin(props: { label: string; value: string; mono?: boolean; testID?: string }) {
  return (
    <View class="min-h-7 flex-row items-center gap-3">
      <Text class="w-16 text-meta text-muted-foreground">{props.label}</Text>
      <Text testID={props.testID} class={`flex-1 text-body text-foreground ${props.mono ? "font-mono" : ""}`}>
        {props.value}
      </Text>
    </View>
  );
}

function ApproveForm(props: { code: string; onClose: () => void }) {
  const code = signal("");
  const name = signal("");
  const status = signal("");
  const busy = signal(false);
  const done = signal(false);
  const approved = signal(false);
  const getting = signal(false);
  const pending = signal<Pending | null>(null);
  const check = async () => {
    const userCode = plainCode(code());
    if (!userCode) {
      status.set("Type the code your computer shows.");
      return;
    }
    busy.set(true);
    status.set("");
    pending.set(null);
    try {
      pending.set(await request<Pending>("POST", "/v1/devices/lookup", { body: { user_code: dashed(userCode) } }));
    } catch (error) {
      status.set(failure(error));
    }
    busy.set(false);
  };
  const answer = async (approve: boolean) => {
    const found = pending();
    if (!found) return;
    const machineName = name().trim() || "My computer";
    busy.set(true);
    status.set("");
    try {
      await request("POST", approve ? "/v1/devices/approve" : "/v1/devices/deny", {
        body: approve ? { user_code: found.user_code, name: machineName } : { user_code: found.user_code },
      });
      pending.set(null);
      code.set("");
      done.set(true);
      approved.set(approve);
      status.set(approve ? `Approved. Two steps are left on ${machineName}: answer y to join, then run this and leave it open:` : "Denied.");
    } catch (error) {
      status.set(failure(error));
    }
    busy.set(false);
  };
  const mismatch = () => {
    const found = pending();
    return !!found && !!props.code && plainCode(found.user_code) !== plainCode(props.code);
  };
  const block = () => !isWide();
  return (
    <View testID="device-form" class="gap-4">
      <If when={!done()}>
        <AddThisMac />
        <View class="gap-2">
          <Note>In a terminal on that computer, run this. Then type the code it shows here.</Note>
          <Command testID="device-login">{`laelaps login --hub ${hub() ?? ""}`}</Command>
          <If when={!getting()}>
            <Button testID="device-get" variant="ghost" size="sm" class="self-start" label="Laelaps is not on it yet" onPress={() => getting.set(true)} />
          </If>
          <If when={getting()}>
            <Note>Put Laelaps on it first. This needs Rust (rustup.rs) and takes a few minutes, once:</Note>
            <Command testID="device-install">{GET_LAELAPS}</Command>
          </If>
        </View>
      </If>
      <If when={props.code}>
        <Text testID="device-linked" class="text-body text-attention">
          {`The link you opened names the code ${props.code}. Only approve it if your own computer shows that code.`}
        </Text>
      </If>
      <View class="gap-1.5">
        <Text class="text-meta font-medium text-muted-foreground">Code</Text>
        <OtpInput
          testID="device-code"
          length={8}
          groups={2}
          validationType="alphanumeric"
          value={code()}
          onChange={({ value }) => {
            code.set(value);
            pending.set(null);
            done.set(false);
          }}
          accessibilityLabel="The code laelaps login shows, 8 letters and digits"
          class="flex-row items-center gap-3 self-start"
          groupClass="flex-row gap-1.5"
          cellClass="h-11 w-9 items-center justify-center rounded-md border border-border bg-raised font-mono text-input text-foreground focus:border-ring data-filled:border-border-strong max-wide:h-12 max-wide:w-[34px]"
          caretClass="h-5 w-0.5 bg-foreground"
        />
      </View>
      <If when={!pending() && !done()}>
        <ButtonRow class={block() ? "flex-col flex-nowrap items-stretch" : undefined}>
          <Button
            testID="device-check"
            variant="primary"
            label="Check code"
            block={block()}
            size={block() ? "lg" : "md"}
            disabled={busy()}
            onPress={() => void check()}
          />
        </ButtonRow>
      </If>
      <If when={!!pending()}>
        <View testID="device-pending" class="gap-4">
          <View testID="device-origin" accessibilityLabel={`Code ${pending()?.user_code ?? ""}`} class="gap-0.5 rounded-lg bg-card px-4 py-3">
            <Origin label="Code" value={pending()?.user_code ?? ""} mono testID="device-origin-code" />
            <Origin label="Time" value={when(pending()?.requested_at)} testID="device-origin-time" />
            <Origin label="Country" value={pending()?.country || "Unknown"} testID="device-origin-country" />
            <Origin label="IP" value={pending()?.ip || "Unknown"} mono testID="device-origin-ip" />
          </View>
          <If when={mismatch()}>
            <Text testID="device-mismatch" class="text-body text-attention">
              This is not the code the link named. Make sure it is the one your computer shows.
            </Text>
          </If>
          <Text class="text-meta text-muted-foreground">
            Approve only if you just ran that command and this is where you are. The request is open until{" "}
            {new Date(pending()?.expires_at ?? "").toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}.
          </Text>
          <Field
            testID="device-name"
            label="A name for it"
            value={name()}
            onChange={(v) => name.set(v)}
            onSubmit={() => void answer(true)}
            placeholder="My computer"
          />
          <ButtonRow class={block() ? "flex-col flex-nowrap items-stretch" : "justify-end"}>
            <Button testID="device-deny" label="Deny" block={block()} size={block() ? "lg" : "md"} disabled={busy()} onPress={() => void answer(false)} />
            <Button
              testID="device-approve"
              variant="primary"
              label="Approve"
              block={block()}
              size={block() ? "lg" : "md"}
              disabled={busy()}
              onPress={() => void answer(true)}
            />
          </ButtonRow>
        </View>
      </If>
      <If when={status()}>
        <Text testID="device-status" class="text-body text-muted-foreground">
          {status()}
        </Text>
      </If>
      <If when={approved()}>
        <Command testID="device-connect">laelaps rc</Command>
      </If>
      <If when={done()}>
        <ButtonRow class={block() ? "flex-col flex-nowrap items-stretch" : "justify-end"}>
          <Button testID="device-done" label="Done" block={block()} size={block() ? "lg" : "md"} onPress={props.onClose} />
        </ButtonRow>
      </If>
    </View>
  );
}

/** The Add a computer flow over whatever page is behind it. */
export function ApproveDevice(props: { code: string; onClose: () => void }) {
  return (
    <>
      {() =>
        isWide() ? (
          <Dialog open onClose={props.onClose} title="Add a computer" testID="device-dialog">
            <ApproveForm code={props.code} onClose={props.onClose} />
          </Dialog>
        ) : (
          <Sheet open onClose={props.onClose} title="Add a computer" testID="device-sheet">
            <ApproveForm code={props.code} onClose={props.onClose} />
          </Sheet>
        )
      }
    </>
  );
}
