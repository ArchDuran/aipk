# E2E image (E5-12): aipk built from this repository + Claude Code + Codex, run headless.
#   docker build -f tests/e2e/Dockerfile -t aipk-e2e .
#   docker run --rm -e ANTHROPIC_API_KEY -e OPENAI_API_KEY aipk-e2e
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release -p aipk-cli

FROM node:22-bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates bash \
 && rm -rf /var/lib/apt/lists/* \
 && npm install -g @anthropic-ai/claude-code @openai/codex \
 && useradd -m e2e
COPY --from=build /src/target/release/aipk /usr/local/bin/aipk
COPY --chown=e2e . /src
USER e2e
WORKDIR /src
ENTRYPOINT ["tests/e2e/run.sh", "--aipk", "/usr/local/bin/aipk"]
