#!/usr/bin/env python3
"""배포 파일에 들어가는 라이브러리의 라이선스 고지를 만든다. 의존성이나 Rust 버전을 바꾸면 다시 실행한다.

    packaging/licenses/generate.py

- packaging/licenses/server.txt: .deb의 /usr/share/doc/otter-cli/copyright
- android/app/src/main/res/raw/licenses.txt: 앱의 "오픈소스 라이선스"

MIT로 쓸 수 있는 크레이트는 MIT 원문을, 원문을 함께 배포하지 않는 크레이트와 그 밖의 것은 Apache-2.0을 싣는다.
안드로이드 라이브러리의 목록은 Gradle에서 얻으므로 JAVA_HOME과 ANDROID_HOME이 필요하다.
musl.txt는 Debian의 musl 패키지에 든 고지다.
"""

import json
import os
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
RULE = "=" * 72

SERVER_TARGETS = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl"]
ANDROID_TARGETS = ["aarch64-linux-android", "armv7-linux-androideabi", "x86_64-linux-android"]

# POM에 라이선스가 없고 상위 POM(guava-parent)에만 있다.
APACHE_WITHOUT_POM = {"com.google.guava:listenablefuture"}


def run(*command, cwd=ROOT):
    return subprocess.run(command, cwd=cwd, check=True, stdout=subprocess.PIPE, text=True).stdout


def shipped_crates(package, targets):
    """빌드에만 쓰는 크레이트(절차적 매크로 등)는 뺀다."""
    crates = set()
    for target in targets:
        tree = run(
            "cargo", "tree", "--locked", "-p", package, "-e", "normal,no-proc-macro",
            "--target", target, "--prefix", "none", "-f", "{p}",
        )  # fmt: skip
        crates |= {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    return sorted((name, version[1:]) for name, version in crates if not name.startswith("otter-"))


def crate_notices(crates):
    """MIT 원문이 같은 크레이트끼리 묶는다. 원문이 없으면 Apache-2.0 목록에 넣는다."""
    metadata = json.loads(run("cargo", "metadata", "--locked", "--format-version", "1"))
    packages = {(p["name"], p["version"]): p for p in metadata["packages"]}
    by_text, apache = {}, []
    for crate in crates:
        package = packages[crate]
        directory = Path(package["manifest_path"]).parent
        text = next(
            (f.read_text() for n in ("LICENSE-MIT", "LICENSE") if (f := directory / n).is_file()),
            None,
        )
        label = " ".join(crate)
        if text and "Permission is hereby granted, free of charge" in text:
            by_text.setdefault(text.strip(), []).append(label)
        elif "Apache-2.0" in package["license"]:
            apache.append(label)
        else:
            raise SystemExit(f"{label}: no usable license text ({package['license']})")
    notices = [f"{', '.join(names)}\n\n{text}" for text, names in by_text.items()]
    return sorted(notices), apache


def android_libraries():
    tree = run(
        "./gradlew", "-q", ":app:dependencies", "--configuration", "releaseRuntimeClasspath",
        cwd=ROOT / "android",
    )  # fmt: skip
    found = re.findall(r"--- ([\w.-]+):([\w.-]+)(?::([\w.-]+))?(?: -> ([\w.-]+))?", tree)
    libraries = {(g, a, new or old) for g, a, old, new in found if not a.endswith("-bom")}
    cache = Path(os.environ.get("GRADLE_USER_HOME", Path.home() / ".gradle"))
    for group, name, version in libraries:
        module = f"{group}:{name}"
        pom = "".join(
            p.read_text()
            for p in (cache / "caches/modules-2/files-2.1" / group / name / version).glob("*/*.pom")
        )
        licenses = re.findall(r"<license>.*?<name>(.*?)</name>", pom, re.S)
        is_apache = bool(licenses) and all("Apache" in n and "2.0" in n for n in licenses)
        if not is_apache and module not in APACHE_WITHOUT_POM:
            raise SystemExit(f"{module}:{version}: unexpected license {licenses}")
    if not libraries:
        raise SystemExit("no Android libraries found")
    return sorted(":".join(library) for library in libraries)


def write(path, sections):
    path.write_text(f"\n\n{RULE}\n\n".join(s.strip() for s in sections) + "\n")
    print(path.relative_to(ROOT), path.stat().st_size, "bytes")


def main():
    sysroot = Path(run("rustc", "--print", "sysroot").strip())
    rust = run("rustc", "--version").split()[1]
    texts = sysroot / "share/doc/rust/licenses"
    own = (ROOT / "LICENSE").read_text()
    # 표준 라이브러리는 미리 컴파일된 채 바이너리에 들어간다.
    standard_library = (
        f"The Rust standard library {rust} and the crates it bundles (addr2line, adler2, cfg-if,\n"
        "compiler_builtins, gimli, hashbrown, libc, miniz_oxide, object, rustc-demangle), used\n"
        "under the Apache License 2.0. Copyright (c) The Rust Project Developers and the authors\n"
        "of each crate. compiler_builtins and the LLVM libunwind library are used under the\n"
        "Apache License 2.0 with the LLVM exception. Both texts are at the end of this file.\n\n"
        "The standard library also contains memchr, whose MIT license is reproduced in this\n"
        "file, and Unicode data under the following license.\n\n"
        "Copyright (c) 1991-2024 Unicode, Inc.\n\n"
    ) + (texts / "Unicode-3.0.txt").read_text()
    memchr = ("memchr", "2.8.4")
    license_texts = [
        "Apache License 2.0\n\n" + (texts / "Apache-2.0.txt").read_text(),
        "LLVM exception to the Apache License 2.0\n\n" + (texts / "LLVM-exception.txt").read_text(),
    ]

    for path, package, targets, libraries in (
        (HERE / "server.txt", "otter-server", SERVER_TARGETS, []),
        (
            ROOT / "android/app/src/main/res/raw/licenses.txt",
            "otter-client-jni",
            ANDROID_TARGETS,
            android_libraries(),
        ),
    ):
        crates = shipped_crates(package, targets)
        if not any(name == "memchr" for name, _ in crates):
            crates = sorted([*crates, memchr])
        notices, apache = crate_notices(crates)
        apache += libraries
        sections = [f"Otter CLI\n\n{own}", "This program includes the following software."]
        if apache:
            sections.append(
                "Used under the Apache License 2.0, whose text is at the end of this file:\n\n"
                + "\n".join(apache)
            )
        sections += notices
        sections.append(standard_library)
        if package == "otter-server":
            sections.append("musl C library 1.2.5\n\n" + (HERE / "musl.txt").read_text())
        write(path, sections + license_texts)


if __name__ == "__main__":
    main()
