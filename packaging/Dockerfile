# The image people run: HomeSM's static program and the web UI. Built by
# packaging/image.sh, whose build context holds the folder homesm/, with the
# program `homesm` and the web UI in `ui/`, and the health check's program
# homesm-health (docs/development/release.md).
#
# - It runs as its own user (10001), never as root.
# - The home's data is the volume /data, and so is the version an update
#   installed: this image's program starts it when it is the newer one.
# - It answers on port 8080.
# - Docker's health check runs /bin/homesm-health (packaging/image-health.rs),
#   which asks HomeSM for /api/v1/health and can do nothing else. It is the
#   one program in the image beside HomeSM and its modules: the image has no
#   shell, no BusyBox and no other tool.
# - The machine's root certificates, for the modules that reach services over
#   HTTPS, are the bundle of Alpine Linux 3.24.4.
#
# The first stage only gathers files; nothing of Alpine runs in the image. Its
# base image is named by its digest and nothing is installed into it, so the
# stage gives the same files in every build. A newer Alpine is taken by
# changing the digest here (docker buildx imagetools inspect alpine:3.24).
FROM alpine:3.24@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf AS files
RUN mkdir -p /image/bin /image/etc/ssl/certs /image/opt /image/data /image/run /image/tmp \
 && cp /etc/ssl/certs/ca-certificates.crt /image/etc/ssl/certs/ca-certificates.crt \
 && printf 'homesm:x:10001:10001:homesm:/data:/sbin/nologin\n' > /image/etc/passwd \
 && printf 'homesm:x:10001:\n' > /image/etc/group \
 && chown 10001:10001 /image/data /image/run \
 && chmod 0750 /image/data /image/run \
 && chmod 1777 /image/tmp
COPY homesm /image/opt/homesm
COPY homesm-health /image/bin/homesm-health
# A build context made on Windows carries no permission bits: folders and the
# programs can be run, the web UI's files only read.
RUN find /image/opt/homesm -type d -exec chmod 0755 {} + \
 && find /image/opt/homesm -type f -exec chmod 0644 {} + \
 && find /image/opt/homesm -maxdepth 1 -type f ! -name LICENSE ! -name NOTICE ! -name '*.txt' -exec chmod 0755 {} + \
 && chmod 0755 /image/bin/homesm-health
# How this HomeSM was installed, for its own updates, which it installs in the
# volume /data (docs/running.md, "Updates of HomeSM").
RUN echo image > /image/opt/homesm/installed-as \
 && chmod 0644 /image/opt/homesm/installed-as

FROM scratch
ARG VERSION=0.0.0
ARG REVISION=unknown
LABEL org.opencontainers.image.title="HomeSM" \
      org.opencontainers.image.description="HomeSM home automation: the core, its built-in modules and the web UI" \
      org.opencontainers.image.licenses="Apache-2.0 AND GPL-3.0-or-later" \
      org.opencontainers.image.version="${VERSION}" \
      org.opencontainers.image.revision="${REVISION}"
COPY --from=files /image/ /
# The modules' sockets live in /run, inside the container, so that the data
# volume may be any kind of folder.
ENV SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt \
    XDG_RUNTIME_DIR=/run
USER 10001:10001
WORKDIR /data
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
  CMD ["/bin/homesm-health"]
# HomeSM starts itself again in the same process (after an update, for a
# restore), so the container goes on. Options of the core given after the
# image's name are added to these.
ENTRYPOINT ["/opt/homesm/homesm", "core", "--data", "/data", "--ui", "/opt/homesm/ui", "--listen", "0.0.0.0:8080"]
