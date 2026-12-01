# Minimal image around the static Linux binary. CI unpacks each static
# release archive into target/image/<arch>/ and builds with that context:
#   docker buildx build --platform linux/amd64,linux/arm64 -f packaging/Dockerfile target/image
FROM scratch
ARG TARGETARCH
COPY ${TARGETARCH}/ /
# The saved login and file index live in /data/.megawren, normally a named
# volume. /data is writable by any user ID, so --user works with a new volume.
# Commands run in /work, where users mount the host folder to download into and
# upload from. An image cannot mount host folders itself.
ENV HOME=/data
WORKDIR /work
VOLUME /data
ENTRYPOINT ["/usr/bin/megawren"]
LABEL org.opencontainers.image.source="https://github.com/def324/megawren" \
      org.opencontainers.image.description="Terminal file browser and transfer client for MEGA" \
      org.opencontainers.image.licenses="MIT"
