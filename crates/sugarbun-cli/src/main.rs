//! `sugarbun`: the `deno run` stand-in and the sandbox boundary.
//!
//! stdout is the JSON return value of `run` and `eval`, and nothing else.
//! stderr is `console.*`, diagnostics, and sugarbun's own errors.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use sugarbun::{Error, Grants, Limits, RunConfig};

mod serve;

const USAGE: &str = "\
sugarbun runs one sandboxed TypeScript or JavaScript tool and prints its JSON result.

Usage:
  sugarbun run <file> [flags]        .ts .js .mjs .cjs (bundled on the fly) or .sugar
  sugarbun run <toolkit> --export NAME --args '{\"param\": ...}'
                                     call one tool of a toolkit, named arguments
  sugarbun eval <expression> [flags] one-off expression, same sandbox
  sugarbun bundle <entry|-> -o <out.sugar> [--toolkit] [--name=FILE] [--module=NAME=FILE...]
  sugarbun inspect <file|-> [--name=FILE] [--module=NAME...]
                                     a toolkit's tools and diagnostics as JSON, without running it
  sugarbun serve [limits] [--stateful]
                                     one warm worker, JSON lines on stdin and stdout
  sugarbun info                      this host's memory cap (cgroup or fallback) as JSON
  sugarbun check <file>

Grants (default deny; values are exact; flags may go before or after the file):
  --allow-net=HOST[,HOST...]     hostnames fetch may reach (https only)
  --allow-env=NAME[,NAME...]     names sugarbun.env.get may read
  --allow-read=PATH[,PATH...]    path prefixes sugarbun.readText/readBytes may read
  --allow-private-net            lab only: let fetch reach loopback/private/metadata addresses
  --allow-private-host=NAME[,NAME...]
                                 only these granted names may resolve to such addresses
  --ca-cert=PATH                 extra CA certificates (PEM) for fetch, added to the Mozilla roots

HOST is a hostname or an IP literal; a bare HOST means port 443, HOST:PORT that port.

Limits:
  --memory-mb=N   (default 128)   --cpu=N (default 1)   --timeout-s=SECONDS (default 30)
  --max-stdout-bytes=N   a result larger than this fails the run (exit 4); default 1048576
  --max-stderr-bytes=N   keep at most this much of the tool's stderr; default 1048576
  --max-body-mb=N        cap on each fetch request and response body, 1 to 1024; default 1

Other:
  --args=JSON     the single argument passed to the default export (with --export:
                  a JSON object of named arguments)
  --export=NAME   call this tool export of a toolkit instead of the default export;
                  the --allow-* flags are its only grants
  --toolkit       bundle as a toolkit: inspect, toolkit import policy, tools in the .sugar
  --name=FILE     the file name for source read from stdin (-); default toolkit.ts
  --module=NAME=FILE
                  an embedder-supplied module: an import of NAME bundles FILE
                  (repeatable; in a toolkit these are the only bare imports allowed;
                  inspect takes --module=NAME alone)
  -o, --output    bundle output path (- for stdout)
  -h, --help      -V, --version
";

static CANCELLED: AtomicI32 = AtomicI32::new(0);
/// `sugarbun serve` exits on a signal even when no call is running.
static SERVING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// SIGTERM, SIGINT, and SIGHUP are handled on a thread of their own: the
/// worker's process group gets SIGKILL, and the supervisor then reaps it
/// and removes its cgroup leaf before this process exits.
fn handle_signals() {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, sig);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        std::thread::spawn(move || {
            let mut sig: libc::c_int = 0;
            if libc::sigwait(&set, &mut sig) != 0 {
                return;
            }
            CANCELLED.store(sig, Ordering::SeqCst);
            if sugarbun::supervisor::kill_active_workers() == 0 || SERVING.load(Ordering::SeqCst) {
                eprintln!("error: cancelled");
                std::process::exit(128 + sig);
            }
        });
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("--worker") {
        sugarbun::worker::main();
    }
    if argv.first().map(String::as_str) == Some("--prepare-helper") {
        sugarbun::prepare::helper_main();
    }
    if argv.first().map(String::as_str) != Some("--confinement-probe") {
        handle_signals();
    }
    let executable = std::env::current_exe().ok();
    let result = sugarbun::prepare::with_executable(executable.as_deref(), || real_main(argv));
    let sig = CANCELLED.load(Ordering::SeqCst);
    if sig != 0 {
        eprintln!("error: cancelled");
        return ExitCode::from((128 + sig) as u8);
    }
    match result {
        Ok(code) => code,
        Err(e) => {
            match &e {
                // The worker already printed the guest error on stderr.
                Error::Guest(m) if m == "the tool failed" => {}
                Error::Prepare(_) => eprintln!("{e}"),
                Error::Usage(m) => eprintln!("error: {m}\n\nRun `sugarbun --help` for usage."),
                _ => eprintln!("error: {e}"),
            }
            ExitCode::from(e.exit_code() as u8)
        }
    }
}

#[derive(Default)]
struct Parsed {
    positional: Vec<String>,
    grants: Grants,
    limits: Limits,
    args: Option<String>,
    max_stdout: Option<usize>,
    max_stderr: Option<usize>,
    output: Option<String>,
    export: Option<String>,
    toolkit: bool,
    stateful: bool,
    name: Option<String>,
    /// (name, file) from `--module`; the file is empty for a bare name.
    modules: Vec<(String, String)>,
}

impl Parsed {
    /// The `--module` sources, read from their files.
    fn module_sources(&self) -> Result<Vec<(String, String)>, Error> {
        self.modules
            .iter()
            .map(|(name, file)| {
                if file.is_empty() {
                    return Err(Error::Usage(format!(
                        "--module={name} needs a file: --module={name}=FILE"
                    )));
                }
                sugarbun::prepare::budget::text(
                    std::path::Path::new(file),
                    sugarbun::prepare::budget::MAX_SOURCE_BYTES,
                )
                .map(|src| (name.clone(), src))
                .map_err(|e| Error::Usage(format!("--module={name}={file}: {e}")))
            })
            .collect()
    }

    fn module_names(&self) -> Vec<String> {
        self.modules.iter().map(|(n, _)| n.clone()).collect()
    }
}

fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((k, v)) => (k, Some(v)),
        None => (arg, None),
    }
}

fn parse(argv: &[String], allow_grants: bool) -> Result<Parsed, Error> {
    let mut p = Parsed::default();
    let mut i = 0;
    let usage = |m: String| Error::Usage(m);
    while i < argv.len() {
        let arg = &argv[i];
        i += 1;
        if !arg.starts_with('-') || arg == "-" {
            p.positional.push(arg.clone());
            continue;
        }
        let (flag, inline) = split_flag(arg);
        let mut value = |name: &str| -> Result<String, Error> {
            if let Some(v) = inline {
                return Ok(v.to_string());
            }
            match argv.get(i) {
                Some(v) => {
                    i += 1;
                    Ok(v.clone())
                }
                None => Err(usage(format!("{name} needs a value"))),
            }
        };
        match flag {
            "--allow-net" | "--allow-env" | "--allow-read" if !allow_grants => {
                return Err(usage(format!("{flag} does not apply to this command")));
            }
            "--allow-net" | "--allow-env" | "--allow-read" => {
                let Some(list) = inline.filter(|v| !v.trim().is_empty()) else {
                    let what = match flag {
                        "--allow-net" => "HOST",
                        "--allow-env" => "NAME",
                        _ => "PATH",
                    };
                    return Err(usage(format!(
                        "a bare {flag} grants nothing; write {flag}={what}"
                    )));
                };
                for item in list.split(',') {
                    match flag {
                        "--allow-net" => p.grants.add_net_host(item)?,
                        "--allow-env" => p.grants.add_env_name(item)?,
                        _ => p.grants.add_read_prefix(item)?,
                    }
                }
            }
            "--ca-cert" if allow_grants => {
                let v = value("--ca-cert")?;
                p.grants.add_ca_cert(&v)?
            }
            "--allow-private-net" if allow_grants && inline.is_none() => {
                p.grants.allow_private_net = true
            }
            "--allow-private-host" if allow_grants => {
                let v = value("--allow-private-host")?;
                for item in v.split(',') {
                    p.grants.add_private_host(item)?;
                }
            }
            "--args" if allow_grants => p.args = Some(value("--args")?),
            "--memory-mb" if allow_grants => {
                p.limits.memory_mb = value("--memory-mb")?
                    .parse()
                    .ok()
                    .filter(|n: &u64| *n >= 16)
                    .ok_or_else(|| {
                        usage("--memory-mb must be a whole number of MiB, at least 16".into())
                    })?;
            }
            "--max-stdout-bytes" | "--max-stderr-bytes" if allow_grants => {
                let n: usize = value(flag)?
                    .parse()
                    .ok()
                    .filter(|n: &usize| *n >= 16)
                    .ok_or_else(|| {
                        usage(format!(
                            "{flag} must be a whole number of bytes, at least 16"
                        ))
                    })?;
                if flag == "--max-stdout-bytes" {
                    p.max_stdout = Some(n);
                } else {
                    p.max_stderr = Some(n);
                }
            }
            "--cpu" if allow_grants => {
                p.limits.cpus = value("--cpu")?
                    .parse()
                    .ok()
                    .filter(|n: &u32| *n >= 1)
                    .ok_or_else(|| {
                        usage("--cpu must be a whole number of CPUs, at least 1".into())
                    })?;
            }
            "--max-body-mb" if allow_grants => {
                p.limits.max_body_mb = value("--max-body-mb")?
                    .parse()
                    .ok()
                    .filter(|n: &u64| (1..=sugarbun::permissions::MAX_BODY_MB_LIMIT).contains(n))
                    .ok_or_else(|| {
                        usage(format!(
                            "--max-body-mb must be a whole number of MiB, 1 to {}",
                            sugarbun::permissions::MAX_BODY_MB_LIMIT
                        ))
                    })?;
            }
            "--timeout-s" if allow_grants => {
                let s: f64 = value("--timeout-s")?
                    .parse()
                    .ok()
                    .filter(|s: &f64| s.is_finite() && *s > 0.0 && *s <= 86_400.0)
                    .ok_or_else(|| {
                        usage("--timeout-s must be a positive number of seconds".into())
                    })?;
                p.limits.timeout = Duration::from_secs_f64(s);
            }
            "-o" | "--output" if !allow_grants => p.output = Some(value("--output")?),
            "--toolkit" if !allow_grants && inline.is_none() => p.toolkit = true,
            "--stateful" if allow_grants && inline.is_none() => p.stateful = true,
            "--name" if !allow_grants => p.name = Some(value("--name")?),
            "--export" if allow_grants => p.export = Some(value("--export")?),
            "--module" => {
                let v = value("--module")?;
                let (name, file) = v.split_once('=').unwrap_or((&v, ""));
                if name.is_empty() {
                    return Err(usage("--module needs NAME=FILE".into()));
                }
                p.modules.push((name.to_string(), file.to_string()));
            }
            other => return Err(usage(format!("unknown flag {other}"))),
        }
    }
    Ok(p)
}

fn run_config(p: &Parsed) -> RunConfig {
    let d = RunConfig::default();
    RunConfig {
        max_stdout_bytes: p.max_stdout.unwrap_or(d.max_stdout_bytes),
        max_stderr_bytes: p.max_stderr.unwrap_or(d.max_stderr_bytes),
        ..d
    }
}

fn one_positional(p: &Parsed, what: &str) -> Result<String, Error> {
    match p.positional.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(Error::Usage(format!("missing {what}"))),
        more => Err(Error::Usage(format!(
            "expected one {what}, got {}",
            more.len()
        ))),
    }
}

fn print_result(json: &str) -> Result<ExitCode, Error> {
    let mut out = std::io::stdout().lock();
    out.write_all(json.as_bytes())?;
    out.flush()?;
    Ok(ExitCode::SUCCESS)
}

fn read_stdin() -> Result<String, Error> {
    let bytes = sugarbun::prepare::budget::stream(
        std::io::stdin(),
        sugarbun::prepare::budget::MAX_SOURCE_BYTES,
    )?;
    String::from_utf8(bytes).map_err(|e| Error::Usage(e.to_string()))
}

fn real_main(argv: Vec<String>) -> Result<ExitCode, Error> {
    let Some(cmd) = argv.first() else {
        eprint!("{USAGE}");
        return Ok(ExitCode::from(2));
    };
    let rest = &argv[1..];
    match cmd.as_str() {
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        "-V" | "--version" => {
            println!("sugarbun {}", sugarbun::VERSION);
            Ok(ExitCode::SUCCESS)
        }
        "run" => {
            let p = parse(rest, true)?;
            if p.stateful {
                return Err(Error::Usage("--stateful applies to serve only".into()));
            }
            let file = PathBuf::from(one_positional(&p, "file")?);
            let out = match &p.export {
                Some(export) => {
                    let args = match &p.args {
                        Some(a) => serde_json::from_str(a)
                            .map_err(|e| Error::Usage(format!("--args is not valid JSON: {e}")))?,
                        None => serde_json::Value::Null,
                    };
                    sugarbun::run_export(
                        &file,
                        export,
                        &args,
                        &p.grants,
                        &p.limits,
                        &run_config(&p),
                        &p.module_sources()?,
                    )?
                }
                None if !p.modules.is_empty() => {
                    return Err(Error::Usage(
                        "--module applies to bundle, inspect, and run --export".into(),
                    ));
                }
                None => sugarbun::run_with(
                    &file,
                    &p.grants,
                    &p.limits,
                    p.args.as_deref(),
                    &run_config(&p),
                )?,
            };
            print_result(&out.value_json)
        }
        "inspect" => {
            let p = parse(rest, false)?;
            if p.toolkit || p.output.is_some() {
                return Err(Error::Usage("inspect takes a file and --name only".into()));
            }
            let file = one_positional(&p, "file")?;
            let names = p.module_names();
            let inspection = if file == "-" {
                let name = p.name.as_deref().unwrap_or("toolkit.ts");
                sugarbun::toolkit::inspect_source_with(&read_stdin()?, name, &names)
            } else {
                sugarbun::toolkit::inspect_path(&PathBuf::from(&file), &names)?
            };
            let mut out = serde_json::to_string(&inspection).expect("inspection serializes");
            out.push('\n');
            print_result(&out)?;
            Ok(if inspection.has_errors() {
                ExitCode::from(3)
            } else {
                ExitCode::SUCCESS
            })
        }
        "serve" => {
            let p = parse(rest, true)?;
            if !p.positional.is_empty()
                || p.grants != Grants::default()
                || p.args.is_some()
                || p.export.is_some()
                || !p.modules.is_empty()
            {
                return Err(Error::Usage(
                    "serve takes limits only; grants and arguments come with each call".into(),
                ));
            }
            SERVING.store(true, Ordering::SeqCst);
            serve::serve(&p.limits, &run_config(&p), p.stateful)
        }
        "eval" => {
            let p = parse(rest, true)?;
            if p.stateful {
                return Err(Error::Usage("--stateful applies to serve only".into()));
            }
            if p.args.is_some() {
                return Err(Error::Usage("--args does not apply to eval".into()));
            }
            let code = one_positional(&p, "expression")?;
            let out = sugarbun::eval(&code, &p.grants, &p.limits, &run_config(&p))?;
            print_result(&out.value_json)
        }
        "bundle" => {
            let p = parse(rest, false)?;
            let entry = one_positional(&p, "entry")?;
            let output = p.output.clone().ok_or_else(|| {
                Error::Usage("bundle needs -o <out.sugar> (or -o - for stdout)".into())
            })?;
            let report = &mut |d: &sugarbun::Diagnostic| eprintln!("{d}");
            let opts = sugarbun::BundleOptions {
                toolkit: p.toolkit,
                modules: p.module_sources()?,
            };
            let artifact = if entry == "-" {
                let name = p.name.as_deref().unwrap_or("toolkit.ts");
                sugarbun::bundle_source(&read_stdin()?, name, &opts, report)?
            } else {
                sugarbun::bundle_as(&PathBuf::from(entry), &opts, report)?
            };
            let bytes = artifact.to_bytes();
            if output == "-" {
                std::io::stdout().write_all(&bytes)?;
                eprintln!("sha256 {}", artifact.hash);
            } else {
                std::fs::write(&output, &bytes)
                    .map_err(|e| Error::Usage(format!("{output}: {e}")))?;
                println!("{}  {output}", artifact.hash);
            }
            Ok(ExitCode::SUCCESS)
        }
        "--confinement-probe" => {
            let report = sugarbun::confinement::install().map_err(Error::Sandbox)?;
            print_result(&format!("{}\n", serde_json::to_string(&report).unwrap()))
        }
        "info" => {
            let mode = sugarbun::supervisor::memory_limit();
            let info = serde_json::json!({
                "sugarbun": sugarbun::VERSION,
                "memory_limit": mode.as_str(),
                "confinement": sugarbun::confinement::probe(&std::env::current_exe()?),
                "cgroup": std::env::var(sugarbun::supervisor::CGROUP_ENV).ok(),
            });
            print_result(&format!("{info}\n"))
        }
        "check" => {
            let p = parse(rest, false)?;
            let file = PathBuf::from(one_positional(&p, "file")?);
            sugarbun::check(&file, &mut |d| eprintln!("{d}"))?;
            eprintln!("ok: {}", file.display());
            Ok(ExitCode::SUCCESS)
        }
        other => Err(Error::Usage(format!("unknown command {other:?}"))),
    }
}
