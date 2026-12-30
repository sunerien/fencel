FROM public.ecr.aws/docker/library/alpine@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e AS dev
RUN --mount=type=bind,source=apks,target=/packages \
    apk --repositories-file /dev/null add --no-cache --no-network /packages/*.apk && \
    addgroup -g 10001 developer && \
    adduser -D -H -u 10001 -G developer -h /tmp/home developer && \
    mkdir -p /workspace /run/claude && \
    chown 10001:10001 /workspace /run/claude
ENV HOME=/tmp/home XDG_CACHE_HOME=/tmp/cache CLAUDE_CONFIG_DIR=/run/claude
USER 10001:10001
WORKDIR /workspace
ENTRYPOINT ["/sbin/tini", "-g", "--"]
CMD ["/bin/sh"]

FROM dev AS assistant
USER root
RUN --mount=type=bind,source=bash.apk,target=/bash.apk apk --repositories-file /dev/null add --no-cache --no-network /bash.apk
USER 10001:10001
COPY --chmod=0755 claude /usr/local/bin/claude
COPY LICENSE.md /usr/local/share/doc/claude/LICENSE.md

FROM dev AS desktop
USER root
RUN --mount=type=bind,source=desktop,target=/desktop \
    apk --repositories-file /dev/null verify /desktop/*.apk && \
    apk --repositories-file /dev/null add --no-cache --no-network /desktop/*.apk && \
    mkdir -p /usr/local/share/fencel && chmod 0555 /usr/local/share/fencel
COPY --chmod=0444 desktop.py jwmrc start.html desktop-notices.md /usr/local/share/fencel/
USER 10001:10001
