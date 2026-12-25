# The reader

Turns a recorded talk into timed text on the computer it runs on: `ffmpeg` decodes the recording
and [whisper.cpp](https://github.com/ggml-org/whisper.cpp) hears it. No sound leaves that computer
and none is logged.

It is a Cargo workspace of its own. It builds a C++ library and runs on an ordinary server, not on
Cloudflare, so the main workspace, the Workers' builds and the hub's deploy don't include it.

## Read a recording on your own computer

You need Rust, `cmake`, `libclang` and `ffmpeg` (on a Mac: Xcode's command line tools, and
`brew install cmake ffmpeg`), and a model file, which is not in this repo:

```sh
curl -fL -o ~/ggml-base.en-q5_1.bin \
  https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en-q5_1.bin
cd services/talks
cargo run --release --features whisper -- read ~/memo.m4a --model ~/ggml-base.en-q5_1.bin
```

```text
[0:02.0 - 0:10.4] And so my fellow Americans, ask not what your country can do for you,
```

`--json` prints a part a line, `--from <seconds>` goes on from there, and `--threads <n>` sets how
many cores it takes (all of them by default).

## How it works

- **From disk.** A recorder doesn't know a memo's length until it ends, so the file's index is often
  written after its sound, and the decoder has to jump about in the file. It is never given the
  recording through a pipe.
- **In parts of about two minutes,** cut at the quietest moment of their last 15 seconds, so words
  aren't cut in half. A talk of any length takes the memory of one part.
- **A stop loses at most one part.** Reading from a part's `end_ms` gives exactly the parts an
  unbroken reading would have given.
- **A recording is a stranger's file.** `ffmpeg` may open that file only, as one of a list of
  containers, and gets none of the process's environment.

## How fast, and how good

Measured on December 25, 2026, on talks put together from
[LibriSpeech](https://www.openslr.org/12/)'s test-clean set (CC BY 4.0: audiobook readers, one voice
at a time, no noise) and encoded as 64 kbit/s AAC by Apple's own encoder. A person thinking aloud
into a phone will come out worse. The machines are GitHub's.

| Model | Machine | 30 s | 5 min | 45 min | Wrong words in 45 min |
|---|---|---|---|---|---|
| base.en-q5_1 | Apple M1, 3 cores | 1.7 s | 12 s | 1 min 55 s | 4.3% of 6,608 |
| base.en-q5_1 | AMD EPYC 9V74, 4 vCPU | 5.1 s | 35 s | 5 min 8 s | 4.3% |
| base.en-q5_1 | AMD EPYC 7763, 2 vCPU | 8.7 s | 65 s | 9 min 32 s | 4.3% |
| small.en-q5_1 | Intel Xeon 6975P-C, 4 vCPU | 14 s | 99 s | 14 min 56 s | 3.5% |
| small.en-q5_1 | AMD EPYC 9V45, 2 vCPU | 18 s | 134 s | 19 min 38 s | 3.6% |

Reading takes about 390 MB of memory with base and 640 MB with small. Noise without speech gave no
words. Names are a weak spot: Tintoretto came out as "Tintarat".

## The service

`talks serve` is the same reader for the hub's recordings. The hub sends a signed job, the reader
fetches the recording, and it sends each part back as soon as it has been read.

| Setting | What |
|---|---|
| `TALKS_KEY` | the key it shares with the hub, 32 characters or more |
| `TALKS_HUB` | the hub's address. Recordings come from there, reports go there, and nowhere else |
| `TALKS_MODEL` | the model file |
| `TALKS_IDLE_SECONDS` | it ends after this long without a job (120) |
| `TALKS_LISTEN` | the address it listens on (`0.0.0.0:8080`) |

`POST /v1/jobs`:

```json
{"id": "t1", "recording": "https://<hub>/...", "report_to": "https://<hub>/...", "from_ms": 0}
```

| Answer | Meaning |
|---|---|
| 202 `{"state":"waiting"}` | taken, and it will be read |
| 200 `reading`, `waiting` or `done` | it has this job already; nothing starts twice |
| 401 | not signed with the key, or more than 5 minutes ago |
| 400 | not a job, or an address that isn't the hub's |
| 503 with `Retry-After` | it is going to sleep, or 20 talks are waiting. Send it again |

The reports, each a `POST` to `report_to`:

```json
{"kind": "part", "job": "t1", "total_ms": 2700000, "start_ms": 0, "end_ms": 118240,
 "segments": [{"start_ms": 2000, "end_ms": 10400, "text": "And so my fellow Americans, ..."}]}
{"kind": "done", "job": "t1", "end_ms": 2699980, "total_ms": 2700000}
{"kind": "failed", "job": "t1", "why": "unreadable", "again": false}
```

- `why` is `unreadable`, `too_long`, `too_big`, `not_fetched`, `stopped` or `reader`. `again` says
  whether the same job could work on another try.
- The hub answers 2xx once it has kept the report. On a 5xx or no answer the reader tries again for
  about a minute, so a part can arrive twice: a part is known by its job and `start_ms`. On 410,
  or any other 4xx, the reader drops the talk.
- To go on after a stop, send the job again with `from_ms` set to the last kept part's `end_ms`.
- No report for several minutes means the reader is gone without a word. Send the job again.

Both directions carry `x-talks-time` (Unix seconds) and `x-talks-signature`: the HMAC-SHA256, in
hex, of `talks-job-v1` (or `talks-report-v1`), a newline, the time, a newline and the exact body.
With the key `an example key, 32 bytes or more`, the time `1798000000` and the body `{"id":"t1"}`,
a job's signature is `9b170f8c8a9b1044b85f5555d26047b00d25dfb341b53a53d68b393b0b0d132c`.

**Going to sleep.** The process ends by itself, and whatever runs it has to start it again when a
request comes. A job that arrives at that moment is refused with 503 or can't connect, and is never
taken and then lost, so the hub only has to send it again. The platform must not stop the process
because no connection is open: a talk is read long after its job was answered.

## Where it comes from

| What | License | In this repo |
|---|---|---|
| knowledge-ops' `crates/stt-local`, which the engine and the decoding started from | MIT, the same owner | adapted |
| whisper.cpp, through the crate `whisper-rs` | MIT, and the Unlicense for the crate | a dependency |
| Whisper's model weights, from OpenAI | MIT | no |
| `ffmpeg` | LGPL or GPL, by how it was built | no, run as a program of its own |

What changed from knowledge-ops: reading from disk, cutting at pauses, going on after a stop, and
one path for every container. Its own WAV reader and its queue for live speech stayed behind.

## Tests

```sh
cargo test                       # needs ffmpeg; a stand-in hears
TALKS_MODEL=... TALKS_SPEECH=... cargo test --features whisper
```

`.github/workflows/talks.yml` runs both, with the real model.
