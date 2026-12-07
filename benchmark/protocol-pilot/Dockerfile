# The base image's cached Mathlib files may be root-readable only.
ARG BASE_IMAGE=scribe:cleanup-validated
FROM ${BASE_IMAGE}
USER root
RUN find /opt/lean-project /opt/elan \
    \( -type d ! -perm -555 -o -type f ! -perm -444 \
       -o -type f -perm /111 ! -perm -111 \) \
    -exec chmod a+rX {} +
USER 10001:10001
