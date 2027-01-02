# Assemble a local Linux amd64 runtime from the already-qualified native ZIP.
FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd AS libraries
RUN set -eu; \
    test "$(dpkg --print-architecture)" = amd64; \
    mkdir -p /runtime/lib64 /runtime/lib /runtime/licenses /runtime/data /runtime/home/comic-sol /runtime/tmp; \
    chown 10001:10001 /runtime/data /runtime/home/comic-sol; chmod 1777 /runtime/tmp; \
    cp -L /lib64/ld-linux-x86-64.so.2 /runtime/lib64/; \
    for lib in libc.so.6 libm.so.6 libgcc_s.so.1 libstdc++.so.6 libz.so.1; do \
        cp -L "/usr/lib/x86_64-linux-gnu/$lib" /runtime/lib/; \
    done; \
    . /etc/os-release; test "$ID" = ubuntu; test -n "$VERSION_ID"; \
    for pkg in libc6 libgcc-s1 libstdc++6 zlib1g; do \
        cp "/usr/share/doc/$pkg/copyright" "/runtime/licenses/$pkg"; \
        dpkg-query -W -f='${Package}\t${Version}\t${Architecture}\t'"$ID-$VERSION_ID"'\n' "$pkg" >> /runtime/os-packages.tsv; \
    done; \
    cp -R /usr/share/common-licenses /runtime/licenses/

FROM scratch
COPY --from=libraries /runtime/ /
COPY candidate/unpacked/comic-sol/ /opt/comic-sol/
ENV HOME=/home/comic-sol
USER 10001:10001
WORKDIR /data
VOLUME ["/data"]
HEALTHCHECK --interval=30s --timeout=10s --start-period=5s --retries=3 \
    CMD ["/opt/comic-sol/comic-sol", "doctor", "--output-root", "/data"]
ENTRYPOINT ["/opt/comic-sol/comic-sol"]
CMD ["mcp", "--root", "/data"]
