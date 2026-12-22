#!/usr/bin/env bash
# 가상 태블릿으로 .deb 설치부터 케이블 분리까지 검증한다. 실제 USB 장치는 필요 없다.
#
# 필요한 것: Docker와 vhci_hcd가 있는 커널. Docker Desktop의 커널에는 들어 있고,
# 일반 리눅스에서는 `sudo modprobe vhci-hcd`를 먼저 실행한다.
#
# 특권 컨테이너는 호스트의 커널을 그대로 쓴다. 비어 있는 vhci 포트만 골라 쓰고 직접 연결한 포트만
# 떼지만, 시험하는 동안 가상 USB 장치가 호스트에도 나타나므로 운영 서버에서는 실행하지 않는다.
#
#   tests/virtual-tablet/run.sh dist/otter-cli_0.1.0_arm64.deb
set -euo pipefail

deb=${1:?usage: run.sh <otter-cli .deb for this machine>}
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
name=otter-cli-virtual-tablet-$$

docker build -q -t otter-cli-virtual-tablet "$here" >/dev/null
trap 'docker rm -f "$name" >/dev/null 2>&1' EXIT
docker run -d --name "$name" --privileged --network none \
    --tmpfs /run --tmpfs /tmp otter-cli-virtual-tablet >/dev/null
docker cp -q "$deb" "$name":/root/otter-cli.deb
docker cp -q "$here/tablet.py" "$name":/root/tablet.py

docker exec "$name" bash -ec '
    timeout 30 systemctl is-system-running --wait >/dev/null || true
    # 컨테이너의 /dev에는 나중에 생긴 장치가 나타나지 않으므로 커널의 devtmpfs를 연결한다.
    mkdir -p /mnt/dev /dev/bus/usb
    mount -t devtmpfs devtmpfs /mnt/dev
    mount --bind /mnt/dev/bus/usb /dev/bus/usb
    systemctl restart systemd-udevd    # 이미 만들어진 마운트 네임스페이스에는 반영되지 않는다.
    systemctl daemon-reexec            # 컨테이너의 PID 1은 udevd가 뜬 뒤에야 장치 이벤트를 구독한다.
    dpkg -i /root/otter-cli.deb
    udevadm verify /usr/lib/udev/rules.d/70-otter-cli.rules
    systemd-analyze verify otter-cli@001-005.service
    python3 -I /root/tablet.py
    dpkg --purge otter-cli
    ! otter-cli status 2>/dev/null
'
echo "all virtual tablet checks passed"
