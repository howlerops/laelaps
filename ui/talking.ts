// The Talk button (IDEA-019): somebody talks to an idea instead of typing. It is a recording like any
// other (recorder.ts) that becomes notes like any other (ideaFiles.ts), and once its words are there they
// go to Teumi as what that person said. On the way it is kept on the device, so that a page that was
// closed, or a phone that let go of it, goes on when it is opened again.

import { signal, Storage, untracked } from "nsh";
import { session } from "./hub";
import { type IdeaFile, listFiles, readTalk, type Reading, uploadsOf } from "./ideaFiles";

/** Something that was said, on its way to Teumi: the recording it is, and since when. */
export type Said = { file: string; at: number };
/** How far it is; `read` says where the reading of it stands, null before anybody began. */
export type Landing = Said & { read: Reading | null };

const LOOK_MS = 2000;
/** Within this it goes on by itself. Later it is notes on the idea, to do something with or not. */
const GOES_MS = 60 * 60_000;
const place = (idea: string) => `laelaps.said.${session()?.user?.id ?? ""}.${idea}`;

const all = signal<Record<string, Landing | undefined>>({});
export const landing = (idea: string): Landing | undefined => all()[place(idea)];
const put = (idea: string, now: Landing | undefined) => all.set({ ...untracked(all), [place(idea)]: now });

/** The recording is on the idea: from here on its words are waited for. */
export function landed(idea: string, file: IdeaFile): void {
  const said = { file: file.id, at: Date.now() };
  put(idea, { ...said, read: file.reading ?? null });
  void Storage.setItem(place(idea), JSON.stringify(said)).catch(() => {});
}

/** Nobody waits for it any more: it went to Teumi, or it stays what it is, notes on the idea. */
export function letGo(idea: string): void {
  put(idea, undefined);
  void Storage.removeItem(place(idea)).catch(() => {});
}

/** What was on its way when this idea was closed. */
async function takeUp(idea: string): Promise<void> {
  if (untracked(all)[place(idea)]) return;
  try {
    const kept = JSON.parse((await Storage.getItem(place(idea))) ?? "null") as Said | null;
    if (typeof kept?.file !== "string") return;
    if (Date.now() - kept.at > GOES_MS) return letGo(idea);
    if (!untracked(all)[place(idea)]) put(idea, { ...kept, read: null });
  } catch {
    // Without a place to keep things there is nothing to take up.
  }
}

/** Follows it until its words are there, and hands them over once. Ends with what it returns. */
export function follow(idea: string, there: (talk: string) => void): () => void {
  let over = false;
  let asked = "";
  let looking = false;
  const look = async () => {
    const now = untracked(all)[place(idea)];
    if (!now || looking) return;
    looking = true;
    try {
      const { files } = await listFiles(idea);
      // Another one may have come, or this one gone, while the hub was asked.
      if (over || untracked(all)[place(idea)]?.file !== now.file) return;
      const file = files.find((f) => f.id === now.file);
      if (!file) return letGo(idea);
      const read = file.reading ?? null;
      if (!read && asked !== file.id) {
        // It was saved, and the page was closed before anybody asked for its words.
        asked = file.id;
        await readTalk(idea, file.id);
      } else if (read?.state === "done" && read.talk_id) {
        letGo(idea);
        there(read.talk_id);
      } else if (JSON.stringify(read) !== JSON.stringify(now.read)) put(idea, { ...now, read });
    } catch {
      // The next look tries again; the page itself says when the hub is out of reach.
    } finally {
      looking = false;
    }
  };
  void takeUp(idea).then(look);
  const timer = setInterval(() => void look(), LOOK_MS);
  return () => {
    over = true;
    clearInterval(timer);
  };
}

/** Asks for its words again after that stopped. */
export async function readAgain(idea: string): Promise<void> {
  const now = untracked(all)[place(idea)];
  if (!now) return;
  put(idea, { ...now, read: null });
  const file = await readTalk(idea, now.file);
  const { files } = uploadsOf(idea);
  files.set((untracked(files) ?? []).map((f) => (f.id === file.id ? file : f)));
}
