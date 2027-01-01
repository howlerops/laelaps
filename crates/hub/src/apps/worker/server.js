// The main module of a live app's server (cloudflare.rs, `server`): a Worker without an address, whose
// class `App` only the app's front calls. `sealed.js` comes first, before the app's own code runs.
import "./laelaps-sealed.js";
export { App } from "./index.js";
export default { fetch: () => new Response(null, { status: 404 }) };
