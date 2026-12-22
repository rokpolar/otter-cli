"""USB/IP로 만든 가상 안드로이드 태블릿으로 설치된 otter-cli를 끝까지 검증한다.

run.sh가 systemd 컨테이너 안에서 실행한다. 커널의 vhci_hcd에 소켓으로 붙어 실제 USB 장치처럼
열거되므로 udev 규칙, AOA 전환, systemd 기동, Bulk 전송, /bin/login이 모두 진짜로 동작한다.
"""

import codecs
import os
import queue
import socket
import struct
import subprocess
import sys
import threading
import time

VHCI = "/sys/devices/platform/vhci_hcd.0"
HIGH_SPEED = 3
EPIPE, ECONNRESET = 32, 104
PACKET = 512
PACKAGE = "/root/otter-cli.deb"
RUNTIME_MASK = "/run/udev/rules.d/70-otter-cli.rules"


def interface(number, cls, sub, proto, endpoints):
    out = struct.pack("<9B", 9, 4, number, 0, len(endpoints), cls, sub, proto, 0)
    for address, kind, size in endpoints:
        out += struct.pack("<BBBBHB", 7, 5, address, kind, size, 8 if kind == 3 else 0)
    return out


BULK_PAIR = [(0x81, 2, PACKET), (0x02, 2, PACKET)]
# 제조사 전용 인터페이스를 함께 가진 키보드. AOA 요청을 받으면 안 된다.
KEYBOARD = (0x17EF, 0x6099, [interface(0, 3, 1, 1, [(0x81, 3, 8)]), interface(1, 0xFF, 0, 0, [])])
PHONE = (0x04E8, 0x6860, [interface(0, 6, 1, 1, BULK_PAIR + [(0x83, 3, 28)])])
ACCESSORY = (0x18D1, 0x2D01, [interface(0, 0xFF, 0xFF, 0, BULK_PAIR),
                              interface(1, 0xFF, 0x42, 1, [(0x84, 2, PACKET), (0x05, 2, PACKET)])])


# 이 스크립트가 직접 연결한 포트. 같은 커널을 쓰는 호스트의 다른 USB/IP 장치는 건드리지 않는다.
attached_ports = set()


def port_table():
    """USB 2.0 가상 포트의 {번호: (상태, 버스 ID)}."""
    with open(f"{VHCI}/status") as status:
        rows = [line.split() for line in status.readlines()[1:]]
    return {int(row[1]): (row[2], row[-1]) for row in rows if row[0] == "hs"}


def attach(sock):
    for port, (state, _) in port_table().items():
        if state != "004":              # VDEV_ST_NULL: 비어 있음
            continue
        try:
            with open(f"{VHCI}/attach", "w") as file:
                file.write(f"{port} {sock.fileno()} {0x10000 + port} {HIGH_SPEED}")
        except OSError:                 # 그 사이 다른 프로그램이 차지함
            continue
        attached_ports.add(port)
        return port
    raise AssertionError("no free vhci port")


def detach(port):
    attached_ports.remove(port)
    with open(f"{VHCI}/detach", "w") as file:
        file.write(str(port))


class Device:
    """USB/IP 서버 쪽 장치 하나. 비어 있는 vhci 포트에 꽂힌다."""

    def __init__(self, spec):
        self.vendor, self.product, interfaces = spec
        body = b"".join(interfaces)
        self.config = struct.pack("<BBHBBBBB", 9, 2, 9 + len(body), len(interfaces), 1, 0, 0x80, 50) + body
        self.vendor_requests = []
        self.aoa_started = threading.Event()
        self.inbox = queue.Queue()      # 앱의 read() 하나가 돌려주는 (데이터, ZLP로 끝났는지)
        self._partial = b""
        self._lock = threading.Lock()
        self._to_host = []              # 호스트가 가져갈 데이터
        self._waiting = []              # 아직 답하지 않은 Bulk IN 요청
        self.frozen = False             # 참이면 서버가 보낸 데이터를 받지 않는다(멈춘 태블릿)
        self._refused = set()           # 그래서 답하지 않은 Bulk OUT 요청
        kernel, self.sock = socket.socketpair()
        self.port = attach(kernel)
        kernel.close()
        threading.Thread(target=self._serve, daemon=True).start()

    def unplug(self):
        detach(self.port)
        self.sock.close()

    def is_enumerated(self):
        """커널이 이 포트의 장치를 제조사·제품 번호까지 읽었는지."""
        path = f"/sys/bus/usb/devices/{port_table()[self.port][1]}"
        try:
            with open(f"{path}/idVendor") as vendor, open(f"{path}/idProduct") as product:
                ids = int(vendor.read(), 16), int(product.read(), 16)
        except FileNotFoundError:
            return False
        return ids == (self.vendor, self.product)

    def send(self, data):
        with self._lock:
            self._to_host.append(data)
            self._pump()

    def _pump(self):
        while self._to_host and self._waiting:
            seq, length = self._waiting.pop(0)
            data = self._to_host.pop(0)
            if len(data) > length:
                self._to_host.insert(0, data[length:])
            self._reply(seq, 0, data[:length])

    def _reply(self, seq, status, data=b"", actual=None):
        actual = len(data) if actual is None else actual
        self.sock.sendall(struct.pack(">5I5i8x", 3, seq, 0, 0, 0, status, actual, 0, 0, 0) + data)

    def _read(self, length):
        data = b""
        while len(data) < length:
            part = self.sock.recv(length - len(data))
            if not part:
                raise EOFError
            data += part
        return data

    def _serve(self):
        try:
            while True:
                command, seq, _, is_in, ep, a, length = struct.unpack(">5IIi", self._read(28))
                rest = self._read(20)
                if command == 2:        # UNLINK: a는 취소할 요청 번호
                    with self._lock:
                        known = a in self._refused or any(entry[0] == a for entry in self._waiting)
                        self._refused.discard(a)
                        self._waiting = [entry for entry in self._waiting if entry[0] != a]
                        self.sock.sendall(struct.pack(">5Ii24x", 4, seq, 0, 0, 0, -ECONNRESET if known else 0))
                    continue
                data = b"" if is_in else self._read(length)
                with self._lock:
                    self._submit(seq, ep, is_in, length, rest[12:], data)
        except (EOFError, OSError):
            pass

    def _submit(self, seq, ep, is_in, length, setup, data):
        if ep == 0:
            answer = self._control(*struct.unpack("<BBHHH", setup), data)
            if answer is None:
                self._reply(seq, -EPIPE)
            elif is_in:
                self._reply(seq, 0, answer[:length])
            else:
                self._reply(seq, 0, actual=len(data))
        elif is_in:
            if ep == 1:                 # 인터럽트 엔드포인트는 영원히 조용하다
                self._waiting.append((seq, length))
                self._pump()
        elif self.frozen:
            self._refused.add(seq)
        else:
            self._reply(seq, 0, actual=len(data))
            # f_accessory처럼 짧은 패킷(또는 ZLP)이 와야 앱의 read()가 끝난다.
            self._partial += data
            if len(data) % PACKET or not data:
                self.inbox.put((self._partial, not data))
                self._partial = b""

    def _control(self, kind, request, value, index, length, data):
        if kind & 0x60 == 0x40:
            self.vendor_requests.append((request, index, data))
            if self.product == PHONE[1] and request == 51:
                return b"\x02\x00"
            if self.product == PHONE[1] and request in (52, 53):
                if request == 53:
                    self.aoa_started.set()
                return b""
            return None
        if request == 6:
            if value >> 8 == 1:
                return struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x200, 0, 0, 0, 64,
                                   self.vendor, self.product, 0x100, 0, 0, 0, 1)
            return self.config if value >> 8 == 2 else None
        if request == 0:
            return b"\0\0"
        return b"" if request in (9, 10, 11, 1) else None


class App:
    """태블릿 앱: 액세서리 위에서 Otter CLI 프로토콜을 말한다."""

    def __init__(self, device, cols=80, rows=24):
        self.device, self.screen, self.buffer = device, "", b""
        self.decoder = codecs.getincrementaldecoder("utf-8")("replace")
        self.reads = []                 # read()마다 (길이, ZLP로 끝났는지)
        self.send(1, struct.pack("<HHHB", 1, cols, rows, 5) + b"xterm")
        kind, payload = self.packet(time.monotonic() + 20)
        assert kind == 2, kind
        assert payload[2] == 0, f"unexpected READY flags {payload[2]:#x}"
        self.hostname = payload[4:].decode()

    def send(self, kind, payload):
        self.device.send(struct.pack("<IB", len(payload) + 1, kind) + payload)

    def type(self, text):
        self.send(3, text.encode())

    def resize(self, cols, rows):
        self.send(4, struct.pack("<HH", cols, rows))

    def packet(self, deadline):
        def fill(size):
            while len(self.buffer) < size:
                remaining = max(0.0, deadline - time.monotonic())
                data, zlp = self.device.inbox.get(timeout=remaining)
                self.reads.append((len(data), zlp))
                self.buffer += data
        fill(4)
        size = struct.unpack("<I", self.buffer[:4])[0]
        fill(4 + size)
        frame, self.buffer = self.buffer[4:4 + size], self.buffer[4 + size:]
        return frame[0], frame[1:]

    def expect(self, text, timeout=20):
        """`text`가 나올 때까지 읽고 그 앞의 출력을 돌려준다. 다른 패킷이 계속 와도 제한 시간을 지킨다."""
        deadline = time.monotonic() + timeout
        while text not in self.screen:
            try:
                kind, payload = self.packet(deadline)
            except queue.Empty:
                raise AssertionError(f"{text!r} not in {self.screen[-2000:]!r}") from None
            if kind == 3:
                self.screen += self.decoder.decode(payload)
            elif kind == 5:
                self.send(6, payload)
            elif kind == 7:
                raise AssertionError(f"closed with reason {payload[0]}; screen {self.screen!r}")
        before, self.screen = self.screen.split(text, 1)
        return before

    def login(self):
        """로그인 프롬프트가 나온 상태에서 시작한다."""
        self.type("tester\r")
        self.expect("Password: ")
        self.type("tablet-pass\r")
        self.type("PS1='> '; echo logged-''in\r")
        self.expect("logged-in", timeout=30)


def run(*command, codes=(0,)):
    """실행 실패를 빈 결과로 오인하지 않도록 종료 코드를 확인한다."""
    result = subprocess.run(command, capture_output=True, text=True)
    assert result.returncode in codes, f"{command} exited with {result.returncode}: {result.stderr}"
    return result.stdout.strip()


def pgrep(*args):
    return run("pgrep", *args, codes=(0, 1))    # 1: 해당 프로세스 없음


def is_active(unit):
    return run("systemctl", "is-active", unit, codes=(0, 3)) == "active"


def wait(what, condition, timeout=10):
    deadline = time.monotonic() + timeout
    while not (result := condition()):
        assert time.monotonic() < deadline, f"timed out: {what}"
        time.sleep(0.05)
    return result


def consoles():
    return run("systemctl", "list-units", "--all", "--plain", "--no-legend", "otter-cli@*").splitlines()


def dormant():
    return not pgrep("-x", "otter-cli") and not consoles()


def plug_in_tablet():
    """꽂기 → AOA 전환 → 액세서리로 재등장. 두 장치를 모두 돌려준다."""
    phone = Device(PHONE)
    assert phone.aoa_started.wait(10), "udev did not start the AOA switch"
    phone.unplug()
    wait("port release", lambda: port_table()[phone.port][0] == "004")
    return phone, Device(ACCESSORY)


def step(message):
    print(f"ok - {message}", flush=True)


def main():
    assert run("otter-cli", "status").count("installed") == 3
    assert dormant()
    step("installed and dormant: no process, no unit")

    keyboard = Device(KEYBOARD)
    wait("keyboard enumeration", keyboard.is_enumerated)
    run("udevadm", "settle")
    time.sleep(0.5)
    assert keyboard.vendor_requests == [], keyboard.vendor_requests
    step("a Lenovo keyboard with a vendor interface receives no vendor request")

    phone, accessory = plug_in_tablet()
    assert phone.vendor_requests == [
        (51, 0, b""), (52, 0, b"OtterCLI\0"), (52, 1, b"ServerConsole\0"),
        (52, 2, b"Otter CLI Server Console\0"), (52, 3, b"1.0\0"), (52, 4, b"\0"), (52, 5, b"\0"),
        (53, 0, b"")], phone.vendor_requests
    step("udev switches the tablet with the OtterCLI identity")

    app = App(accessory)
    assert app.hostname == socket.gethostname()
    app.expect("login: ")
    app.type("tester\r")
    app.expect("Password: ")
    app.type("wrong\r")
    app.expect("Login incorrect")
    app.expect("login: ")
    app.login()
    app.type("echo user=$(whoami) term=$TERM tty=$(tty) size=$(stty size)\r")
    app.expect("user=tester term=xterm tty=/dev/pts/")
    app.expect("size=24 80")
    app.resize(120, 18)
    app.type("echo resized=$(stty size)\r")
    app.expect("resized=18 120")
    step("systemd starts the console; PAM rejects a wrong password and accepts the right one; resize reaches the shell")

    # 헤더 5바이트를 더해 USB 패킷 크기(512)의 배수가 되는 프레임. 뒤따르는 출력이 없을 때도
    # 바로 도착해야 한다(ZLP). 다음 프레임이 오면 막혀 있던 것도 풀리므로 그 전에 확인한다.
    for size in (506, 507, 508, 1019):
        app.type(f"sleep 0.2; printf '%0{size}d' 0; sleep 2; echo; echo end-''{size}\r")
        app.reads.clear()
        app.expect("0" * size, timeout=1.5)
        frame = size + 5
        assert (frame, frame % PACKET == 0) in app.reads, app.reads
        app.expect(f"end-{size}")
        assert all(length > 0 for length, _ in app.reads), "stray zero-length packet"
    step("a frame that fills whole USB packets is ended by exactly one zero-length packet")

    app.type("seq 1 50000; echo flood-''done\r")
    numbers = [int(line) for line in app.expect("flood-done", timeout=40).split() if line.isdigit()]
    # 되돌아온 명령줄의 `1`과 `50000;` 가운데 숫자로만 된 것은 앞의 하나뿐이다.
    assert numbers == [1, *range(1, 50001)], "bulk output has gaps"
    step("every line of bulk output arrives in order")

    # apt가 실행하는 udevadm trigger가 열려 있는 콘솔을 끊으면 안 된다.
    run("udevadm", "trigger", "--subsystem-match=usb")
    run("udevadm", "settle")
    app.type("echo still-''here\r")
    app.expect("still-here")
    step("udevadm trigger keeps the open console")

    pid = pgrep("-x", "otter-cli")
    rss = [line for line in open(f"/proc/{pid}/status") if line.startswith("VmRSS")][0].split()[1]
    step(f"memory while connected: {rss} kB RSS")

    app.type("exit\r")
    app.expect("login: ")
    step("logging out shows the login prompt again")

    app.login()
    app.type("sleep 4242\r")
    wait("foreground job", lambda: pgrep("-f", "^sleep 4242"))
    accessory.unplug()
    wait("cleanup after unplug", lambda: dormant() and not pgrep("-u", "tester", "-x", "sleep|bash|sh"))
    step("unplugging ends the shell, its job and the service: dormant again")

    _, accessory = plug_in_tablet()
    app = App(accessory)
    app.expect("login: ")
    app.login()
    app.type("yes\r")
    app.expect("y\r\ny\r\n")
    accessory.frozen = True
    time.sleep(1)
    unit = consoles()[0].split()[0]
    started = time.monotonic()
    run("systemctl", "stop", unit)
    assert time.monotonic() - started < 9, "a frozen tablet delayed the shutdown"
    assert "otter-cli: session ended: server is shutting down" in run("journalctl", "-b", "-u", unit)
    assert not pgrep("-u", "tester", "-x", "yes"), "the flooding program is still running"
    accessory.unplug()
    wait("cleanup after unplug", dormant)
    step("stopping the service works while the tablet accepts no data")

    _, accessory = plug_in_tablet()
    app = App(accessory)
    app.expect("login: ")
    app.login()
    run("dpkg", "-i", PACKAGE)
    app.type("echo still-''here\r")
    app.expect("still-here")
    step("upgrading the package keeps the open console")

    run("dpkg", "--remove", "otter-cli")
    # 아직 꽂혀 있는 장치 유닛이 가리키는 이름은 남으므로, 실행 중인 것이 없는지를 본다.
    assert not pgrep("-x", "otter-cli"), "otter-cli outlived its package"
    assert run("systemctl", "list-units", "--state=active,activating,deactivating", "--no-legend",
               "otter-cli@*") == ""
    wait("shell cleanup after removal", lambda: not pgrep("-u", "tester", "-x", "bash|sh"))
    assert not os.path.lexists(RUNTIME_MASK), "prerm left the udev rule masked"
    accessory.unplug()
    wait("cleanup after unplug", dormant)
    phone = Device(PHONE)
    wait("tablet enumeration", phone.is_enumerated)
    run("udevadm", "settle")
    assert phone.vendor_requests == [], phone.vendor_requests
    phone.unplug()
    step("removing the package ends the console and leaves tablets alone")

    run("dpkg", "-i", PACKAGE)
    run("systemctl", "isolate", "--no-block", "rescue.target")
    wait("rescue.target", lambda: is_active("rescue.target"), 30)
    _, accessory = plug_in_tablet()
    app = App(accessory)
    app.expect("login: ")
    app.type("root\r")
    app.expect("Password: ")
    app.type("root-pass\r")
    app.type("echo rescued-''$(whoami)\r")
    app.expect("rescued-root", timeout=30)
    step("the console works in rescue.target")

    app.type("systemctl isolate rescue.target && echo sur''vived-$(systemctl is-active rescue.target)\r")
    app.expect("survived-active")
    step("isolating rescue.target from the console does not cut it off")

    accessory.unplug()
    keyboard.unplug()
    wait("cleanup after unplug", dormant)
    step("dormant at the end")


if __name__ == "__main__":
    assert os.path.isdir(VHCI), "this kernel has no vhci_hcd"
    try:
        main()
    except (AssertionError, OSError, queue.Empty) as error:
        print(f"FAILED - {error or type(error).__name__}")
        print(run("journalctl", "-b", "--no-pager", "-n", "60"))
        sys.exit(1)
    finally:
        for port in list(attached_ports):
            detach(port)
