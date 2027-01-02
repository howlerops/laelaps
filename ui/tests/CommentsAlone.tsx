// The page of an idea in a Mac's window, where a mouse selects its words, for comments.test.tsx. The app
// never opens it.
import { mount, View } from "nsh";
import { Toaster } from "../components";
import { hub, session } from "../hub";
import { Idea } from "../screens/Idea";

function Alone() {
  hub.set("https://hub.test");
  session.set({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" } as never);
  return (
    <View class="flex-1 bg-background">
      <Idea id="idea_a" />
      <Toaster />
    </View>
  );
}

mount(Alone);
