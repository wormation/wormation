# Appended only to the reviewed dependency Dockerfile on a fresh CI builder.
# Commit the marker last: a cancelled copy must leave both targets unusable.
FROM chef AS seed-cargo
RUN --mount=type=bind,from=native-deps,source=/src/target,target=/native \
    --mount=type=bind,from=wasm-deps,source=/src/target,target=/wasm \
    --mount=type=cache,id=wormation-release-seed,target=/seed \
    rm -rf /seed/ready /seed/native /seed/wasm && \
    cp -a /native /seed/native && cp -a /wasm /seed/wasm && touch /seed/ready
