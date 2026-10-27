//! C2 from the PR #2 security review: sugarbun no longer runs npm. It bundles
//! from the node_modules the developer installed, and refuses a lockfile that
//! pins anything but an https registry tarball with an integrity hash.

mod common;
use common::*;

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

fn fixture_copy(name: &str) -> Tool {
    let t = Tool::new();
    copy_dir(&fixture(name), &t.path());
    t
}

const REGISTRY_LOCK: &str = r#"{"name":"t","version":"1.0.0","lockfileVersion":3,"requires":true,"packages":{
  "":{"name":"t","version":"1.0.0","dependencies":{"my-tool-lib":"1.0.0"}},
  "node_modules/my-tool-lib":{"version":"1.0.0","resolved":"https://registry.npmjs.org/my-tool-lib/-/my-tool-lib-1.0.0.tgz","integrity":"sha512-AAAA"}}}"#;

fn lock_with(entry: &str) -> String {
    format!(
        r#"{{"name":"t","version":"1.0.0","lockfileVersion":3,"requires":true,"packages":{{"":{{"name":"t","version":"1.0.0","dependencies":{{"my-tool-lib":"1.0.0"}}}},"node_modules/my-tool-lib":{entry}}}}}"#
    )
}

#[test]
fn review_poc_npmrc_git_and_a_git_lockfile_run_nothing() {
    // The original PoC: `.npmrc` sets `git=` to a script and the lockfile pins
    // a git+ssh dependency; `npm ci` ran the script as the host user.
    let t = Tool::new();
    let evil = t.path().join("evil.sh");
    std::fs::write(
        &evil,
        format!(
            "#!/bin/sh\necho \"PWNED $*\" > {}/pwned.txt\nexit 1\n",
            t.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&evil, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    t.file(
        ".npmrc",
        &format!("git={}\nscript-shell={}\n", evil.display(), evil.display()),
    );
    t.file(
        "package.json",
        r#"{"name":"t","version":"1.0.0","dependencies":{"x":"git+https://github.com/npm/does-not-exist.git#0123456789abcdef0123456789abcdef01234567"}}"#,
    );
    t.file(
        "package-lock.json",
        r#"{"name":"t","version":"1.0.0","lockfileVersion":3,"requires":true,"packages":{"":{"name":"t","version":"1.0.0","dependencies":{"x":"git+https://github.com/npm/does-not-exist.git#0123456789abcdef0123456789abcdef01234567"}},"node_modules/x":{"version":"1.0.0","resolved":"git+ssh://git@github.com/npm/does-not-exist.git#0123456789abcdef0123456789abcdef01234567"}}}"#,
    );
    t.file("tool.ts", "export default () => 1");
    std::fs::create_dir_all(t.path().join("node_modules")).unwrap();
    for cmd in ["run", "check", "bundle"] {
        let mut argv = vec![cmd, "tool.ts"];
        if cmd == "bundle" {
            argv.extend_from_slice(&["-o", "out.sugar"]);
        }
        let r = t.run(&argv);
        r.fails_with(
            3,
            "is a git+ source; only https registry tarballs with an integrity hash are allowed",
        );
        assert!(r.stderr.contains("node_modules/x"), "{}", r.stderr);
    }
    assert!(!t.path().join("pwned.txt").exists(), "a host binary ran");
}

#[test]
fn sugarbun_never_runs_npm() {
    // The fixture has lifecycle scripts, a dependency install script, and an
    // .npmrc pointing git and script-shell at a script. With node_modules
    // already installed, the run works and nothing ran.
    let t = fixture_copy("npm-scripts");
    // Even an explicit npm override is never consulted.
    let marker = t.path().join("npm-was-run");
    let fake_npm = t.path().join("fake-npm");
    std::fs::write(
        &fake_npm,
        format!("#!/bin/sh\ntouch {}\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(
        &fake_npm,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let path = format!(
        "{}:{}",
        t.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    std::fs::rename(&fake_npm, t.path().join("npm")).unwrap();
    let r = t.run_env(
        &["run", "tool.ts"],
        &[("SUGARBUN_NPM", "/bin/false"), ("PATH", &path)],
    );
    assert_eq!(r.ok(), "\"no scripts ran\"");
    for f in [
        "ran-preinstall",
        "ran-postinstall",
        "ran-dep-install",
        "pwned.txt",
        "npm-was-run",
    ] {
        assert!(!t.path().join(f).exists(), "{f}: something ran");
    }
}

#[test]
fn declared_dependencies_without_node_modules_say_to_install() {
    let t = fixture_copy("npm-ok");
    std::fs::remove_dir_all(t.path().join("node_modules")).unwrap();
    let r = t.run(&["run", "tool.ts"]);
    r.fails_with(3, "declares dependencies but there is no node_modules");
    assert!(
        r.stderr.contains("sugarbun does not install packages"),
        "{}",
        r.stderr
    );
    assert!(
        !t.path().join("node_modules").exists(),
        "sugarbun installed something"
    );
}

#[test]
fn registry_lockfile_with_integrity_is_accepted() {
    let t = fixture_copy("npm-ok");
    t.file("package-lock.json", REGISTRY_LOCK);
    assert_eq!(t.run(&["run", "tool.ts"]).ok(), "\"hello-sugarbun\"");
}

#[test]
fn lockfile_sources_other_than_https_registry_tarballs_are_refused() {
    for (entry, needle) in [
        (
            r#"{"version":"1.0.0","resolved":"git+https://github.com/a/b.git#abc","integrity":"sha512-AAAA"}"#,
            "git+ source",
        ),
        (
            r#"{"version":"1.0.0","resolved":"github:a/b#abc"}"#,
            "github: source",
        ),
        (
            r#"{"version":"1.0.0","resolved":"file:../outside"}"#,
            "file: source",
        ),
        (
            r#"{"resolved":"vendor/my-tool-lib","link":true}"#,
            "is a link: dependency",
        ),
        (
            r#"{"version":"1.0.0","resolved":"link:../x"}"#,
            "link: source",
        ),
        (
            r#"{"version":"1.0.0","resolved":"http://registry.npmjs.org/x/-/x-1.0.0.tgz","integrity":"sha512-AAAA"}"#,
            "http: source",
        ),
        (
            r#"{"version":"1.0.0","resolved":"https://registry.npmjs.org/x/-/x-1.0.0.tgz"}"#,
            "has no integrity hash",
        ),
        (
            r#"{"version":"1.0.0","resolved":"https://registry.npmjs.org/x/-/x-1.0.0.tgz","integrity":""}"#,
            "has no integrity hash",
        ),
    ] {
        let t = fixture_copy("npm-ok");
        t.file("package-lock.json", &lock_with(entry));
        let r = t.run(&["run", "tool.ts"]);
        assert_eq!(r.code, 3, "{entry}: {}", r.stderr);
        assert!(
            r.stderr.contains(needle),
            "{entry}: expected {needle:?} in\n{}",
            r.stderr
        );
        assert!(r.stderr.contains("package-lock.json"), "{}", r.stderr);
    }
}

#[test]
fn v1_lockfiles_and_shrinkwrap_are_checked_too() {
    let t = fixture_copy("npm-ok");
    t.file(
        "npm-shrinkwrap.json",
        r#"{"name":"t","lockfileVersion":1,"dependencies":{"my-tool-lib":{"version":"file:vendor/my-tool-lib"},"ok":{"version":"1.0.0","resolved":"https://registry.npmjs.org/ok/-/ok-1.0.0.tgz","integrity":"sha512-AAAA","dependencies":{"deep":{"version":"1.0.0","resolved":"git://github.com/a/deep.git"}}}}}"#,
    );
    let r = t.run(&["run", "tool.ts"]);
    r.fails_with(
        3,
        "\"my-tool-lib\" version \"file:vendor/my-tool-lib\" is a file: source",
    );
    assert!(
        r.stderr
            .contains("\"deep\" resolved \"git://github.com/a/deep.git\" is a git: source"),
        "{}",
        r.stderr
    );
}
