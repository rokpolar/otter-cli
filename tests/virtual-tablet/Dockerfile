FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update -q && apt-get install -qy --no-install-recommends \
        dbus libpam-systemd login procps python3 systemd systemd-sysv udev \
    && systemctl mask console-getty.service systemd-resolved.service systemd-networkd.service
# 특권 컨테이너이므로, 커널 전역 설정을 바꿔 호스트에 영향을 주는 유닛은 막는다.
RUN systemctl mask systemd-binfmt.service proc-sys-fs-binfmt_misc.automount proc-sys-fs-binfmt_misc.mount \
        systemd-sysctl.service systemd-modules-load.service systemd-udev-load-credentials.service
RUN useradd -m -s /bin/bash tester && echo 'tester:tablet-pass' | chpasswd && echo 'root:root-pass' | chpasswd
CMD ["/sbin/init"]
