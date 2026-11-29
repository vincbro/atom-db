# The measured build: fat LTO, stripped (`dist` profile).
FROM rust:1.99-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --profile dist --locked -p atom-api

FROM debian:trixie-slim
COPY --from=build /src/target/dist/atom-api /usr/local/bin/atom-api
ENTRYPOINT ["atom-api"]
