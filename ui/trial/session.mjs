const base = process.env.SM_BASE_URL;
const call = async (method, path, { token, body } = {}) => {
  const reply = await fetch(`${base}${path}`, { method, headers: { ...(token ? { authorization: `Bearer ${token}` } : {}), "content-type": "application/json" }, body: body && JSON.stringify(body) });
  const text = await reply.text();
  return { status: reply.status, body: text ? JSON.parse(text) : null };
};
const boot = await call("POST", "/v1/auth/bootstrap", { token: process.env.BOOTSTRAP_OWNER_TOKEN, body: { org_name: "Lab", user_name: "Ada" } });
const b = boot.body;
process.stdout.write(JSON.stringify({ token: b.session.token, expires_at: b.session.expires_at, user: b.user, org: b.org ?? { id: b.org_id, name: "Lab" }, role: "owner" }));
