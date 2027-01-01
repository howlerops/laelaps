// A Worker that has nothing (cloudflare.rs, `door`): Laelaps opens its address as a stranger, to see
// whether Cloudflare asks for a sign-in at the address of a new app.
export default { fetch: () => new Response("Nothing is here.", { headers: { "cache-control": "no-store" } }) };
