FROM rust:1.97-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,sharing=locked \
    cargo test --locked --jobs 2 --features cuda && \
    cargo build --release --locked --jobs 2 --features cuda && \
    install -D target/release/iron-web /out/iron-web

FROM rust:1.97-bookworm AS model
ARG MODEL_REV=5c38ec7c405ec4b44b94cc5a9bb96e735b38267a
RUN mkdir -p /opt/model && base="https://huggingface.co/BAAI/bge-small-en-v1.5/resolve/$MODEL_REV" && \
    for f in config.json tokenizer.json special_tokens_map.json tokenizer_config.json onnx/model.onnx; do \
      curl --fail --silent --show-error --location --retry 3 "$base/$f" -o "/opt/model/$(basename "$f")" || exit 1; done

FROM python:3.11-slim AS ort
RUN set -eu; package=onnxruntime-gpu; \
    pip download --disable-pip-version-check --no-deps --only-binary=:all: "$package==1.22.0" -d /tmp/wheel; \
    python -m zipfile -e /tmp/wheel/*.whl /tmp/unpacked; \
    mkdir -p /opt/ort/lib; cp /tmp/unpacked/onnxruntime/capi/libonnxruntime*.so* /opt/ort/lib/; \
    test -f /opt/ort/lib/libonnxruntime.so.1.22.0

FROM nvidia/cuda:12.8.1-cudnn-runtime-ubuntu24.04 AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends libgomp1 && rm -rf /var/lib/apt/lists/* && mkdir /data
COPY --from=model /opt/model /opt/model
COPY --from=ort /opt/ort/lib /opt/ort/lib
COPY --from=build /out/iron-web /usr/local/bin/iron-web
ENV ORT_DYLIB_PATH=/opt/ort/lib/libonnxruntime.so.1.22.0 IRON_DB=/data/memory.sqlite IRON_DEVICE=cuda
ENTRYPOINT ["iron-web"]
CMD ["check"]
