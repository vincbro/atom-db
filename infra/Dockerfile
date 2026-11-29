# The measured build: fat LTO, stripped (`dist` profile).
FROM rust:1.99-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --profile dist --locked -p atom-api -p atom-lab

FROM debian:trixie-slim
# where the router keeps its SQLite file
RUN mkdir /data
COPY --from=build /src/target/dist/atom-api /usr/local/bin/atom-api
COPY --from=build /src/target/dist/atom-router /usr/local/bin/atom-router
ENTRYPOINT ["atom-api"]
