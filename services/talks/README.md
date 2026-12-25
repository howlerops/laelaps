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

- **From disk.** An iPhone writes a memo's index after its sound, so the decoder has to jump about
  in the file. It is never given the recording through a pipe.
- **In parts of about two minutes,** cut at the quietest moment of their last 15 seconds, so words
  aren't cut in half. A talk of any length takes the memory of one part.
- **A stop loses at most one part.** Reading from a part's `end_ms` gives exactly the parts an
  unbroken reading would have given.
- **A recording is a stranger's file.** `ffmpeg` may open that file only, as one of a list of
  containers, and gets none of the process's environment.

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
