// What `nsh-extra` is where the app has no push service of the system: everywhere but the iPhone app.
// nsh.json links the real one on iOS only, and `"resolve": {"alias"}` points every other target here.

type Press = { id: string; threadId?: string; payload: unknown };
export const Push = {
  available: async (): Promise<boolean> => false,
  register: (): Promise<{ token: string }> => Promise.reject(new Error("no push here")),
  token: async (): Promise<{ token: string } | null> => null,
  on: (_event: "token" | "press", _listener: (event: Press & { token: string }) => void): (() => void) => () => {},
};
