# The reader on Fly.io

One computer that sleeps until the hub sends it a talk, reads it, and goes back to sleep.
[services/talks](../../../services/talks/README.md) is the program, [fly.toml](fly.toml) its settings.

## Set it up, once

Somebody with the Fly.io account and this repo runs:

```sh
fly apps create laelaps-talks --org <org>
fly tokens create deploy -a laelaps-talks | gh secret set FLY_API_TOKEN -R howlerops/laelaps
```

Then run the workflow **talks-deploy** (Actions, or `gh workflow run talks-deploy`). It also runs by
itself when the reader changes on `main`. It

1. builds the image and tries it: a real recording, the real model, and going to sleep;
2. makes `TALKS_KEY` if Fly.io or the A2A Worker has none. Nobody sees it, and no copy is kept;
3. puts the reader live, and checks that it answers a job signed with that key and refuses others;
4. gives the A2A Worker the same key. Only now does the app offer "Upload a talk".

Without `FLY_API_TOKEN` it stops after the first step and says so.

## Turn it off, or change the key

`wrangler secret delete TALKS_KEY --env production` in `crates/a2a-worker` turns it off at once: the app
says again that recordings can't be turned into text yet. The next run of the workflow makes a new key and
turns it on.

## What it costs

`performance-2x` with 4 GB is $66 a month if it never slept, and it is billed by the second while it is
awake: about $0.09 an hour. A 45-minute talk takes about 10 minutes, so 1 to 2 cents. Asleep it costs its
disk, $0.15 per GB a month. Fly.io has no limit to set on spending; `TALKS_IDLE_SECONDS` keeps a stranger's
request to half a minute.
