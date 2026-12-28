# otter-cli

헤드리스 리눅스 서버에 미리 설치해 두는 초경량 USB 콘솔입니다. 네트워크가 끊겨 SSH로 들어갈 수 없을 때, 안드로이드 태블릿을 USB 케이블로 꽂으면 로그인 화면이 뜹니다.

- **평소에는 아무것도 실행되지 않습니다.** 프로세스 0개, 메모리 0 MB, 열린 포트 0개.
- **꽂으면 바로 로그인 화면이 뜹니다.** 서버의 `/bin/login`(PAM)을 그대로 사용합니다.
- **뽑으면 다시 0개로 돌아갑니다.** 로그인 셸을 정리하고 `otter-cli`도 끝납니다. 접속 기록은 저널과 PAM 로그에 남고, `nohup`이나 `tmux`로 떼어 낸 작업은 SSH처럼 계속 실행됩니다([정리 범위](docs/DESIGN.md#프로세스-정리-범위)).
- **`rescue.target`에서도 동작합니다.** 네트워크가 필요 없습니다. 단, 복구 모드에서는 보통 root만 로그인할 수 있으므로 root 비밀번호가 있어야 합니다([조건](docs/DESIGN.md#rescuetarget)).

> **현재 상태:** 서버와 안드로이드 앱이 모두 구현되어 있고, Ubuntu 26.04 서버(x86_64)와 Lenovo Yoga Tab(TB710FU, 안드로이드 16)을 USB로 연결해 로그인부터 케이블 분리와 재연결까지 확인했습니다. 삼성 태블릿과 삼성 키보드는 [아직 확인하지 못했습니다](docs/DESIGN.md#실제-기기에서-확인한-것).

## 서버에 설치

[릴리스](https://github.com/rokpolar/otter-cli/releases/latest)에서 서버에 맞는 `.deb`(x86_64는 `amd64`, ARM은 `arm64`)를 받아 설치합니다.

```sh
sudo apt install ./otter-cli_0.1.0_amd64.deb
otter-cli status
```

```text
binary:        installed  /usr/bin/otter-cli
udev rule:     installed  /usr/lib/udev/rules.d/70-otter-cli.rules
systemd unit:  installed  /usr/lib/systemd/system/otter-cli@.service
consoles:      none (dormant)
```

제거는 SSH처럼 다른 경로로 접속해서 하세요(`sudo apt remove otter-cli`). 제거하면 열려 있는 태블릿 콘솔이 끊깁니다. 업그레이드는 콘솔을 끊지 않으며 다음에 꽂을 때부터 새 버전을 씁니다.

패키지를 직접 만들려면 Rust와 `dpkg-deb`가 필요합니다(macOS: `brew install dpkg`).

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
packaging/deb/build-deb.sh            # dist/에 amd64, arm64 패키지 생성
```

## 태블릿에 앱 설치

안드로이드 10(API 29) 이상이 필요합니다. 기존 Otter 앱과 함께 설치할 수 있고 서로의 연결을 가로채지 않습니다. [릴리스](https://github.com/rokpolar/otter-cli/releases/latest)의 APK를 태블릿에서 열어 설치하고, 출처를 알 수 없는 앱을 설치할지 물으면 허용합니다.

설치한 뒤 케이블을 꽂으면 안드로이드가 앱을 열지 묻습니다. "항상 열기"를 선택하면 다음부터는 바로 로그인 화면이 뜹니다.

직접 빌드하려면 다음과 같이 합니다.

```sh
android/build-native.sh                       # Rust 코어를 ABI 3종의 .so로 빌드
cd android && ./gradlew :app:assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

릴리스 APK를 서명해 빌드하려면 `android/keystore.properties`(git 무시 대상)에 `storeFile`, `storePassword`, `keyAlias`, `keyPassword`를 적거나 같은 값의 환경 변수(`OTTER_KEYSTORE_FILE`, `OTTER_KEYSTORE_PASSWORD`, `OTTER_KEY_ALIAS`, `OTTER_KEY_PASSWORD`)를 넘긴 뒤 `./gradlew :app:assembleRelease`를 실행합니다. 결과는 `android/app/build/outputs/apk/release/app-release.apk`에 생성됩니다.

처음 빌드한다면 도구를 준비합니다.

```sh
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
cargo install cargo-ndk --locked
sdkmanager "platforms;android-36" "build-tools;36.0.0" "platform-tools" "ndk;28.2.13676358"
export ANDROID_HOME=<SDK 위치>                 # 또는 android/local.properties에 sdk.dir
export JAVA_HOME=<JDK 17 이상>                 # Android Studio에 든 JDK도 가능
```

### 화면과 키

| 동작 | 방법 |
| --- | --- |
| 글자 크기 | 두 손가락으로 벌리기, 위쪽의 `A-` `A+` |
| 지난 출력 보기 | 위아래로 밀기. 입력하면 최신 화면으로 돌아옴 |
| 키보드 열기 | 화면을 누르거나 `⌨` |
| `CTRL`, `ALT` | 한 번 누르면 다음 키에만, 두 번 누르면 잠금, 세 번째에 풀림 |
| 붙여넣기 | 위쪽의 `붙여넣기` 또는 물리 키보드의 `Ctrl+Shift+V`. 줄바꿈이 있으면 먼저 확인 |

다른 앱을 쓰더라도 앱 화면을 벗어난 지 15분까지는 연결을 유지하고, 그 뒤에는 끝냅니다. 그동안에는 로그인된 셸이 열려 있다는 알림이 떠 있고, 알림의 `연결 종료`로 바로 끝낼 수 있습니다. 처음 연결할 때 나오는 알림 권한을 거절해도 연결은 똑같이 유지됩니다.

## 명령

| 명령 | 역할 | 실행 주체 |
| --- | --- | --- |
| `otter-cli probe --bus 1 --dev 5 --port 1-4` | 안드로이드 장치에 액세서리 모드 전환을 요청하고 끝냄. `--port`를 주면 직접 전환한 포트라는 표시를 남기며, 표시가 있어야 콘솔이 뜸 | udev |
| `otter-cli clear-marker --port 1-4` | 그 포트 표시를 지움 | udev |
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

TCP 모드는 암호화하지 않으므로 루프백 주소만 허용합니다. 앱에서는 첫 화면의 `TCP로 접속 (개발용)`을 눌러 접속합니다. 에뮬레이터는 기본값인 `10.0.2.2:27184`를 그대로 쓰고, 실제 태블릿은 `adb reverse tcp:27184 tcp:27184`를 실행한 뒤 `127.0.0.1:27184`로 접속합니다. 맥에서 기존 Otter 앱이 켜져 있으면 같은 포트를 쓰므로, `otter-cli serve`가 꺼진 동안에는 Otter에 접속되어 "응답을 해석하지 못했습니다"라고 나옵니다. `--shell`로 띄운 동안에는 같은 컴퓨터의 다른 사용자도 인증 없이 접속할 수 있으니 공용 컴퓨터에서는 쓰지 마세요.

## 문제 해결

| 증상 | 확인할 것 |
| --- | --- |
| 꽂아도 반응이 없음 | `lsusb`로 장치의 `bus`/`dev`를 찾아 `sudo otter-cli probe --bus <n> --dev <n>`을 실행하면 이유가 나옵니다. `--port` 없이 전환된 태블릿에는 콘솔이 뜨지 않으므로 확인한 뒤 다시 꽂습니다. udev가 실행한 `probe`의 메시지는 저널에 기본으로 남지 않습니다. |
| 다른 AOA 프로그램과 함께 쓸 때 | `otter-cli`는 직접 전환한 태블릿만 엽니다. 앞선 udev 규칙이 `OTTER_AOA_OWNER`를 다른 프로그램으로 정한 기기는 전환하지 않습니다. [설계 문서](docs/DESIGN.md#다른-aoa-프로그램과의-공존) 참고 |
| 태블릿 제조사가 목록에 없음 | [`70-otter-cli.rules`](packaging/udev/70-otter-cli.rules)를 `/etc/udev/rules.d/`에 복사해 제조사 ID를 추가하고 `sudo udevadm control --reload` |
| 연결이 끊긴 뒤 다시 뜨지 않음 | 케이블을 뽑았다가 다시 꽂습니다. 앱도 꽂을 때마다 한 번만 자동으로 연결합니다. |
| 다른 앱을 쓰다 돌아오니 끊겨 있음 | 앱 화면을 벗어난 지 15분이 지나면 연결을 끝냅니다. 케이블을 다시 꽂습니다. 이어서 할 작업은 `tmux` 안에서 실행하세요. |
| 한글 뒤의 공백이 첫 백스페이스에 지워지지 않음 | Gboard 한글 자판의 동작입니다. 앱에 키가 전달되지 않으므로 한 번 더 누릅니다. |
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

안드로이드 앱의 단위 테스트입니다. `-PhostJniDir`를 주면 개발 컴퓨터용으로 빌드한 Rust 라이브러리를 JVM에서 실제로 불러 JNI 경계까지 확인하고, 빼면 그 테스트만 건너뜁니다.

```sh
cargo build -p otter-client-jni
cd android && ./gradlew :app:testDebugUnitTest -PhostJniDir=../target/debug
```

`tests/virtual-tablet/run.sh`는 커널의 USB/IP로 만든 가상 태블릿을 systemd 컨테이너에 꽂아 udev, AOA 전환, 로그인, 케이블 분리, 패키지 업그레이드와 제거, `rescue.target`까지 확인합니다. 실행하는 컴퓨터와 같은 아키텍처의 패키지를 넘겨야 합니다. 특권 컨테이너가 커널을 공유하므로 운영 서버가 아닌 개발용 컴퓨터에서 실행하세요.

| 경로 | 내용 |
| --- | --- |
| `crates/otter-proto` | 와이어 프로토콜 |
| `crates/otter-server` | 서버 바이너리 `otter-cli` |
| `crates/otter-client-core` | 태블릿 앱이 쓰는 세션·터미널·키 입력 코어 |
| `crates/otter-client-jni` | 코어를 안드로이드에 잇는 JNI 계층 |
| `android/` | 안드로이드 앱과 네이티브 빌드 스크립트 |
| `packaging/` | udev 규칙, systemd 유닛, `.deb`, 라이선스 고지 |

설계 배경은 [docs/DESIGN.md](docs/DESIGN.md), 바이트 규격은 [docs/PROTOCOL.md](docs/PROTOCOL.md)에 있습니다.

## 라이선스

[MIT](LICENSE). 배포 파일에 든 라이브러리의 고지는 앱 첫 화면의 `오픈소스 라이선스`와 서버의 `/usr/share/doc/otter-cli/copyright`에 있습니다. 의존성이나 Rust 버전을 바꾸면 `packaging/licenses/generate.py`로 다시 만듭니다.
