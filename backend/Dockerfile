# BuildKit selects only the archive for the requested Linux architecture.
ARG TARGETARCH
FROM scratch AS archive-amd64
ADD azemu-*-linux-x64.tar.gz /
FROM scratch AS archive-arm64
ADD azemu-*-linux-arm64.tar.gz /
FROM archive-${TARGETARCH} AS package

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=package --chmod=755 /azemu-*/azemu /usr/local/bin/azemu
COPY --from=package /azemu-*/LICENSE /usr/share/doc/azemu/LICENSE
USER 65532:65532
WORKDIR /data
EXPOSE 8080 10000 10001 10002
STOPSIGNAL SIGINT
ENTRYPOINT ["/usr/local/bin/azemu"]
CMD ["start", "--docker", "--portal", "--data-dir", "/data"]
