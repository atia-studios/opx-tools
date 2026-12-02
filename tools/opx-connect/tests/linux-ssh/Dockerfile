FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update \
    && apt-get install -y --no-install-recommends openssh-server iproute2 \
    && rm -f /etc/ssh/ssh_host_* \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --shell /bin/bash opx-test \
    && install -d -o opx-test -g opx-test -m 0700 /home/opx-test/.ssh \
    && install -o opx-test -g opx-test -m 0600 /dev/null /home/opx-test/.ssh/authorized_keys

COPY sshd_config /etc/ssh/sshd_config
COPY entrypoint.sh /usr/local/sbin/opx-test-entrypoint
RUN chmod 0755 /usr/local/sbin/opx-test-entrypoint

EXPOSE 22
ENTRYPOINT ["/usr/local/sbin/opx-test-entrypoint"]
