use std::io::{self, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use otter_proto::{ReadyFlags, Transport};

use crate::marker::{self, DEFAULT_MARKER_DIR, PortMarker};
use crate::os::log;
use crate::pty::CommandSpec;
use crate::session::{self, SessionConfig, SessionEnd};
use crate::shutdown::Shutdown;
use crate::status::{self, Status};
use crate::usb::{self, ProbeOutcome, UsbAddress};

#[cfg(target_os = "macos")]
const LOGIN_PROGRAM: &str = "/usr/bin/login";
#[cfg(not(target_os = "macos"))]
const LOGIN_PROGRAM: &str = "/bin/login";

/// 시간 옵션의 상한(하루).
const MAX_SECS: u64 = 24 * 60 * 60;
const INPUT_STALL_LIMIT: Duration = Duration::from_secs(10);

/// Headless Linux server console on an Android tablet over a USB cable.
#[derive(Debug, Parser)]
#[command(name = "otter-cli", version, about)]
struct Cli {
    #[command(subcommand)]
    command: CliCommand,
}

#[derive(Debug, Subcommand)]
enum CliCommand {
    /// Switch an Android device into accessory mode, then exit (run by udev)
    Probe {
        #[arg(long)]
        bus: u8,
        #[arg(long)]
        dev: u8,
        /// Kernel name of the USB port, e.g. 1-4.2; marked as switched by us
        /// right before the device is told to switch
        #[arg(long, value_parser = parse_port)]
        port: Option<String>,
        /// Directory holding the port markers
        #[arg(long, value_name = "DIR", default_value = DEFAULT_MARKER_DIR, hide = true, requires = "port")]
        marker_dir: PathBuf,
    },
    /// Forget that the device on a USB port was switched by us (run by udev)
    ClearMarker {
        /// Kernel name of the USB port, e.g. 1-4.2
        #[arg(long, value_parser = parse_port)]
        port: String,
        /// Directory holding the port markers
        #[arg(long, value_name = "DIR", default_value = DEFAULT_MARKER_DIR, hide = true)]
        marker_dir: PathBuf,
    },
    /// Serve a login terminal to one tablet (run by systemd)
    Serve(ServeArgs),
    /// Check that the udev rule and systemd unit are installed
    Status,
}

#[derive(Debug, Args)]
struct ServeArgs {
    #[command(flatten)]
    target: Target,

    /// Program to run instead of /bin/login; it runs as this user (root under
    /// systemd) and MUST authenticate by itself; restarted after each logout
    #[arg(long, value_name = "CMD", value_parser = parse_command)]
    login_cmd: Option<Argv>,

    /// Development only: run this command WITHOUT authentication, end when it exits
    #[arg(long, value_name = "CMD", value_parser = parse_command, conflicts_with = "login_cmd")]
    shell: Option<Argv>,

    /// With --tcp, exit after the first connection
    #[arg(long, requires = "tcp", conflicts_with_all = ["bus", "dev", "device"])]
    once: bool,

    /// Seconds to wait for the tablet app to say hello (0 = forever)
    #[arg(long, value_name = "SECS", default_value_t = 120, value_parser = clap::value_parser!(u64).range(..=MAX_SECS))]
    hello_timeout: u64,

    /// Seconds between keep-alive pings
    #[arg(long, value_name = "SECS", default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..=MAX_SECS))]
    ping_interval: u64,

    /// Seconds of silence after which the tablet counts as gone (must exceed the interval)
    #[arg(long, value_name = "SECS", default_value_t = 15, value_parser = clap::value_parser!(u64).range(1..=MAX_SECS))]
    ping_timeout: u64,
}

#[derive(Debug, Args)]
#[group(required = true)]
struct Target {
    /// USB bus number
    #[arg(long, requires = "dev", conflicts_with_all = ["device", "tcp"])]
    bus: Option<u8>,
    /// USB device number
    #[arg(long, requires = "bus", conflicts_with_all = ["device", "tcp"])]
    dev: Option<u8>,
    /// USB bus and device as one value, e.g. 001-005 (systemd instance name)
    #[arg(long, value_name = "BUS-DEV", conflicts_with = "tcp")]
    device: Option<UsbAddress>,
    /// Listen on a loopback TCP address instead of USB (development)
    #[arg(long, value_name = "ADDR", value_parser = parse_loopback)]
    tcp: Option<SocketAddr>,
}

#[derive(Debug, Clone)]
struct Argv(Vec<String>);

fn parse_command(text: &str) -> Result<Argv, String> {
    match shlex::split(text) {
        Some(argv) if !argv.is_empty() => Ok(Argv(argv)),
        Some(_) => Err("command is empty".into()),
        None => Err("unbalanced quotes".into()),
    }
}

fn parse_port(text: &str) -> Result<String, String> {
    marker::validate_port(text).map(String::from)
}

/// TCP에는 암호화도 상대 확인도 없으므로 같은 기기에서만 접속할 수 있게 한다.
fn parse_loopback(text: &str) -> Result<SocketAddr, String> {
    let address: SocketAddr = text.parse().map_err(|error| format!("{error}"))?;
    if address.ip().is_loopback() {
        Ok(address)
    } else {
        Err("only loopback addresses are allowed because TCP mode is not encrypted".into())
    }
}

pub fn run() -> ExitCode {
    let result = match Cli::parse().command {
        CliCommand::Probe {
            bus,
            dev,
            port,
            marker_dir,
        } => {
            let marker = port.map(|port| PortMarker {
                dir: marker_dir,
                port,
            });
            probe(UsbAddress { bus, dev }, marker.as_ref())
        }
        CliCommand::ClearMarker { port, marker_dir } => marker::clear_marker(&marker_dir, &port),
        CliCommand::Serve(args) => serve(args),
        CliCommand::Status => return print_status(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log(format_args!("{error}"));
            ExitCode::FAILURE
        }
    }
}

fn probe(address: UsbAddress, marker: Option<&PortMarker>) -> io::Result<()> {
    match usb::probe(address, marker)? {
        ProbeOutcome::Started { protocol } => {
            log(format_args!(
                "{address}: requested accessory mode (AOA {protocol}); it reappears as 18d1:2d0x"
            ));
        }
        ProbeOutcome::AlreadyAccessory => {
            log(format_args!("{address}: already in accessory mode"));
        }
        ProbeOutcome::Skipped(reason) => log(format_args!("{address}: skipped, {reason}")),
        ProbeOutcome::Unsupported => log(format_args!("{address}: no accessory support")),
        ProbeOutcome::UnexpectedReply(reply) => log(format_args!(
            "{address}: left alone, unknown accessory protocol reply {reply:02x?}"
        )),
    }
    Ok(())
}

fn serve(args: ServeArgs) -> io::Result<()> {
    let config = args.session_config()?;
    let shutdown = Shutdown::on_signals()?;
    let Target {
        bus,
        dev,
        device,
        tcp,
    } = args.target;

    if let Some(address) = tcp {
        return serve_tcp(address, args.once, &config, &shutdown);
    }
    let address = device
        .or_else(|| {
            Some(UsbAddress {
                bus: bus?,
                dev: dev?,
            })
        })
        .expect("clap requires a target");
    let transport = usb::open_accessory(address)?;
    log(format_args!("{address}: accessory connected"));
    report(session::run(transport, &config, &shutdown))
}

fn serve_tcp(
    address: SocketAddr,
    once: bool,
    config: &SessionConfig,
    shutdown: &Shutdown,
) -> io::Result<()> {
    let listener = TcpListener::bind(address)?;
    // 포트 0으로 열었을 때도 실제 주소를 알 수 있도록 표준 출력에 알린다.
    let mut stdout = io::stdout();
    writeln!(stdout, "listening on {}", listener.local_addr()?)?;
    stdout.flush()?;
    loop {
        // 받아들이기 전이나 직후에 상대가 끊은 것은 그 연결만의 일이다.
        let (stream, peer) = match listener.accept() {
            Err(error) if error.kind() == io::ErrorKind::ConnectionAborted => continue,
            accepted => accepted?,
        };
        let transport = match Transport::tcp(stream) {
            Ok(transport) => transport,
            Err(error) => {
                log(format_args!("{peer}: cannot use the connection: {error}"));
                continue;
            }
        };
        log(format_args!("{peer}: connected"));
        let end = session::run(transport, config, shutdown);
        let stop = once || matches!(end, SessionEnd::Shutdown);
        let result = report(end);
        if stop {
            return result;
        }
        if let Err(error) = result {
            log(format_args!("session failed: {error}"));
        }
    }
}

/// 연결이 끝나는 것은 정상 동작이므로 내부 오류만 실패로 돌려준다.
fn report(end: SessionEnd) -> io::Result<()> {
    match end {
        SessionEnd::Failed(error) => Err(error),
        end => {
            log(format_args!("session ended: {end}"));
            Ok(())
        }
    }
}

impl ServeArgs {
    fn session_config(&self) -> io::Result<SessionConfig> {
        if self.ping_timeout <= self.ping_interval {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "--ping-timeout must be longer than --ping-interval",
            ));
        }
        let (argv, flags) = match (&self.shell, &self.login_cmd) {
            (Some(Argv(shell)), _) => {
                log(format_args!(
                    "warning: --shell gives access without authentication"
                ));
                (shell.clone(), ReadyFlags::UNAUTHENTICATED_SHELL)
            }
            (None, Some(Argv(login))) => {
                log(format_args!(
                    "warning: trusting --login-cmd {:?} to authenticate users",
                    login[0]
                ));
                (login.clone(), ReadyFlags::CUSTOM_LOGIN)
            }
            (None, None) => (vec![LOGIN_PROGRAM.into()], ReadyFlags::default()),
        };
        let is_login = self.shell.is_none();
        let hostname = nix::unistd::gethostname()?.to_string_lossy().into_owned();
        Ok(SessionConfig {
            command: CommandSpec {
                argv,
                clean_env: is_login,
            },
            respawn: is_login,
            flags,
            hostname: truncated(hostname, 255),
            hello_timeout: (self.hello_timeout > 0)
                .then(|| Duration::from_secs(self.hello_timeout)),
            ping_interval: Duration::from_secs(self.ping_interval),
            ping_timeout: Duration::from_secs(self.ping_timeout),
            input_stall_limit: INPUT_STALL_LIMIT,
        })
    }
}

fn truncated(mut text: String, max_bytes: usize) -> String {
    text.truncate(text.floor_char_boundary(max_bytes));
    text
}

fn print_status() -> ExitCode {
    let status = Status::inspect(Path::new("/"));
    let consoles = match status::active_consoles() {
        None => "unknown (systemd is not available)".into(),
        Some(units) if units.is_empty() => "none (dormant)".into(),
        Some(units) => units.join(", "),
    };
    // 읽는 쪽이 먼저 닫았어도(`status | head -1`) 결과는 종료 코드로 알린다.
    let _ = writeln!(io::stdout(), "{status}consoles:      {consoles}");
    if status.is_ready() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &str) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(["otter-cli"].into_iter().chain(args.split(' ')))
    }

    fn serve_args(args: &str) -> ServeArgs {
        match parse(args).unwrap().command {
            CliCommand::Serve(args) => args,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn zero_padded_kernel_numbers_are_decimal() {
        assert!(matches!(
            parse("probe --bus 001 --dev 010").unwrap().command,
            CliCommand::Probe {
                bus: 1,
                dev: 10,
                port: None,
                ..
            }
        ));
        assert_eq!(
            serve_args("serve --device 001-010").target.device,
            Some(UsbAddress { bus: 1, dev: 10 })
        );
    }

    #[test]
    fn port_markers_parse() {
        for (dir_option, expected_dir) in [
            ("", DEFAULT_MARKER_DIR),
            (" --marker-dir /tmp/markers", "/tmp/markers"),
        ] {
            let args = format!("probe --bus 1 --dev 5 --port 1-4.2{dir_option}");
            match parse(&args).unwrap().command {
                CliCommand::Probe {
                    bus: 1,
                    dev: 5,
                    port,
                    marker_dir,
                } => {
                    assert_eq!(port.as_deref(), Some("1-4.2"));
                    assert_eq!(marker_dir, Path::new(expected_dir));
                }
                other => panic!("{other:?}"),
            }
            let args = format!("clear-marker --port 1-4.2{dir_option}");
            match parse(&args).unwrap().command {
                CliCommand::ClearMarker { port, marker_dir } => {
                    assert_eq!(port, "1-4.2");
                    assert_eq!(marker_dir, Path::new(expected_dir));
                }
                other => panic!("{other:?}"),
            }
        }
        for bad in [
            "probe --bus 1 --dev 5 --port ../x",
            "probe --bus 1 --dev 5 --port ",
            "probe --bus 1 --dev 5 --marker-dir /tmp",
            "clear-marker",
            "clear-marker --port 1-4/foo",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn serve_needs_exactly_one_target() {
        for good in [
            "serve --bus 1 --dev 2",
            "serve --device 001-002",
            "serve --tcp 127.0.0.1:0 --once",
            "serve --tcp [::1]:0",
        ] {
            assert!(parse(good).is_ok(), "{good}");
        }
        for bad in [
            "serve",
            "serve --bus 1",
            "serve --bus 1 --dev 2 --tcp 127.0.0.1:0",
            "serve --device 001-002 --tcp 127.0.0.1:0",
            "serve --bus 1 --dev 2 --once",
            "serve --tcp 0.0.0.0:27184",
            "serve --tcp 127.0.0.1:0 --shell sh --login-cmd login",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn login_is_the_default_and_shell_is_flagged_unauthenticated() {
        let login = serve_args("serve --device 1-2").session_config().unwrap();
        assert_eq!(login.command.argv, [LOGIN_PROGRAM]);
        assert!(login.command.clean_env && login.respawn);
        assert_eq!(login.flags, ReadyFlags::default());

        let custom = serve_args("serve --device 1-2 --login-cmd agetty")
            .session_config()
            .unwrap();
        assert!(custom.command.clean_env && custom.respawn);
        assert_eq!(custom.flags, ReadyFlags::CUSTOM_LOGIN);

        let shell = serve_args("serve --device 1-2 --shell sh")
            .session_config()
            .unwrap();
        assert!(!shell.respawn);
        assert!(shell.flags.contains(ReadyFlags::UNAUTHENTICATED_SHELL));
    }

    #[test]
    fn timeouts_are_bounded() {
        for option in ["hello-timeout", "ping-interval", "ping-timeout"] {
            for bad in ["86401", "18446744073709551615", "-1"] {
                let args = format!("serve --device 1-2 --{option} {bad}");
                assert!(parse(&args).is_err(), "{args}");
            }
        }
        assert!(parse("serve --device 1-2 --ping-interval 0").is_err());
        let limits = "--hello-timeout 0 --ping-interval 86399 --ping-timeout 86400";
        let config = serve_args(&format!("serve --device 1-2 {limits}"))
            .session_config()
            .unwrap();
        assert_eq!(config.hello_timeout, None);
        let backwards = serve_args("serve --device 1-2 --ping-interval 15");
        assert!(backwards.session_config().is_err());
    }

    #[test]
    fn commands_split_like_a_shell() {
        assert_eq!(
            parse_command("agetty --noclear '-' \"xterm 256\"")
                .unwrap()
                .0,
            ["agetty", "--noclear", "-", "xterm 256"]
        );
        assert!(parse_command("  ").is_err());
        assert!(parse_command("sh -c 'x").is_err());
    }
}
