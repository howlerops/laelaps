// Overlays (standard §6): the bottom sheet and dialog, toasts, and the Cmd/Ctrl+K palette. These
// are the only things with a shadow (§2.4).

import type { JSX } from "nsh";
import { Overlay, safeArea, signal, Text, View } from "nsh";
import {
  Command,
  type CommandItem,
  Dialog as BaseDialog,
  Sheet as BaseSheet,
  Toast,
  type ToastEntry,
  ToastManager,
  ToastStack,
} from "nsh/base";
import { covers } from "../actions";
import { wide } from "../config/ui";
import { Title } from "./Type";

/** A bottom sheet (phones: approvals, confirmations): `raised` panel, top corners 14, a grabber. */
export function Sheet(props: { open: boolean; onClose: () => void; title?: string; children?: JSX.Element; footer?: JSX.Element; testID?: string }) {
  return (
    <BaseSheet
      testID={props.testID}
      open={props.open}
      onOpenChange={(e) => {
        if (!e.open) props.onClose();
      }}
      side="bottom"
      closeOnSwipe
      grabber
      grabberClass="mx-auto mt-2 h-1 w-9 rounded-full bg-border-strong"
      accessibilityLabel={props.title}
      popupClass="rounded-t-xl border-t border-border bg-raised px-4 pb-6 pt-2 shadow-[0_8px_24px_rgb(0_0_0/0.35)]"
      backdropClass="bg-scrim"
      footer={props.footer}
      footerClass="gap-2 pt-4"
    >
      <View class="gap-3 pt-2">
        <If when={props.title}>
          <Title>{props.title}</Title>
        </If>
        {props.children}
      </View>
    </BaseSheet>
  );
}

/** A centred dialog (desktop confirmations): `raised`, radius 12, padding 24, max 440 wide. */
export function Dialog(props: { open: boolean; onClose: () => void; title?: string; children?: JSX.Element; testID?: string }) {
  covers(() => props.open);
  return (
    <BaseDialog
      testID={props.testID}
      open={props.open}
      animation="fade"
      accessibilityLabel={props.title}
      onOpenChange={(e) => {
        if (!e.open) props.onClose();
      }}
      backdropClass="bg-scrim"
      class="m-auto w-[440px] max-w-full gap-4 rounded-lg border border-border bg-raised p-6 shadow-[0_8px_24px_rgb(0_0_0/0.35)]"
    >
      <If when={props.title}>
        <Title>{props.title}</Title>
      </If>
      {props.children}
    </BaseDialog>
  );
}

/** One muted sentence in the middle of an empty pane, with an optional single action. */
export function EmptyState(props: { text: string; action?: JSX.Element; testID?: string }) {
  return (
    <View class="flex-1 items-center justify-center gap-3 p-8">
      <Text testID={props.testID} class="text-center text-body text-muted-foreground">
        {props.text}
      </Text>
      {props.action}
    </View>
  );
}

// ---- toasts -----------------------------------------------------------------------------------
// Short results only ("Approved", "Copied"); never an error that needs action (§6).

const manager = new ToastManager();
const shown = signal<ToastEntry[]>([]);
const expanded = signal(false);
let ticker: ReturnType<typeof setInterval> | null = null;
const sync = () => {
  shown.set(manager.visible(3));
  if (manager.isEmpty() && ticker) {
    clearInterval(ticker);
    ticker = null;
  }
};

export function toast(title: string): void {
  manager.push(`t${Date.now()}${Math.random()}`, { title }, { timeout: 3000 });
  sync();
  // The lifecycle only needs a clock while a toast is up.
  ticker ??= setInterval(() => {
    if (manager.advance(expanded()).changed) sync();
  }, 100);
}

/** At the foot of a phone's screen, and over the header in a wide window, where the foot has the button
 * that sends: a toast there takes its press. */
export function Toaster() {
  const titleOf = (t: ToastEntry) => (t.value as { title: string }).title;
  return (
    <Overlay class={`pointer-events-none inset-x-0 items-center p-4 ${wide() ? "top-0" : "bottom-0"}`} style={{ paddingBottom: wide() ? 0 : safeArea().bottom + 16 }}>
      <ToastStack
        placement={wide() ? "topCenter" : "bottomCenter"}
        class="pointer-events-auto w-80 max-w-full"
        onExpandedChange={(e) => expanded.set(e.expanded)}
        onCancel={() => {
          const newest = shown().filter((t) => t.status !== "ending").at(-1);
          if (newest) {
            manager.dismiss(newest.id);
            sync();
          }
        }}
      >
        <Each of={shown()} key={(t: ToastEntry) => t.id}>
          {(t) => (
            <Toast
              transitionStatus={t().status}
              accessibilityLabel={titleOf(t())}
              onDismissRequest={() => {
                manager.dismiss(t().id);
                sync();
              }}
              class="rounded-full border border-border bg-popover px-4 py-2 shadow-[0_8px_24px_rgb(0_0_0/0.35)] transition-all duration-200"
              startingClass={`${wide() ? "-translate-y-4" : "translate-y-4"} opacity-0`}
              endingClass="scale-95 opacity-0"
            >
              <Text class="text-center text-body font-medium text-popover-foreground">{titleOf(t())}</Text>
            </Toast>
          )}
        </Each>
      </ToastStack>
    </Overlay>
  );
}

// ---- command palette --------------------------------------------------------------------------

export type PaletteCommand = CommandItem & { run: () => void; /** A muted note at the right ("macbook · Needs you"). */ detail?: string };

/** "Filter or create…": every action and every session (§6), in a dialog on Cmd/Ctrl+K. */
export function CommandPalette(props: { open: boolean; onClose: () => void; commands: PaletteCommand[] }) {
  return (
    <BaseDialog
      testID="palette"
      open={props.open}
      animation="fade"
      accessibilityLabel="Command palette"
      onOpenChange={(e) => {
        if (!e.open) props.onClose();
      }}
      backdropClass="bg-scrim"
      class="mx-auto mt-24 w-[560px] max-w-full overflow-hidden rounded-lg border border-border bg-popover shadow-[0_8px_24px_rgb(0_0_0/0.35)]"
    >
      <Command
        items={props.commands}
        placeholder="Filter or create…"
        accessibilityLabel="Commands"
        searchAccessibilityLabel="Filter commands"
        autoFocus
        onSelect={({ id }) => {
          const chosen = props.commands.find((c) => c.id === id);
          props.onClose();
          chosen?.run();
        }}
        searchBarClass="flex-row items-center gap-2 border-b border-border px-4"
        searchClass="h-12 flex-1 text-body text-foreground placeholder:text-muted-foreground"
        listClass="max-h-80 p-1"
        groupClass="px-3 pb-1 pt-2 text-label font-medium text-muted-foreground"
        separatorClass="-mx-1 my-1 h-px bg-border"
        itemClass="group h-9 flex-row items-center rounded-md px-3 focus:bg-accent disabled:opacity-50"
        empty={<Text class="py-6 text-center text-body text-muted-foreground">Nothing matches.</Text>}
        renderItem={(entry) => (
          <View class="flex-1 flex-row items-center gap-2">
            <Text class="flex-1 text-body text-foreground">
              {entry.label}
            </Text>
            <Text class="text-meta text-muted-foreground">{entry.shortcutLabel ?? props.commands.find((c) => c.id === entry.id)?.detail ?? ""}</Text>
          </View>
        )}
      />
    </BaseDialog>
  );
}
