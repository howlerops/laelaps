// A labelled text input (standard §6 Field): label above (12 px, muted), the input on `raised` with
// a hairline border, radius 8, 36 px (44 px on phones), help or error text below.

import { Text, View } from "nsh";
import { Input } from "nsh/base";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");

export function Field(props: {
  label?: string;
  value: string;
  onChange: (value: string) => void;
  onSubmit?: () => void;
  placeholder?: string;
  help?: string;
  error?: string;
  testID?: string;
  mono?: boolean;
  class?: string;
  keyboardType?: "email-address" | "url" | "default";
}) {
  return (
    <View class={join("gap-1.5", props.class)}>
      <If when={props.label}>
        <Text class="text-meta font-medium text-muted-foreground">{props.label}</Text>
      </If>
      <Input
        testID={props.testID}
        value={props.value}
        onChange={(e) => props.onChange(e.value)}
        onSubmit={props.onSubmit}
        placeholder={props.placeholder}
        accessibilityLabel={props.label ?? props.placeholder}
        keyboardType={props.keyboardType}
        autoCapitalize={props.keyboardType && props.keyboardType !== "default" ? "none" : undefined}
        class={join(
          "h-9 max-wide:h-11 rounded-md border bg-raised px-3 text-body max-wide:text-input text-foreground placeholder:text-muted-foreground",
          "focus:border-border-strong focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring",
          props.error ? "border-destructive" : "border-raised",
          props.mono && "font-mono",
        )}
      />
      <If when={props.error}>
        <Text class="text-meta text-destructive">{props.error}</Text>
      </If>
      <If when={!props.error && props.help}>
        <Text class="text-meta text-muted-foreground">{props.help}</Text>
      </If>
    </View>
  );
}
