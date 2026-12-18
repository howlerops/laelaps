-- Where a machine's device-code pairing came from, so the person asked to approve it can see it
-- first (the app's Approve a computer screen, POST /v1/devices/lookup): the requester's
-- CF-Connecting-IP and Cloudflare's country code (CF-IPCountry), when the request had them.
ALTER TABLE device_pairings ADD COLUMN requested_ip TEXT;
ALTER TABLE device_pairings ADD COLUMN requested_country TEXT;
