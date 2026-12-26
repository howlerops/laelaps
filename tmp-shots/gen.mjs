import { readFileSync, writeFileSync } from "node:fs";
import { calls, exits } from "./hostile.mjs";
export const C = "http://127.0.0.1:9911", UDP = "127.0.0.1:9912";
const here = new URL("./", import.meta.url);
export const pages = {};
const add = (name, title, html) => (pages[name] = { secret: Object.keys(pages).length.toString(16).padStart(32, "0"), title, html });
for (const name of ["form", "dashboard", "game"]) add(name, readFileSync(new URL(`pages/${name}.title`, here), "utf8").trim(), readFileSync(new URL(`pages/${name}.html`, here), "utf8"));
add("calls", "Hostile", calls(C, UDP));
for (const [name, html] of Object.entries(exits(C))) add(`exit-${name}`, `Hostile ${name}`, html);
if (process.argv[1].endsWith("gen.mjs")) {
  const all = Object.fromEntries(Object.values(pages).map((p) => [p.secret, { title: p.title, html: p.html }]));
  writeFileSync(new URL("stub/index.mjs", here), `const all=${JSON.stringify(all)};
export default{fetch(req){const [,,,,secret,n]=new URL(req.url).pathname.split("/");const p=all[secret];
return p?Response.json({...p,number:Number(n)||2,newest:2}):Response.json({error:"not_found"},{status:404})}}`);
}
