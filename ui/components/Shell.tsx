// The shell (standard §5): two panes at the layout's `wideFrom` and above (a resizable sidebar on
// `panel` and the main pane on `bg`), a navigation stack below it (one page at a time, each with a
// back chevron, and a swipe from the left edge goes back). The screens give it their content; it
// decides the arrangement.

import type { JSX } from "nsh";
import { computed, safeArea, Scroll, Text, View } from "nsh";
import { ResizablePanel, ResizablePanelGroup } from "nsh/base";
import { keyLabel, layout, sidebarHidden, wide } from "../config/ui";
import { IconButton } from "./Button";
import { Toaster } from "./Overlay";

/** Whether the shell shows two panes; changes only when the width crosses `wideFrom`. */
export const isWide = computed(() => wide());

/** How far a swipe from the left edge has to travel to go back, in points. */
const SWIPE_BACK = 72;

export function AppShell(props: {
  sidebar: () => JSX.Element;
  main: () => JSX.Element;
  /** The page shown below `wideFrom`. */
  narrow: () => JSX.Element;
  /** Below `wideFrom`: where a swipe from the left edge goes (none on the first page). */
  onSwipeBack?: () => void;
  overlays?: JSX.Element;
}) {
  return (
    <View class="flex-1 bg-background font-sans text-foreground">
      {() =>
        isWide() ? (
          sidebarHidden() ? (
            <View class="flex-1 bg-background">{props.main()}</View>
          ) : (
            <ResizablePanelGroup
              class="flex-1"
              handleClass="w-px bg-sidebar-border group-hover:bg-border-strong group-active:bg-ring"
              handleAccessibilityLabel="Resize the sidebar"
            >
              <ResizablePanel size={layout().sidebar.width} minSize={layout().sidebar.minWidth} maxSize={layout().sidebar.maxWidth} fixed>
                {props.sidebar()}
              </ResizablePanel>
              <ResizablePanel minSize={320}>
                <View class="flex-1 bg-background">{props.main()}</View>
              </ResizablePanel>
            </ResizablePanelGroup>
          )
        ) : (
          <View
            class="flex-1 bg-background"
            style={{ paddingTop: safeArea().top }}
            panActivation={{ edge: "left", direction: "right" }}
            onPanEnd={(e: { translation: { x: number } }) => {
              if (props.onSwipeBack && e.translation.x > SWIPE_BACK) props.onSwipeBack();
            }}
          >
            {props.narrow()}
          </View>
        )
      }
      {props.overlays}
      <Toaster />
    </View>
  );
}

/** A pane's or page's header (standard §5): on phones a back chevron before the title; on wide
 * screens the title with a close button at the right. Under the title, a muted line; `mono` sets it
 * in Geist Mono (a session's "path · machine · agent"). `testID` "back" is the way home in both. */
export function PaneHeader(props: {
  title: string;
  subtitle?: string;
  mono?: boolean;
  /** Beside the title: the "Needs you" pill. */
  badge?: JSX.Element;
  onBack: () => void;
  actions?: JSX.Element;
  trailing?: JSX.Element;
  /** After the muted line: a short state ("Live", "Reconnecting…"). */
  status?: JSX.Element;
  /** Wide screens: no close button (a page that is itself the home of a section). */
  noClose?: boolean;
}) {
  return (
    <View class="min-h-14 flex-row items-center gap-2 border-b border-border px-4 py-2 wide:px-6">
      <If when={!isWide()}>
        <IconButton testID="back" icon="back" label="Back" onPress={props.onBack} large class="-ml-3" />
      </If>
      <If when={isWide() && sidebarHidden()}>
        <IconButton testID="sidebar-show" icon="sidebar" label={`Show the sidebar  ${keyLabel("sidebar.toggle")}`} onPress={() => sidebarHidden.set(false)} />
      </If>
      <View class="flex-1 gap-0.5">
        <View class="flex-row items-center gap-2">
          <Text role="header" class="shrink text-input font-semibold leading-[1.2] tracking-[-0.01em] truncate text-foreground wide:text-title wide:tracking-[-0.02em]">
            {props.title}
          </Text>
          {props.badge}
        </View>
        <If when={props.subtitle || props.status}>
          <View class="flex-row items-center gap-2">
            <Text class={`${props.mono ? "font-mono" : ""} shrink text-meta text-muted-foreground truncate`}>{props.subtitle ?? ""}</Text>
            {props.status}
          </View>
        </If>
      </View>
      {props.trailing}
      {props.actions}
      <If when={isWide() && !props.noClose}>
        <IconButton testID="back" icon="close" label="Close" onPress={props.onBack} />
      </If>
    </View>
  );
}

const MEASURE = { detail: "max-w-[760px]", list: "max-w-[600px]", form: "max-w-[400px]" } as const;

/** A scrolling body with the content measure (standard §4: detail text 760 px, forms 400 px; the
 * settings lists sit between at 600). */
export function PaneBody(props: { children?: JSX.Element; measure?: keyof typeof MEASURE; testID?: string }) {
  return (
    <Scroll testID={props.testID} class="flex-1">
      <View class={`w-full gap-6 self-center p-4 pb-10 wide:p-6 ${MEASURE[props.measure ?? "detail"]}`}>{props.children}</View>
    </Scroll>
  );
}

/** The palette's shortcut as this platform shows it: "⌘K" on a Mac (in a browser too), "Ctrl+K"
 * elsewhere. */
export const paletteKey = () => keyLabel("palette") || "Ctrl+K";
