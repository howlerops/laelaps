// Throwaway: what a person would press in the Mac app, with a word in a file at each step.
import { writeFile } from "fs/promises";
import process from "process";
import { connectMac, hideMain, macFolder, macState, showMain } from "../macApp";
import { saveSession, session, hub } from "../hub";
import { go, machines, refresh } from "../store";

const lines: string[] = [];
const say = async (line: string) => {
  lines.push(line);
  await writeFile(`${process.dataDir}/trial.log`, `${lines.join("\n")}\n`);
};
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
export async function drive() {
  // Opened again: nothing is pressed.
  if (process.env.LAELAPS_TRIAL_SESSION === "again") return;
  await wait(5000);
  await say(`hub ${hub()} session ${!!session()}`);
  await saveSession(JSON.parse(process.env.LAELAPS_TRIAL_SESSION ?? "null"));
  await wait(1500);
  go({ name: "settings" });
  await wait(2500);
  await say("MARK settings");
  await wait(8000);
  void connectMac();
  for (let n = 0; n < 60 && macState().at !== "on"; n++) {
    await say(`state ${JSON.stringify(macState())}`);
    await wait(1000);
  }
  await wait(12000);
  await refresh();
  await say(`state ${JSON.stringify(macState())} folder ${macFolder()} machines ${JSON.stringify(machines())}`);
  await say("MARK on");
  await wait(8000);
  hideMain();
  await wait(4000);
  await say("MARK hidden");
  await wait(8000);
  await refresh();
  await say(`hidden: state ${JSON.stringify(macState())} ${JSON.stringify(machines().map((m) => m.presence))}`);
  showMain();
  await wait(2000);
  await say("MARK shown");
}
