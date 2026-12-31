// Runs the server of a previewed app (server.rs): the few calls that the Rust library has no words for.
// The app's code gets a Worker of its own (Cloudflare's Worker Loader), made here and given nothing: no
// network, no binding, no key. Its class `App` runs inside the object below as a facet, with a database
// that is its own and no way to the object's.

const APP = "app";
const DAY_MS = 24 * 60 * 60 * 1000;

/** The app's modules, as the desk Worker keeps them: `from` is their address there. */
async function read(desk, from, names, headers) {
  const modules = {};
  for (const name of names) {
    const found = await desk.fetch(`${from}/${name}`, { headers });
    if (!found.ok) throw new Error(`the desk Worker answered ${found.status}`);
    modules[name] = name.endsWith(".wasm") ? { wasm: await found.arrayBuffer() } : await found.text();
  }
  return modules;
}

/** Answers a page's `request` with the app that its header `told` says. The app's code is read only when
 * no copy of it is warm, and is not told that header. */
export async function answer(ctx, env, told, request) {
  const { id, from, names, headers, day, cpuMs, keepDays } = JSON.parse(request.headers.get(told));
  const asked = new Request(request);
  asked.headers.delete(told);
  const until = Date.now() + keepDays * DAY_MS;
  if (((await ctx.storage.getAlarm()) ?? 0) < until - DAY_MS) await ctx.storage.setAlarm(until);
  const app = ctx.facets.get(APP, async () => {
    const worker = env.LOADER.get(id, async () => {
      const modules = await read(env.DESK, from, names, headers);
      return { compatibilityDate: day, mainModule: "index.js", modules, env: {}, globalOutbound: null, limits: { cpuMs } };
    });
    return { class: worker.getDurableObjectClass("App") };
  });
  return app.fetch(asked);
}

/** Nobody came for a while: what the app kept goes, and what this object knows. */
export async function forget(ctx) {
  ctx.facets.delete(APP);
  await ctx.storage.deleteAll();
}
