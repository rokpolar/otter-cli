//! udev 규칙과 systemd 유닛의 설치 상태 점검.
//!
//! 파일이 제자리에 있고 쓸 수 있는지까지만 본다. 규칙의 내용이나 태블릿 연결은 확인하지 않는다.

use std::fmt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const BINARY: &str = "usr/bin/otter-cli";
const UDEV_RULE: &str = "70-otter-cli.rules";
const SYSTEMD_UNIT: &str = "otter-cli@.service";

/// 우선순위가 높은 순서. 앞의 파일이 뒤의 파일을 가린다.
const UDEV_DIRS: [&str; 5] = [
    "etc/udev/rules.d",
    "run/udev/rules.d",
    "usr/local/lib/udev/rules.d",
    "usr/lib/udev/rules.d",
    "lib/udev/rules.d",
];
const SYSTEMD_DIRS: [&str; 5] = [
    "etc/systemd/system",
    "run/systemd/system",
    "usr/local/lib/systemd/system",
    "usr/lib/systemd/system",
    "lib/systemd/system",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    Installed(PathBuf),
    /// `/dev/null` 링크나 빈 파일로 비활성화됨.
    Masked(PathBuf),
    /// 있지만 쓸 수 없음(일반 파일이 아니거나 권한이 모자람).
    Unusable(PathBuf, &'static str),
    Missing,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Status {
    pub binary: FileState,
    pub udev_rule: FileState,
    pub systemd_unit: FileState,
}

impl Status {
    /// `root`는 보통 `/`이고, 테스트에서는 임시 디렉터리이다.
    pub fn inspect(root: &Path) -> Self {
        Self {
            binary: find([root.join(BINARY)], 0o111, "not executable"),
            udev_rule: find(
                UDEV_DIRS.map(|dir| root.join(dir).join(UDEV_RULE)),
                0o444,
                "not readable",
            ),
            systemd_unit: find(
                SYSTEMD_DIRS.map(|dir| root.join(dir).join(SYSTEMD_UNIT)),
                0o444,
                "not readable",
            ),
        }
    }

    pub fn is_ready(&self) -> bool {
        [&self.binary, &self.udev_rule, &self.systemd_unit]
            .iter()
            .all(|state| matches!(state, FileState::Installed(_)))
    }
}

/// `mode`의 권한 비트가 하나도 없으면 `complaint`로 알린다.
fn find(
    candidates: impl IntoIterator<Item = PathBuf>,
    mode: u32,
    complaint: &'static str,
) -> FileState {
    for path in candidates {
        if path
            .read_link()
            .is_ok_and(|to| to == Path::new("/dev/null"))
        {
            return FileState::Masked(path);
        }
        match path.metadata() {
            Ok(metadata) if !metadata.is_file() => {
                return FileState::Unusable(path, "not a regular file");
            }
            Ok(metadata) if metadata.len() == 0 => return FileState::Masked(path),
            Ok(metadata) if metadata.permissions().mode() & mode == 0 => {
                return FileState::Unusable(path, complaint);
            }
            Ok(_) => return FileState::Installed(path),
            Err(_) => {}
        }
    }
    FileState::Missing
}

impl fmt::Display for FileState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Installed(path) => write!(f, "installed  {}", path.display()),
            Self::Masked(path) => write!(f, "DISABLED   {}", path.display()),
            Self::Unusable(path, complaint) => {
                write!(f, "UNUSABLE   {} ({complaint})", path.display())
            }
            Self::Missing => f.write_str("MISSING"),
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "binary:        {}", self.binary)?;
        writeln!(f, "udev rule:     {}", self.udev_rule)?;
        writeln!(f, "systemd unit:  {}", self.systemd_unit)
    }
}

/// 지금 연결된 콘솔 유닛. systemd에 물어볼 수 없으면 `None`.
pub fn active_consoles() -> Option<Vec<String>> {
    let output = Command::new("systemctl")
        .args([
            "list-units",
            "--plain",
            "--no-legend",
            "--state=activating,active,deactivating",
            "otter-cli@*.service",
        ])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8_lossy(&output.stdout);
    Some(
        text.lines()
            .filter_map(|line| line.split_whitespace().next())
            .map(String::from)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    struct Root(PathBuf);

    impl Root {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("otter-cli-status-{name}-{}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self, relative: &str) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            path
        }

        fn write(&self, relative: &str) {
            fs::write(self.path(relative), "x").unwrap();
        }

        fn chmod(&self, relative: &str, mode: u32) {
            fs::set_permissions(self.path(relative), fs::Permissions::from_mode(mode)).unwrap();
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reports_missing_then_installed() {
        let root = Root::new("install");
        let status = Status::inspect(&root.0);
        assert_eq!(status.udev_rule, FileState::Missing);
        assert!(!status.is_ready());

        root.write("usr/bin/otter-cli");
        root.chmod("usr/bin/otter-cli", 0o755);
        root.write("usr/lib/udev/rules.d/70-otter-cli.rules");
        root.write("lib/systemd/system/otter-cli@.service");
        assert!(Status::inspect(&root.0).is_ready());
    }

    #[test]
    fn installed_but_unusable_files_are_not_ready() {
        let root = Root::new("unusable");
        root.write("usr/bin/otter-cli");
        root.chmod("usr/bin/otter-cli", 0o644);
        root.path("etc/systemd/system/otter-cli@.service/child");
        let status = Status::inspect(&root.0);
        assert!(matches!(
            status.binary,
            FileState::Unusable(_, "not executable")
        ));
        assert!(matches!(
            status.systemd_unit,
            FileState::Unusable(_, "not a regular file")
        ));
        assert!(!status.is_ready());
        assert!(status.to_string().contains("(not executable)"));
    }

    #[test]
    fn admin_override_in_etc_wins() {
        let root = Root::new("mask");
        root.write("usr/lib/udev/rules.d/70-otter-cli.rules");
        let mask = root.path("etc/udev/rules.d/70-otter-cli.rules");
        symlink("/dev/null", &mask).unwrap();
        assert_eq!(Status::inspect(&root.0).udev_rule, FileState::Masked(mask));
    }
}
