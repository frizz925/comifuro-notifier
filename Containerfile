FROM rust:alpine AS builder

WORKDIR /usr/src/app
COPY . .

RUN apk update && \
    apk add --no-cache openssl-libs-static openssl-dev musl-dev

RUN --mount=type=cache,dst=/usr/local/cargo/registry \
    --mount=type=cache,dst=/usr/src/app/target \
     cargo install --path .

FROM alpine:edge
WORKDIR /app
COPY --from=builder /usr/local/cargo/bin/comifuro-notifier /usr/local/bin/comifuro-notifier
ENTRYPOINT /usr/local/bin/comifuro-notifier