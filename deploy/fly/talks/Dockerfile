# The reader (services/talks) as it runs on Fly.io: the program, ffmpeg and the model. Built from the
# repo's root: docker build -f deploy/fly/talks/Dockerfile .
FROM rust:1.91-bookworm AS build
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends cmake libclang-dev lld
WORKDIR /src
COPY services/talks/ ./
# For any computer with AVX2, and not for the one this is built on: Fly.io's may have less.
ENV GGML_NATIVE=OFF
RUN cargo build --release --locked --features whisper

FROM debian:bookworm-slim
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends ca-certificates ffmpeg \
  && rm -rf /var/lib/apt/lists/* && useradd --system --no-create-home reader
ADD --checksum=sha256:4baf70dd0d7c4247ba2b81fafd9c01005ac77c2f9ef064e00dcf195d0e2fdd2f --chmod=644 \
  https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en-q5_1.bin /model.bin
ADD --chmod=644 https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.en-q5_1.bin /small.bin
COPY --from=build /src/target/release/talks /usr/local/bin/talks
ENV TALKS_MODEL=/model.bin
USER reader
ENTRYPOINT ["talks"]
CMD ["serve"]
