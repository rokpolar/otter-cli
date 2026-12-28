//! "이 포트의 장치는 우리가 전환했다"는 표시 파일.
//!
//! 액세서리 모드의 USB ID는 어느 프로그램이 전환했든 같다. `probe`가 `START` 직전에 포트 이름의
//! 파일을 남기고, udev 규칙은 그 파일이 있는 포트에서만 콘솔을 시작한다.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const DEFAULT_MARKER_DIR: &str = "/run/otter-cli/switched";

const MAX_PORT_LEN: usize = 64;

/// 표시 파일 하나의 위치.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortMarker {
    pub dir: PathBuf,
    pub port: String,
}

impl PortMarker {
    pub fn write(&self) -> io::Result<()> {
        write_marker(&self.dir, &self.port)
    }

    pub fn clear(&self) -> io::Result<()> {
        clear_marker(&self.dir, &self.port)
    }
}

/// udev의 `%k`(예: `1-4.2`)만 통과시킨다. 그대로 파일 이름이 되므로 경로를 벗어날 수 없어야 한다.
pub fn validate_port(port: &str) -> Result<&str, String> {
    let is_allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte);
    if port.is_empty()
        || port.len() > MAX_PORT_LEN
        || port == "."
        || port.contains("..")
        || !port.bytes().all(is_allowed)
    {
        return Err(format!(
            "expected a USB port name such as 1-4.2, got {port:?}"
        ));
    }
    Ok(port)
}

/// 표시 파일을 만든다. 이미 있으면 새 파일로 바꾼다.
///
/// 임시 파일을 `O_EXCL`로 만들어 `rename`하므로, 그 자리에 심볼릭 링크가 있어도 따라가지 않고
/// 링크 자체를 바꾼다.
pub fn write_marker(dir: &Path, port: &str) -> io::Result<()> {
    let marker = marker_path(dir, port)?;
    DirBuilder::new().recursive(true).mode(0o755).create(dir)?;
    // `~`는 포트 이름에 쓸 수 없는 문자라 다른 표시 파일과 겹치지 않는다.
    let temporary = dir.join(format!("{port}~{}", std::process::id()));
    remove_if_exists(&temporary)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&temporary)?;
    fs::rename(&temporary, &marker).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

/// 표시 파일을 지운다. 없으면 이미 지워진 것으로 본다.
pub fn clear_marker(dir: &Path, port: &str) -> io::Result<()> {
    remove_if_exists(&marker_path(dir, port)?)
}

fn marker_path(dir: &Path, port: &str) -> io::Result<PathBuf> {
    validate_port(port)
        .map(|port| dir.join(port))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Root(PathBuf);

    impl Root {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("otter-cli-marker-{name}-{}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn only_kernel_port_names_are_valid() {
        let longest = "1".repeat(64);
        for good in ["1-4", "1-4.2", "2-1.3.1", &longest] {
            assert_eq!(validate_port(good), Ok(good));
        }
        let too_long = "1".repeat(65);
        for bad in [
            "", ".", "..", "../x", "1-4..2", "1-4/foo", "/1-4", "1-4\\x", "1-4\0", "1-4\n", " ",
            "1 4", "1-4~1", "포트", &too_long,
        ] {
            assert!(validate_port(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn markers_are_written_rewritten_and_cleared() {
        let root = Root::new("cycle");
        let dir = root.0.join("run/switched");
        clear_marker(&dir, "1-4.2").unwrap();

        for _ in 0..2 {
            write_marker(&dir, "1-4.2").unwrap();
            assert_eq!(names(&dir), ["1-4.2"]);
        }
        for path in [dir.clone(), dir.join("1-4.2")] {
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o022, 0, "{path:?} is writable by others");
        }

        write_marker(&dir, "1-4").unwrap();
        for _ in 0..2 {
            clear_marker(&dir, "1-4.2").unwrap();
            assert_eq!(names(&dir), ["1-4"]);
        }
    }

    #[test]
    fn symlinks_are_replaced_not_followed() {
        let root = Root::new("symlink");
        let dir = root.0.join("switched");
        let victim = root.0.join("victim");
        fs::create_dir(&dir).unwrap();
        fs::write(&victim, "keep").unwrap();

        symlink(&victim, dir.join("1-4")).unwrap();
        write_marker(&dir, "1-4").unwrap();
        assert!(fs::symlink_metadata(dir.join("1-4")).unwrap().is_file());

        symlink(&victim, dir.join("1-5")).unwrap();
        clear_marker(&dir, "1-5").unwrap();
        assert_eq!(names(&dir), ["1-4"]);
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
    }

    #[test]
    fn invalid_ports_touch_nothing() {
        let root = Root::new("invalid");
        let dir = root.0.join("switched");
        fs::write(root.0.join("x"), "keep").unwrap();
        for result in [write_marker(&dir, "../x"), clear_marker(&dir, "../x")] {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        assert_eq!(names(&root.0), ["x"]);
    }

    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let root = Root::new("blocked");
        fs::create_dir(root.0.join("1-4")).unwrap();
        assert!(write_marker(&root.0, "1-4").is_err());
        assert_eq!(names(&root.0), ["1-4"]);
    }
}
