//! Offline documentation compiled from the same Markdown shipped with this revision.
use std::io::{self, Write};
use std::process::ExitCode;
use sugarbun::Error;

struct Topic {
    name: &'static str,
    summary: &'static str,
    source: &'static str,
    body: &'static str,
}

const TOPICS: &[Topic] = &[
    Topic {
        name: "run",
        summary: "Command reference",
        source: "docs/reference/commands/run.md",
        body: include_str!("../../../docs/reference/commands/run.md"),
    },
    Topic {
        name: "eval",
        summary: "Command reference",
        source: "docs/reference/commands/eval.md",
        body: include_str!("../../../docs/reference/commands/eval.md"),
    },
    Topic {
        name: "bundle",
        summary: "Command reference",
        source: "docs/reference/commands/bundle.md",
        body: include_str!("../../../docs/reference/commands/bundle.md"),
    },
    Topic {
        name: "inspect",
        summary: "Command reference",
        source: "docs/reference/commands/inspect.md",
        body: include_str!("../../../docs/reference/commands/inspect.md"),
    },
    Topic {
        name: "check",
        summary: "Command reference",
        source: "docs/reference/commands/check.md",
        body: include_str!("../../../docs/reference/commands/check.md"),
    },
    Topic {
        name: "serve",
        summary: "Command reference",
        source: "docs/reference/commands/serve.md",
        body: include_str!("../../../docs/reference/commands/serve.md"),
    },
    Topic {
        name: "info",
        summary: "Command reference",
        source: "docs/reference/commands/info.md",
        body: include_str!("../../../docs/reference/commands/info.md"),
    },
    Topic {
        name: "getting-started",
        summary: "First offline result",
        source: "docs/getting-started.md",
        body: include_str!("../../../docs/getting-started.md"),
    },
    Topic {
        name: "installation",
        summary: "Install and diagnose platforms",
        source: "docs/installation.md",
        body: include_str!("../../../docs/installation.md"),
    },
    Topic {
        name: "permissions",
        summary: "Explicit grants and their limits",
        source: "docs/guides/permissions.md",
        body: include_str!("../../../docs/guides/permissions.md"),
    },
    Topic {
        name: "python",
        summary: "Complete Python programs",
        source: "docs/guides/python.md",
        body: include_str!("../../../docs/guides/python.md"),
    },
    Topic {
        name: "python-api",
        summary: "Python signatures and result types",
        source: "docs/reference/python.md",
        body: include_str!("../../../docs/reference/python.md"),
    },
    Topic {
        name: "toolkits",
        summary: "Named exports and schemas",
        source: "docs/guides/toolkits.md",
        body: include_str!("../../../docs/guides/toolkits.md"),
    },
    Topic {
        name: "workers",
        summary: "Reuse, sessions and cleanup",
        source: "docs/guides/workers.md",
        body: include_str!("../../../docs/guides/workers.md"),
    },
    Topic {
        name: "host-calls",
        summary: "Authorize trusted host operations",
        source: "docs/guides/host-calls.md",
        body: include_str!("../../../docs/guides/host-calls.md"),
    },
    Topic {
        name: "npm",
        summary: "Install and bundle dependencies",
        source: "docs/guides/npm.md",
        body: include_str!("../../../docs/guides/npm.md"),
    },
    Topic {
        name: "deployment",
        summary: "Operate workers and bound host work",
        source: "docs/guides/deployment.md",
        body: include_str!("../../../docs/guides/deployment.md"),
    },
    Topic {
        name: "javascript",
        summary: "Globals and runtime compatibility",
        source: "docs/reference/javascript.md",
        body: include_str!("../../../docs/reference/javascript.md"),
    },
    Topic {
        name: "artifacts",
        summary: "Store and move .sugar files",
        source: "docs/reference/artifacts.md",
        body: include_str!("../../../docs/reference/artifacts.md"),
    },
    Topic {
        name: "c-abi",
        summary: "Embed with the C ABI",
        source: "docs/reference/c-abi.md",
        body: include_str!("../../../docs/reference/c-abi.md"),
    },
    Topic {
        name: "serve-protocol",
        summary: "Internal JSON-lines transport",
        source: "docs/reference/serve-protocol.md",
        body: include_str!("../../../docs/reference/serve-protocol.md"),
    },
    Topic {
        name: "security",
        summary: "Threat model and enforcement",
        source: "docs/security.md",
        body: include_str!("../../../docs/security.md"),
    },
    Topic {
        name: "cli",
        summary: "Options, limits and exit codes",
        source: "docs/reference/cli.md",
        body: include_str!("../../../docs/reference/cli.md"),
    },
    Topic {
        name: "changes",
        summary: "Release and upgrade notes",
        source: "CHANGELOG.md",
        body: include_str!("../../../CHANGELOG.md"),
    },
    Topic {
        name: "contributing",
        summary: "Build, test and contribute",
        source: "CONTRIBUTING.md",
        body: include_str!("../../../CONTRIBUTING.md"),
    },
    Topic {
        name: "index",
        summary: "Documentation navigation",
        source: "docs/README.md",
        body: include_str!("../../../docs/README.md"),
    },
    Topic {
        name: "architecture",
        summary: "Processes, crates and trust boundaries",
        source: "docs/architecture.md",
        body: include_str!("../../../docs/architecture.md"),
    },
    Topic {
        name: "design",
        summary: "Design rationale and compatibility",
        source: "docs/design.md",
        body: include_str!("../../../docs/design.md"),
    },
    Topic {
        name: "android",
        summary: "Experimental in-process embedding",
        source: "docs/android.md",
        body: include_str!("../../../docs/android.md"),
    },
    Topic {
        name: "releasing",
        summary: "Release gates and owner actions",
        source: "docs/releasing.md",
        body: include_str!("../../../docs/releasing.md"),
    },
    Topic {
        name: "reporting",
        summary: "Private vulnerability reporting",
        source: "SECURITY.md",
        body: include_str!("../../../SECURITY.md"),
    },
];

pub(crate) fn is_command(name: &str) -> bool {
    matches!(
        name,
        "run" | "eval" | "bundle" | "inspect" | "check" | "serve" | "info"
    )
}

/// Resolve relative links against their source document, without filesystem I/O.
fn link_target(source: &str, destination: &str) -> String {
    if destination.contains("://") || destination.starts_with('#') {
        return destination.to_owned();
    }
    let path = destination.split('#').next().unwrap_or(destination);
    let mut parts: Vec<_> = source.split('/').collect();
    parts.pop();
    for part in path.split('/') {
        match part {
            ".." => {
                parts.pop();
            }
            "." | "" => {}
            _ => parts.push(part),
        }
    }
    let resolved = parts.join("/");
    if let Some(topic) = TOPICS.iter().find(|topic| topic.source == resolved) {
        format!("sugarbun help {}", topic.name)
    } else {
        // A source path is a reference, never a runtime file dependency.
        format!("source: {resolved}")
    }
}

fn prose(source: &str, line: &str) -> String {
    let mut output = String::new();
    let mut rest = line;
    while let Some(start) = rest.find('[') {
        output.push_str(&rest[..start]);
        let candidate = &rest[start + 1..];
        let Some(mid) = candidate.find("](") else {
            output.push_str(&rest[start..]);
            return output.replace('`', "").replace("**", "");
        };
        let destination = &candidate[mid + 2..];
        let Some(end) = destination.find(')') else {
            output.push_str(&rest[start..]);
            return output.replace('`', "").replace("**", "");
        };
        output.push_str(&candidate[..mid]);
        output.push_str(" (");
        output.push_str(&link_target(source, &destination[..end]));
        output.push(')');
        rest = &destination[end + 1..];
    }
    output.push_str(rest);
    output.replace('`', "").replace("**", "")
}

/// Plain text is deliberate: output is readable in terminals, pipes and files,
/// with no terminal control bytes, network lookup, pager or source checkout.
fn render(topic: &Topic) -> String {
    let mut out = String::new();
    let mut code = false;
    for line in topic.body.lines() {
        if line.starts_with("```") {
            code = !code;
            continue;
        }
        if code {
            out.push_str("    ");
            out.push_str(line);
        } else {
            out.push_str(&prose(
                topic.source,
                line.trim_start_matches('#').trim_start(),
            ));
        }
        out.push('\n');
    }
    out
}

pub(crate) fn show(args: &[String]) -> Result<ExitCode, Error> {
    if args.len() > 1 {
        return Err(Error::Usage(
            "help takes one command or topic; run `sugarbun help topics`".into(),
        ));
    }
    let name = args.first().map(String::as_str).unwrap_or("topics");
    let mut out = format!("SugarBun {} — offline help\n\n", sugarbun::VERSION);
    if matches!(name, "topics" | "--help" | "-h") {
        out.push_str("Run a JavaScript/TypeScript function and get JSON back.\n\nStart: sugarbun help getting-started\nUsage: sugarbun help <command|topic>\nFlags: sugarbun --help\n\nCommands and topics:\n");
        for topic in TOPICS {
            out.push_str(&format!("  {:<18} {}\n", topic.name, topic.summary));
        }
        out.push_str(
            "\nThese guides are compiled into this executable; no network or checkout is needed.\n",
        );
    } else if let Some(topic) = TOPICS.iter().find(|topic| topic.name == name) {
        out.push_str(&render(topic));
        out.push_str("\nMore: sugarbun help topics | Flags: sugarbun --help\n");
    } else {
        return Err(Error::Usage(format!(
            "unknown help topic {name:?}; run `sugarbun help topics`"
        )));
    }
    match io::stdout().lock().write_all(out.as_bytes()) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(ExitCode::SUCCESS),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usage_defaults_match_runtime() {
        let limits = sugarbun::Limits::default();
        let config = sugarbun::RunConfig::default();
        assert!(crate::USAGE.contains(&format!("--memory-mb=N   (default {})", limits.memory_mb)));
        assert!(crate::USAGE.contains(&format!("--cpu=N (default {})", limits.cpus)));
        assert!(crate::USAGE.contains(&format!(
            "--timeout-s=SECONDS (default {})",
            limits.timeout.as_secs()
        )));
        assert!(
            crate::USAGE
                .lines()
                .any(|line| line.contains("--max-stdout-bytes=N")
                    && line.ends_with(&format!("default {}", config.max_stdout_bytes)))
        );
        assert!(
            crate::USAGE
                .lines()
                .any(|line| line.contains("--max-stderr-bytes=N")
                    && line.ends_with(&format!("default {}", config.max_stderr_bytes)))
        );
        assert!(
            crate::USAGE
                .lines()
                .any(|line| line.contains("--max-body-mb=N")
                    && line.ends_with(&format!("default {}", limits.max_body_mb)))
        );
        assert!(
            crate::USAGE
                .lines()
                .any(|line| line.contains("--max-write-mb=N")
                    && line.ends_with(&format!("default {}", limits.max_write_mb)))
        );
    }
    #[test]
    fn local_links_resolve_to_offline_topics() {
        assert_eq!(
            link_target(
                "docs/reference/commands/run.md",
                "../../guides/permissions.md"
            ),
            "sugarbun help permissions"
        );
        assert_eq!(
            link_target("docs/guides/python.md", "../reference/python.md#run"),
            "sugarbun help python-api"
        );
    }
    #[test]
    fn rendering_preserves_code_and_has_no_terminal_controls() {
        let topic = Topic {
            name: "test",
            summary: "test",
            source: "docs/test.md",
            body: "# Title\n**Text** and `code`\n```sh\necho `literal`\n```\n",
        };
        assert_eq!(render(&topic), "Title\nText and code\n    echo `literal`\n");
        for topic in TOPICS {
            assert!(!render(topic).contains('\x1b'));
            assert!(!topic.body.trim().is_empty());
        }
    }
}
