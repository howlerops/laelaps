-- M2B-018: an outside (byo) agent on a user's LAN or VPN is reached through one of the org's
-- machines, whose runner relays the URLs its user listed (`sm relay add`, tunnel.md §3.9).
-- NULL for an agent the hub reaches itself.
ALTER TABLE agents ADD COLUMN relay_machine_id TEXT;
