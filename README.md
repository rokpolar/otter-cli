# otter-cli

헤드리스 리눅스 서버에 미리 설치해 두는 초경량 USB 콘솔입니다. 네트워크가 끊겨 SSH로 들어갈 수 없을 때, 안드로이드 태블릿을 USB 케이블로 꽂으면 로그인 화면이 뜹니다.

- **평소에는 아무것도 실행되지 않습니다.** 프로세스 0개, 메모리 0 MB, 열린 포트 0개.
- **꽂으면 바로 로그인 화면이 뜹니다.** 서버의 `/bin/login`(PAM)을 그대로 사용합니다.
- **뽑으면 다시 0개로 돌아갑니다.** 로그인 셸을 정리하고 `otter-cli`도 끝납니다. 접속 기록은 저널과 PAM 로그에 남고, `nohup`이나 `tmux`로 떼어 낸 작업은 SSH처럼 계속 실행됩니다([정리 범위](docs/DESIGN.md#프로세스-정리-범위)).
- **`rescue.target`에서도 동작합니다.** 네트워크가 필요 없습니다. 단, 복구 모드에서는 보통 root만 로그인할 수 있으므로 root 비밀번호가 있어야 합니다([조건](docs/DESIGN.md#rescuetarget)).

> **현재 상태:** 서버와 태블릿용 Rust 코어까지 구현되어 있습니다. 태블릿에 설치할 안드로이드 앱은 다음 단계이며, 그 전에는 [TCP 모드](#태블릿-없이-실행해-보기)로 확인할 수 있습니다.

## 서버에 설치

```sh
packaging/deb/build-deb.sh            # dist/에 amd64, arm64 패키지 생성
sudo apt install ./dist/otter-cli_0.1.0_amd64.deb
otter-cli status
```

```text
binary:        installed  /usr/bin/otter-cli
udev rule:     installed  /usr/lib/udev/rules.d/70-otter-cli.rules
systemd unit:  installed  /usr/lib/systemd/system/otter-cli@.service
consoles:      none (dormant)
```

제거는 SSH처럼 다른 경로로 접속해서 하세요(`sudo apt remove otter-cli`). 제거하면 열려 있는 태블릿 콘솔이 끊깁니다. 업그레이드는 콘솔을 끊지 않으며 다음에 꽂을 때부터 새 버전을 씁니다.

패키지를 만들려면 Rust와 `dpkg-deb`가 필요합니다(macOS: `brew install dpkg`). musl 타깃이 없으면 추가합니다.

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
```

## 명령

| 명령 | 역할 | 실행 주체 |
| --- | --- | --- |
| `otter-cli probe --bus 1 --dev 5` | 안드로이드 장치에 액세서리 모드 전환을 요청하고 끝냄 | udev |
| `otter-cli serve --device 001-005` | 전환된 태블릿에 로그인 화면을 띄움 (`--bus 1 --dev 5`도 가능) | systemd |
| `otter-cli serve --tcp 127.0.0.1:27184` | USB 대신 TCP로 대기 | 개발자 |
| `otter-cli status` | 설치된 파일 점검. 없거나, 비활성화되었거나, 권한이 잘못되었으면 종료 코드 1. 태블릿과의 연결은 확인하지 않음 | 관리자 |

`serve`의 주요 옵션:

| 옵션 | 기본값 | 설명 |
| --- | --- | --- |
| `--login-cmd <CMD>` | `/bin/login` | 다른 로그인 프로그램 사용. 로그아웃하면 다시 실행. **root로 실행되므로 그 프로그램이 직접 인증해야 함** |
| `--shell <CMD>` | 없음 | **개발 전용.** 인증 없이 바로 실행하고, 끝나면 연결도 종료 |
| `--once` | 꺼짐 | `--tcp`에서 연결 하나만 처리 |
| `--hello-timeout <초>` | 120 | 태블릿 앱의 응답을 기다리는 시간. 0이면 무제한 |
| `--ping-interval <초>` | 5 | 생존 확인 간격 |
| `--ping-timeout <초>` | 15 | 이 시간 동안 조용하면 끊긴 것으로 판단. 확인 간격마다 검사하며 간격보다 길어야 함 |

시간 옵션은 하루(86400초)까지 받습니다. 셸이 입력을 읽지 않는 동안의 예외는 [프로토콜 문서](docs/PROTOCOL.md#생존-확인)에 있습니다.

## 태블릿 없이 실행해 보기

```sh
cargo run -p otter-server -- serve --tcp 127.0.0.1:27184 --shell /bin/sh
cargo run -p otter-client-core --example console    # 다른 터미널에서
```

TCP 모드는 암호화하지 않으므로 루프백 주소만 허용합니다. 안드로이드 에뮬레이터에서는 `10.0.2.2:27184`로 접속합니다. `--shell`로 띄운 동안에는 같은 컴퓨터의 다른 사용자도 인증 없이 접속할 수 있으니 공용 컴퓨터에서는 쓰지 마세요.

## 문제 해결

| 증상 | 확인할 것 |
| --- | --- |
| 꽂아도 반응이 없음 | `lsusb`로 장치의 `bus`/`dev`를 찾아 `sudo otter-cli probe --bus <n> --dev <n>`을 실행하면 이유가 나옵니다. udev가 실행한 `probe`의 메시지는 저널에 기본으로 남지 않습니다. |
| 태블릿 제조사가 목록에 없음 | [`70-otter-cli.rules`](packaging/udev/70-otter-cli.rules)를 `/etc/udev/rules.d/`에 복사해 제조사 ID를 추가하고 `sudo udevadm control --reload` |
| 연결이 끊긴 뒤 다시 뜨지 않음 | 케이블을 뽑았다가 다시 꽂습니다. |
| `probe`가 안드로이드 기기를 `skipped`라고 함 | 가상 CD 같은 저장장치를 함께 노출하면 주변기기로 보고 건너뜁니다. 기기의 USB 모드를 "파일 전송"이나 "충전"으로 바꿔 봅니다. |
| 연결 기록 보기 | `journalctl -t otter-cli` |
| 잠시 끄기 | `sudo ln -s /dev/null /etc/udev/rules.d/70-otter-cli.rules && sudo udevadm control --reload` |

## 개발

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
tests/virtual-tablet/run.sh dist/otter-cli_0.1.0_arm64.deb   # Docker 필요
```

마지막 명령은 커널의 USB/IP로 만든 가상 태블릿을 systemd 컨테이너에 꽂아 udev, AOA 전환, 로그인, 케이블 분리, 패키지 업그레이드와 제거, `rescue.target`까지 확인합니다. 실행하는 컴퓨터와 같은 아키텍처의 패키지를 넘겨야 합니다. 특권 컨테이너가 커널을 공유하므로 운영 서버가 아닌 개발용 컴퓨터에서 실행하세요.

| 경로 | 내용 |
| --- | --- |
| `crates/otter-proto` | 와이어 프로토콜 |
| `crates/otter-server` | 서버 바이너리 `otter-cli` |
| `crates/otter-client-core` | 태블릿 앱이 쓸 세션·터미널·키 입력 코어 |
| `packaging/` | udev 규칙, systemd 유닛, `.deb` |

설계 배경은 [docs/DESIGN.md](docs/DESIGN.md), 바이트 규격은 [docs/PROTOCOL.md](docs/PROTOCOL.md)에 있습니다.
