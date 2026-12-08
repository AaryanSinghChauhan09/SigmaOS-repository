#![forbid(unsafe_code)]
//! SigmaOS-repository — package-repository manager CLI.
//!
//! Commands (state at --file PATH or $XDG_DATA_HOME/sigmaos/repos.json):
//!   add <name> <url> [--disable]     remove <name>
//!   enable|disable <name>            list [--all]
//!   sync <name> [--timeout SECS]     real HTTP probe → record_sync
//!   sync-all [--timeout SECS]        probe all enabled repos
//!   validate <name>                  repo URL sanity check
//!   clear

use sigmaos_repository::{RepoManager, Repository};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

fn state_path() -> PathBuf {
    std::env::var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/share")
        })
        .join("sigmaos/repos.json")
}

fn load(path: &PathBuf) -> RepoManager {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|_| RepoManager::load_from(path).ok())
        .unwrap_or_default()
}

fn probe(url: &str, timeout: u64) -> Result<u64, String> {
    let start = Instant::now();
    let out = std::process::Command::new("curl")
        .args([
            "-o",
            "/dev/null",
            "-s",
            "-m",
            &timeout.to_string(),
            "-w",
            "%{http_code}",
            url,
        ])
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(format!("curl exit {}", out.status));
    }
    Ok(start.elapsed().as_millis() as u64)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut path = state_path();
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--file" && i + 1 < args.len() {
            path = PathBuf::from(&args[i + 1]);
            i += 2;
        } else {
            rest.push(args[i].clone());
            i += 1;
        }
    }
    if rest.is_empty() {
        eprintln!("usage: repository [--file PATH] add|remove|enable|disable|list|sync|sync-all|validate|clear ...");
        return ExitCode::from(2);
    }
    let fail = |e: String| {
        eprintln!("error: {e}");
        ExitCode::FAILURE
    };
    let mut mgr = load(&path);
    let persist = |m: &RepoManager| -> Result<(), String> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        m.save_to(&path).map_err(|e| e.to_string())
    };
    let timeout = rest
        .iter()
        .position(|s| s == "--timeout")
        .and_then(|i| rest.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(10u64);
    let cmd = rest[0].as_str();
    let code = match cmd {
        "add" => {
            let (Some(name), Some(url)) = (rest.get(1), rest.get(2)) else {
                return ExitCode::from(2);
            };
            let mut repo = Repository::new(name, url);
            if rest.iter().any(|s| s == "--disable") {
                repo.enabled = false;
            }
            match repo.validate() {
                Ok(()) => {}
                Err(e) => return fail(e.to_string()),
            }
            match mgr.add_repo(repo) {
                Ok(()) => match persist(&mgr) {
                    Ok(()) => {
                        println!("added {name}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                },
                Err(e) => fail(e.to_string()),
            }
        }
        "remove" => {
            let Some(name) = rest.get(1) else {
                return ExitCode::from(2);
            };
            match mgr.remove_repo(name) {
                Ok(()) => match persist(&mgr) {
                    Ok(()) => {
                        println!("removed {name}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                },
                Err(e) => fail(e.to_string()),
            }
        }
        "enable" | "disable" => {
            let Some(name) = rest.get(1) else {
                return ExitCode::from(2);
            };
            match mgr.set_enabled(name, cmd == "enable") {
                Ok(()) => match persist(&mgr) {
                    Ok(()) => {
                        println!("{cmd} {name}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                },
                Err(e) => fail(e.to_string()),
            }
        }
        "list" => {
            let all = rest.iter().any(|s| s == "--all");
            let repos = if all {
                mgr.list_repos()
            } else {
                mgr.list_enabled()
            };
            let mut v: Vec<_> = repos.into_iter().collect();
            v.sort_by(|a, b| a.name.cmp(&b.name));
            for r in v {
                println!(
                    "{:<20} {:<6} pkgs={:<4} {:<9} {}ms {}",
                    r.name,
                    if r.enabled { "on " } else { "off" },
                    r.package_count,
                    r.last_sync
                        .map(|t| format!("sync:{t}"))
                        .unwrap_or_else(|| "-".into()),
                    r.response_ms
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| "-".into()),
                    r.url
                );
            }
            ExitCode::SUCCESS
        }
        "validate" => {
            let Some(name) = rest.get(1) else {
                return ExitCode::from(2);
            };
            match mgr.get_repo(name) {
                Some(r) => match r.validate() {
                    Ok(()) => {
                        println!("{name}: valid");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e.to_string()),
                },
                None => fail(format!("repo '{name}' not found")),
            }
        }
        "sync" | "sync-all" => {
            let targets: Vec<(String, String)> = if cmd == "sync" {
                let Some(name) = rest.get(1) else {
                    return ExitCode::from(2);
                };
                match mgr.get_repo(name) {
                    Some(r) => vec![(r.name.clone(), r.url.clone())],
                    None => return fail(format!("repo '{name}' not found")),
                }
            } else {
                mgr.list_enabled()
                    .iter()
                    .map(|r| (r.name.clone(), r.url.clone()))
                    .collect()
            };
            let mut ok = 0;
            for (name, url) in targets {
                match probe(&url, timeout) {
                    Ok(ms) => match mgr.record_sync(&name, ms) {
                        Ok(()) => {
                            println!("{name}: {ms}ms");
                            ok += 1;
                        }
                        Err(e) => eprintln!("{name}: {e}"),
                    },
                    Err(e) => eprintln!("{name}: probe failed ({e})"),
                }
            }
            match persist(&mgr) {
                Ok(()) => {
                    println!("-- {ok} repo(s) synced");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "clear" => {
            mgr = RepoManager::new();
            match persist(&mgr) {
                Ok(()) => {
                    println!("cleared");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        _ => {
            eprintln!("unknown command: {cmd}");
            ExitCode::from(2)
        }
    };
    code
}
