// The earlier wordings of an idea on their own, for wordings.test.tsx. The app never opens it.
import { mount, signal, View } from "nsh";
import { Window } from "nsh/desktop";
import { hub, session } from "../hub";
import { getIdea, type Idea } from "../ideas";
import { LastChange, Wording, Wordings } from "../screens/Wordings";

function Alone() {
  const idea = signal<Idea | null>(null);
  const shown = signal("");
  const changes = signal(false);
  const see = (id: string, what: boolean) => {
    changes.set(what);
    shown.set(id);
  };
  hub.set("https://hub.test");
  session.set({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" } as never);
  void getIdea("id_1").then((found) => idea.set(found));
  const back = (now: Idea) => {
    idea.set(now);
    shown.set("");
  };
  return (
    <View class="flex-1 p-4">
      <If when={!!idea()}>
        <LastChange idea={idea()!} onOpen={(id) => see(id, false)} onChanges={(id) => see(id, true)} onBack={back} />
        <If when={!shown()}>
          <Wordings idea={idea()!} onOpen={(id) => see(id, false)} />
        </If>
        <If when={!!shown()}>
          <Wording idea={idea()!} id={shown()} changes={changes()} writing={false} onBack={back} onDelete={() => {}} />
        </If>
      </If>
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
