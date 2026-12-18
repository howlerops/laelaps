// What `sm-mods` is where mods never run: the web page and the phones (UX-005, standard §11.4).
// nsh.json links the real module (ui/ext/sm-mods, Rust) on macOS, Linux and Windows only, the
// desktop and terminal hosts, and `"resolve": {"alias"}` points every other target here, so the
// web bundle carries no mod runtime and no way to run one. Same shape as the native module.

/** Runs UI mods, each in a sandbox of its own: not here. */
export const Mods = {
  load(_id: string, _source: string): void {
    throw new Error("mods do not run here");
  },
  call(_id: string, _input: string): string {
    throw new Error("mods do not run here");
  },
  unload(_id: string): void {},
  available(): boolean {
    return false;
  },
};
