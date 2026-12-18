// The shell (standard §5): two panes at the layout's `wideFrom` and above (a resizable sidebar on
// `panel` and the main pane on `bg`), a navigation stack below it (one page at a time, each with a
// back chevron). The screens give it their content; it decides the arrangement.

import type { JSX } from "nsh";
import { computed, platform, safeArea, Scroll, Text, View } from "nsh";
import { ResizablePanel, ResizablePanelGroup } from "nsh/base";
import { layout, wide } from "../config/ui";
import { IconButton } from "./Button";
import { Toaster } from "./Overlay";

/** Whether the shell shows two panes; changes only when the width crosses `wideFrom`. */
export const isWide = computed(() => wide());

export function AppShell(props: {
  sidebar: () => JSX.Element;
  main: () => JSX.Element;
  /** The page shown below `wideFrom`. */
  narrow: () => JSX.Element;
  overlays?: JSX.Element;
}) {
  return (
    <View class="flex-1 bg-background font-sans text-foreground">
      {() =>
        isWide() ? (
          <ResizablePanelGroup
            class="flex-1"
            handleClass="w-px bg-sidebar-border group-hover:bg-border-strong group-active:bg-ring"
            handleAccessibilityLabel="Resize the sidebar"
          >
            <ResizablePanel
              size={layout().sidebar.width}
              minSize={layout().sidebar.minWidth}
              maxSize={layout().sidebar.maxWidth}
              fixed
            >
              {props.sidebar()}
            </ResizablePanel>
            <ResizablePanel minSize={320}>
              <View class="flex-1 bg-background">{props.main()}</View>
            </ResizablePanel>
          </ResizablePanelGroup>
        ) : (
          <View class="flex-1 bg-background" style={{ paddingTop: safeArea().top }}>
            {props.narrow()}
          </View>
        )
      }
      {props.overlays}
      <Toaster />
    </View>
  );
}

/** A pane's or page's header: on phones a back chevron before the title; on wide screens the title
 * with a close button at the right. `testID` "back" is the way home in both. */
export function PaneHeader(props: { title: string; subtitle?: string; onBack: () => void; actions?: JSX.Element; trailing?: JSX.Element }) {
  return (
    <View class="min-h-14 flex-row items-center gap-2 border-b border-border px-4 py-2 wide:px-6">
      <If when={!isWide()}>
        <IconButton testID="back" icon="back" label="Back" onPress={props.onBack} class="-ml-2" />
      </If>
      <View class="flex-1 gap-0.5">
        <Text role="header" class="text-input font-semibold tracking-[-0.01em] truncate text-foreground wide:text-title wide:tracking-[-0.02em]">
          {props.title}
        </Text>
        <If when={props.subtitle}>
          <Text class="text-meta text-muted-foreground truncate">
            {props.subtitle}
          </Text>
        </If>
      </View>
      {props.trailing}
      {props.actions}
      <If when={isWide()}>
        <IconButton testID="back" icon="close" label="Close" onPress={props.onBack} />
      </If>
    </View>
  );
}

/** A scrolling body with the content measure (760 px detail, standard §4). */
export function PaneBody(props: { children?: JSX.Element; measure?: "detail" | "form"; testID?: string }) {
  return (
    <Scroll testID={props.testID} class="flex-1">
      <View class={`w-full gap-4 self-center p-4 wide:p-6 ${props.measure === "form" ? "max-w-[400px]" : "max-w-[760px]"}`}>{props.children}</View>
    </Scroll>
  );
}

/** "⌘K" on Apple platforms, "Ctrl+K" elsewhere. */
export const paletteKey = () => (platform.os === "macos" || platform.os === "ios" ? "⌘K" : "Ctrl+K");
