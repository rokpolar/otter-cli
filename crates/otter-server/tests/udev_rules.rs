//! 패키지에 넣는 udev 규칙이 다른 AOA 프로그램과 공존하는 조건을 지키는지 확인한다.
//!
//! 규칙을 실행하지는 않고 줄의 내용과 순서만 본다. 실제 동작은 `tests/virtual-tablet`이 확인한다.

use otter_server::marker::DEFAULT_MARKER_DIR;

const RULES: &str = include_str!("../../../packaging/udev/70-otter-cli.rules");
const CLEAR: &str = r#"RUN+="/usr/bin/otter-cli clear-marker --port %k""#;
const PROBE: &str =
    r#"RUN+="/usr/bin/otter-cli probe --bus %E{BUSNUM} --dev %E{DEVNUM} --port %k""#;
const END: &str = r#"GOTO="otter_cli_end""#;

/// 주석과 빈 줄을 뺀 규칙. 각 규칙은 쉼표로 나눈 항목의 목록이다.
fn rules() -> Vec<Vec<&'static str>> {
    RULES
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.split(", ").collect())
        .collect()
}

/// 항목이 `expected`와 정확히 같은 규칙의 위치. 정확히 하나 있어야 한다.
fn position(expected: &[&str]) -> usize {
    let found: Vec<usize> = (0..)
        .zip(rules())
        .filter(|(_, rule)| rule == expected)
        .map(|(index, _)| index)
        .collect();
    assert_eq!(found.len(), 1, "{expected:?} found at {found:?}");
    found[0]
}

fn marker_test() -> String {
    format!(r#"TEST=="{DEFAULT_MARKER_DIR}/%k""#)
}

/// 꽂힐 때 오래된 표시를 지우는 규칙의 위치.
fn stale_marker_cleanup() -> usize {
    position(&[&marker_test(), CLEAR])
}

fn probe_label() -> usize {
    position(&[r#"LABEL="otter_cli_probe""#])
}

#[test]
fn only_accessories_we_switched_start_a_console() {
    let marked = position(&[
        r#"ATTR{idVendor}=="18d1""#,
        r#"ATTR{idProduct}=="2d00|2d01""#,
        &marker_test(),
        r#"TAG+="systemd""#,
        r#"ENV{SYSTEMD_WANTS}+="otter-cli@%E{BUSNUM}-%E{DEVNUM}.service""#,
        END,
    ]);
    let starters = rules()
        .iter()
        .flatten()
        .filter(|item| item.contains("SYSTEMD_WANTS") || item.starts_with("TAG"))
        .count();
    assert_eq!(starters, 2, "another rule tags devices or starts a console");

    // 표시가 없는 액세서리는 표시를 지우거나 probe하는 규칙에 닿기 전에 끝난다.
    let unmarked = position(&[
        r#"ATTR{idVendor}=="18d1""#,
        r#"ATTR{idProduct}=="2d0?""#,
        END,
    ]);
    // "bind"·"change"에서도 태그가 유지되도록 "add"만 남기는 규칙보다 앞에 있어야 한다.
    let add_only = position(&[r#"ACTION!="add""#, END]);
    assert!(marked < unmarked && unmarked < add_only);
}

#[test]
fn probe_marks_the_port() {
    assert_eq!(position(&[PROBE]), probe_label() + 1);
    let probes = rules()
        .iter()
        .flatten()
        .filter(|item| item.contains("otter-cli probe"))
        .count();
    assert_eq!(probes, 1);
}

#[test]
fn stale_markers_go_before_the_owner_check_and_the_probe() {
    let add_only = position(&[r#"ACTION!="add""#, END]);
    let owner = position(&[
        r#"ENV{OTTER_AOA_OWNER}=="?*""#,
        r#"ENV{OTTER_AOA_OWNER}!="otter-cli""#,
        END,
    ]);
    let first_jump_to_probe = rules()
        .iter()
        .position(|rule| rule.contains(&r#"GOTO="otter_cli_probe""#))
        .unwrap();
    assert!(add_only < stale_marker_cleanup());
    assert!(stale_marker_cleanup() < owner);
    assert!(owner < first_jump_to_probe && first_jump_to_probe < probe_label());
}

#[test]
fn removal_clears_the_marker_only_for_accessories() {
    let accessory = position(&[
        r#"ACTION=="remove""#,
        r#"ENV{PRODUCT}=="18d1/2d00/*|18d1/2d01/*""#,
        &marker_test(),
        CLEAR,
    ]);
    let end = position(&[r#"ACTION=="remove""#, END]);
    assert_eq!(accessory + 1, end);

    // 표시를 지우는 곳은 여기와, "remove"가 닿지 않는 오래된 표시 정리뿐이다.
    let clears: Vec<usize> = (0..)
        .zip(rules())
        .filter(|(_, rule)| rule.iter().any(|item| item.contains("clear-marker")))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(clears, [accessory, stale_marker_cleanup()]);
    assert!(end < stale_marker_cleanup());
}
