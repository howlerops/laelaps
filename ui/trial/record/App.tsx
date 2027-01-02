// Trial: records as soon as it opens and writes down, each second, how far the recording is, so that a
// script can see whether it goes on behind another app.
import { lifecycle, mount, signal, Text, View } from "nsh";
import fs from "fs/promises";
import process from "process";
import { Recorder } from "laelaps-device";

const said = signal("starting");
const lines: string[] = [];
const say = async (line: string) => {
  lines.push(line);
  said.set(line);
  console.log(`trial: ${line}`);
  await fs.writeFile(`${process.dataDir}/trial.log`, `${lines.join("\n")}\n`);
};
const run = async () => {
  await say(`available ${Recorder.available()}, left ${JSON.stringify(Recorder.left())}`);
  const begun = await Recorder.start().catch((error: unknown) => say(`refused: ${error}`));
  if (!begun) return;
  await say(`began ${JSON.stringify(begun)}`);
  let sent = 0;
  for (let n = 0; n < 45; n++) {
    await new Promise((resolve) => setTimeout(resolve, 1000));
    const look = await Recorder.look(begun.id);
    const part = await Recorder.part(begun.id, sent, 1e9);
    sent += atob(part).length;
    await say(`${n} ${lifecycle()} sent ${sent} ${JSON.stringify(look)}`);
  }
  await Recorder.stop(begun.id);
  await say(`stopped ${JSON.stringify(await Recorder.look(begun.id))}`);
};
void run().catch((error) => say(`threw: ${error}`));

mount(() => (
  <View class="flex-1 items-center justify-center bg-background p-6">
    <Text testID="said" class="text-foreground">{said()}</Text>
  </View>
));
