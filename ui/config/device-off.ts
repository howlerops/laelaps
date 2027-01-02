// What `laelaps-device` is where the app has no recorder of its own: the web page (whose browser
// records, ui/web-host.js), the terminal and Android. nsh.json links the real module
// (ui/ext/laelaps-device, Rust) on macOS and iOS only, and `"resolve": {"alias"}` points every other
// target here. Same shape as the native module.

type Begun = { id: string; type: string };
type Look = { size: number; seconds: number; level: number; quiet: boolean; ended: boolean; why: string | null };
const none = () => Promise.reject<never>(new Error("none"));

export const Recorder = {
  available: (): boolean => false,
  start: (): Promise<Begun> => none(),
  look: (_id: string): Promise<Look | null> => none(),
  part: (_id: string, _from: number, _to: number): Promise<string> => none(),
  stop: (_id: string): Promise<void> => none(),
  close: (_id: string): Promise<void> => none(),
  left: (): string[] => [],
};

export const Vault = {
  available: (): boolean => false,
  get: (_name: string): Promise<string | null> => none(),
  set: (_name: string, _value: string): Promise<void> => none(),
  remove: (_name: string): Promise<void> => none(),
};
