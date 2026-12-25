// The two node:zlib calls the credential check uses (nodejs_compat), typed here instead of
// pulling in @types/node for the whole Worker.
declare module "node:zlib" {
  export function inflateSync(data: Uint8Array, options?: { info?: boolean }): Uint8Array;
  export function gunzipSync(data: Uint8Array): Uint8Array;
}
