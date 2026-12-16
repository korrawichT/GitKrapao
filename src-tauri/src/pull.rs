//! Pull from the toolbar, fast-forward only. Fetches the remote of the
//! checked-out branch's upstream (that one only, as `git pull` does) with
//! fetch's own flags and checks, then moves the branch to its upstream when
//! it is merely behind. It never merges or rebases: a branch with commits of
//! its own is left as it is and the summary says so. Uncommitted changes are
//! handled as in a switch (the stash question), and the trust check is the
//! one every operation shares.

use super::fetch::{
    ask_native, assess, fetch_remote, git_env, git_error, read_trust_config, trust_file, trust_gate, FetchCtx, GitResult, RepoLock, BUSY,
    LIMIT as FETCH_LIMIT,
};
use super::switch::{rev, stash_note, succeeded, timeout_text, Steps, Stop, SwitchCtx, LIMIT};
use super::*;

/// origin/main for refs/remotes/origin/main, main for refs/heads/main.
pub(crate) fn short(full: &str) -> &str {
    full.strip_prefix("refs/remotes/").or_else(|| full.strip_prefix("refs/heads/")).unwrap_or(full)
}

pub(crate) fn plural(n: u32) -> String {
    if n == 1 { "1 commit".into() } else { format!("{n} commits") }
}

/// The upstream of `head` (refs/heads/x) as git resolves it, with its
/// remote ("." when it is a local branch); None without one, or when its
/// remote maps it to no remote-tracking ref.
fn upstream_of(repo: &Path, head: &str, env: &[(&str, &str)]) -> Result<Option<(String, String)>, String> {
    let out = git_env(repo, &["for-each-ref", "--format=%(refname)%00%(upstream)%00%(upstream:remotename)", head], env)
        .output()
        .map_err(spawn_error)?;
    if !out.status.success() {
        return Err(git_error(&String::from_utf8_lossy(&out.stderr), out.status.code(), "git for-each-ref"));
    }
    // The pattern also matches refs below head/ (none can exist next to it); keep the exact one.
    Ok(String::from_utf8_lossy(&out.stdout).lines().find_map(|l| {
        let f: Vec<&str> = l.split('\0').collect();
        match f[..] {
            [r, up, remote] if r == head && !up.is_empty() && !remote.is_empty() => Some((up.to_string(), remote.to_string())),
            _ => None,
        }
    }))
}

/// Commits only `a` has, and commits only `b` has.
pub(crate) fn counts(repo: &Path, a: &str, b: &str, env: &[(&str, &str)]) -> Result<(u32, u32), String> {
    let out = git_env(repo, &["rev-list", "--left-right", "--count", &format!("{a}...{b}"), "--"], env)
        .output()
        .map_err(spawn_error)?;
    if !out.status.success() {
        return Err(git_error(&String::from_utf8_lossy(&out.stderr), out.status.code(), "git rev-list"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let n: Vec<u32> = text.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    match n[..] {
        [x, y] => Ok((x, y)),
        _ => Err(format!("git rev-list printed {:?}.", text.trim())),
    }
}

/// The fetch and what followed it, as one Output entry with the outcome of
/// `then`, whose command is empty when no git step followed.
fn after(fetched: Option<GitResult>, then: GitResult) -> GitResult {
    let Some(f) = fetched else {
        return if then.command.is_empty() { GitResult { command: "(no git command needed)".into(), ..then } } else { then };
    };
    let join = |a: String, b: String| [a, b].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
    GitResult {
        duration_ms: f.duration_ms + then.duration_ms,
        command: if then.command.is_empty() { f.command } else { format!("{} && {}", f.command, then.command) },
        stdout: join(f.stdout, then.stdout),
        stderr: join(f.stderr, then.stderr),
        ..then
    }
}

/// Pulls into the checked-out branch of `top`. The caller holds the repo's RepoLock.
pub(crate) fn pull_in(top: &str, common_dir: &Path, cx: &SwitchCtx) -> GitResult {
    let repo = Path::new(top);
    let refused = |summary: String| GitResult::not_run("git pull --ff-only".into(), summary, false);

    // 1. The branch and its upstream, refused before any question or network call.
    let head = match git_env(repo, &["symbolic-ref", "-q", "HEAD"], cx.env).output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        Ok(o) if o.status.code() == Some(1) => return refused("HEAD is detached, so there is no branch to pull into. Switch to a branch first.".into()),
        Ok(o) => return refused(git_error(&String::from_utf8_lossy(&o.stderr), o.status.code(), "git symbolic-ref")),
        Err(e) => return refused(spawn_error(e)),
    };
    let Some(name) = head.strip_prefix("refs/heads/") else {
        return refused(format!("HEAD points to {head}, which is not a branch."));
    };
    if rev(repo, &head, cx.env).is_none() {
        return refused(format!("{name} has no commits yet. Pull it once in a terminal."));
    }
    let (upstream, remote) = match upstream_of(repo, &head, cx.env) {
        Ok(Some(u)) => u,
        Ok(None) => return refused(format!("{name} has no upstream branch to pull from. Set one in a terminal (git branch --set-upstream-to), then pull again.")),
        Err(e) => return refused(format!("Could not read the upstream of {name}: {e}")),
    };
    let from = short(&upstream);

    // 2. Fetch that remote. An upstream in this repository ("." remote)
    //    needs no fetch, only the trust check (the fetch has its own).
    let fetched = if remote == "." {
        let entries = match read_trust_config(repo, cx.env) {
            Ok(e) => e,
            Err(e) => return refused(format!("Could not check this repository's config, so nothing was pulled: {e}")),
        };
        if let Err((summary, cancelled)) = trust_gate(top, "Pull", &assess(repo, &entries, cx.env), None, cx.store, cx.store_lock, cx.trust) {
            return GitResult::not_run("git pull --ff-only".into(), summary, cancelled);
        }
        None
    } else {
        let f = fetch_remote(top, common_dir, "Pull", Some(&remote), &FetchCtx {
            store: cx.store, store_lock: cx.store_lock, ask: cx.trust, limit: cx.limit.min(FETCH_LIMIT), env: cx.env, pid: cx.pid,
        });
        if !f.ok {
            return f;
        }
        Some(f)
    };

    // 3. Where the branch stands against its upstream now.
    let stopped = |summary: String| GitResult::not_run(String::new(), summary, false);
    if rev(repo, &upstream, cx.env).is_none() {
        return after(fetched, stopped(format!("{from} no longer exists, so there is nothing to pull into {name}.")));
    }
    let (mine, theirs) = match counts(repo, &head, &upstream, cx.env) {
        Ok(c) => c,
        Err(e) => return after(fetched, stopped(format!("Could not compare {name} with {from}: {e}"))),
    };
    let done = |summary: String| GitResult { ok: true, ..stopped(summary) };
    match (mine, theirs) {
        (0, 0) => return after(fetched, done(format!("{name} is already up to date with {from}."))),
        (n, 0) => return after(fetched, done(format!("{name} is {} ahead of {from}; there is nothing to pull.", plural(n)))),
        (0, _) => {}
        (a, b) => {
            return after(fetched, stopped(format!(
                "Cannot fast-forward {name}: it has {} that {from} does not have, and {from} has {} that {name} does not. {name} was left as it is. To combine them, right-click {from} and merge it into {name}, or rebase in a terminal.",
                plural(a), plural(b)
            )))
        }
    }

    // 4. Merely behind: fast-forward. --no-autostash: merge.autoStash would put
    //    blocked changes back with conflict markers instead of letting the user
    //    choose; --no-verify-signatures: merge.verifySignatures would run
    //    gpg.program, which the repo's own config can name.
    let mut steps = Steps::default();
    let mut stashed: Option<String> = None;
    let args = ["merge", "--ff-only", "--no-autostash", "--no-verify-signatures", upstream.as_str()];
    let r = match steps.run_or_stash(repo, &args, &format!("Pulling {from} into {name}"), "pull", cx, &mut stashed) {
        Ok(r) => r,
        Err(Stop::Spawn(e)) => return after(fetched, steps.result(None, e, false)),
        Err(Stop::Cancelled) => {
            return after(fetched, steps.result(None, format!("Pull cancelled: your uncommitted changes were left as they are, and {name} was not moved."), true))
        }
        Err(Stop::Stash(st, why)) => return after(fetched, steps.result(Some(&st), format!("Could not stash your changes ({why}), so nothing was pulled."), false)),
    };
    if !succeeded(&r) {
        let why = if r.timed_out { timeout_text("Pulling") } else { git_error(&String::from_utf8_lossy(&r.stderr), r.status.and_then(|s| s.code()), "git merge") };
        return after(fetched, steps.result(Some(&r), format!("{why}{}", stash_note(&stashed, true)), false));
    }
    let summary = format!("Pulled {} from {from} into {name}.{}", plural(theirs), stash_note(&stashed, false));
    after(fetched, steps.result(Some(&r), summary, false))
}

/// Fetches the upstream's remote and fast-forwards the checked-out branch.
/// Err only for "busy" or a path that is not a repository; every other
/// outcome is a GitResult for the output log.
#[tauri::command]
pub(crate) async fn pull(app: tauri::AppHandle, path: String, state: State<'_, AppState>) -> Result<GitResult, String> {
    let info = resolve_repo(&state, Path::new(&path))?;
    let dirs = state.dirs.lock().unwrap()[&info.path].clone(); // inserted by resolve_repo
    let lock = RepoLock::take(&state.busy_repos, &dirs.lock_key, "Pull", &info.name).ok_or(BUSY)?;
    let store = trust_file(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let pid = lock.pid();
        let _lock = lock;
        let state = app.state::<AppState>();
        let ask_title = format!("Pull — {}: uncommitted changes", info.name);
        let trust_title = format!("Pull — {}: trust this repository?", info.name);
        let ask = |text: &str| ask_native(&app, &ask_title, "Stash and pull", "Cancel", text);
        let trust = |text: &str| ask_native(&app, &trust_title, "Pull", "Cancel", text);
        pull_in(&info.path, &dirs.common_dir, &SwitchCtx {
            ask: &ask, trust: &trust, store: &store, store_lock: &state.trust_lock, limit: LIMIT, env: &[], pid: Some(&*pid),
        })
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refedit::UndoStore;
    use crate::testutil::Fixture;

    const FETCH: &str = "git fetch --prune --no-prune-tags --no-auto-maintenance --no-recurse-submodules -- origin";
    const FF: &str = "git merge --ff-only --no-autostash --no-verify-signatures refs/remotes/origin/main";

    impl Fixture {
        fn pull(&self) -> GitResult {
            self.op(&UndoStore::default(), "k", |o| pull_in(&self.top(), &self.repo().join(".git"), &o.cx))
        }
        /// A teammate's clone of origin.git ("mate"): writes `file`, commits
        /// and pushes main. The repo sees it only after a fetch.
        fn mate_pushes(&self, file: &str, body: &str, msg: &str) -> String {
            let mate = self.dir.join("mate");
            if !mate.exists() {
                self.git_in(&self.dir, &["clone", "-q", "origin.git", "mate"]);
            }
            std::fs::write(mate.join(file), body).unwrap();
            self.git_in(&mate, &["add", "-A"]);
            self.git_in(&mate, &["commit", "-q", "-m", msg]);
            self.git_in(&mate, &["push", "-q", "origin", "HEAD:main"]);
            self.git_in(&mate, &["rev-parse", "HEAD"])
        }
    }

    // Behind: fetches origin only (fetch's flags, "--" before the remote),
    // then fast-forwards. A repo never fetched in is asked about once.
    #[test]
    fn fetches_then_fast_forwards() {
        let f = Fixture::new("pull-ff");
        f.bare_origin();
        f.mate_pushes("b.txt", "b\n", "three");
        let tip = f.mate_pushes("c.txt", "c\n", "four");
        let r = f.pull();
        assert!(r.ok && !r.cancelled, "{}: {}", r.summary, r.stderr);
        assert_eq!(r.summary, "Pulled 2 commits from origin/main into main.");
        assert_eq!(r.command, format!("{FETCH} && {FF}"));
        assert_eq!(f.sha("HEAD"), tip);
        assert_eq!(f.head(), "refs/heads/main");
        assert_eq!(f.read("c.txt"), "c\n", "the work tree follows");
        assert_eq!(f.trusted.borrow().len(), 1, "a repo never fetched in is asked about once");
        assert!(f.trusted.borrow()[0].contains("has not fetched in this repository before"), "{}", f.trusted.borrow()[0]);

        let r = f.pull();
        assert!(r.ok && r.summary == "main is already up to date with origin/main.", "{}", r.summary);
        assert_eq!(r.command, FETCH, "nothing to fast-forward: only the fetch ran");
        assert_eq!(f.trusted.borrow().len(), 1, "not asked again");
        assert!(f.asked.borrow().is_empty(), "a clean pull asks nothing else");
    }

    // A branch with commits of its own is never moved: ahead only is fine,
    // diverged is reported (not ok, nothing run after the fetch).
    #[test]
    fn leaves_a_branch_with_its_own_commits() {
        let f = Fixture::new("pull-diverged");
        f.bare_origin();
        let mine = f.commit("mine");
        let r = f.pull();
        assert!(r.ok && r.summary == "main is 1 commit ahead of origin/main; there is nothing to pull.", "{}", r.summary);
        assert_eq!(f.sha("HEAD"), mine);

        let theirs = f.mate_pushes("b.txt", "b\n", "theirs");
        let r = f.pull();
        assert!(!r.ok && !r.cancelled && r.exit_code.is_none(), "{}", r.summary);
        assert!(r.summary.starts_with("Cannot fast-forward main: it has 1 commit that origin/main does not have, and origin/main has 1 commit"), "{}", r.summary);
        assert!(r.summary.ends_with("To combine them, right-click origin/main and merge it into main, or rebase in a terminal."), "{}", r.summary);
        assert_eq!(r.command, FETCH);
        assert_eq!(f.sha("HEAD"), mine, "left as it is");
        assert_eq!(f.sha("refs/remotes/origin/main"), theirs, "but fetched");
    }

    // Detached, unborn or without an upstream: refused before any question,
    // fetch or other git step.
    #[test]
    fn refuses_before_asking_anything() {
        let f = Fixture::new("pull-refuse");
        f.bare_origin();
        let before = f.sha("refs/remotes/origin/main");
        f.mate_pushes("b.txt", "b\n", "three");
        let check = |r: GitResult, want: &str| {
            assert!(!r.ok && !r.cancelled && r.exit_code.is_none() && r.summary.contains(want), "{want}: {}", r.summary);
            assert_eq!(r.command, "git pull --ff-only");
        };
        f.git(&["switch", "-q", "--detach"]);
        check(f.pull(), "HEAD is detached");
        f.git(&["switch", "-q", "-c", "solo"]);
        check(f.pull(), "solo has no upstream branch");
        f.git(&["switch", "-q", "--orphan", "fresh"]);
        check(f.pull(), "fresh has no commits yet");
        assert!(f.trusted.borrow().is_empty() && f.asked.borrow().is_empty(), "nothing asked");
        assert_eq!(f.sha("refs/remotes/origin/main"), before, "nothing fetched");
    }

    // Only the upstream's remote is fetched, but the first question names
    // every remote: approving it lets Fetch contact them all later.
    #[test]
    fn fetches_one_remote_and_names_them_all() {
        let f = Fixture::new("pull-remotes");
        f.bare_origin();
        let other = f.dir.join("other.git");
        f.git_in(&f.dir, &["clone", "-q", "--bare", "origin.git", "other.git"]);
        f.git(&["remote", "add", "other", &other.to_string_lossy().replace('\\', "/")]);
        f.mate_pushes("b.txt", "b\n", "three");
        let r = f.pull();
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        let t = f.trusted.borrow()[0].clone();
        assert!(t.contains("  origin  ") && t.contains("  other  "), "every remote is named: {t}");
        assert!(f.refs("refs/remotes/other/").is_empty(), "other was not fetched");

        let lock = Mutex::new(());
        let env = f.env();
        let no = |_: &str| false;
        let r = crate::fetch::fetch_in(&f.top(), &f.repo().join(".git"), &FetchCtx {
            store: &f.dir.join("trust.json"), store_lock: &lock, ask: &no, limit: Duration::from_secs(60), env: &env, pid: None,
        });
        assert!(r.ok, "Fetch asks nothing after the pull's approval: {}", r.summary);
        assert!(!f.refs("refs/remotes/other/").is_empty());
    }

    // The upstream can have another name, or be a branch of this repository
    // ("." remote: nothing to fetch).
    #[test]
    fn follows_the_configured_upstream() {
        let f = Fixture::new("pull-upstream");
        f.bare_origin();
        f.git(&["switch", "-q", "-c", "feat", "--track", "origin/main"]);
        let main = f.sha("main");
        let tip = f.mate_pushes("b.txt", "b\n", "three");
        let r = f.pull();
        assert!(r.ok && r.summary == "Pulled 1 commit from origin/main into feat.", "{}", r.summary);
        assert_eq!(f.sha("feat"), tip);
        assert_eq!(f.sha("main"), main, "only the checked-out branch moves");

        f.git(&["switch", "-q", "-c", "local", "--track", "main"]);
        f.git(&["switch", "-q", "main"]);
        let next = f.commit("on main");
        f.git(&["switch", "-q", "local"]);
        let r = f.pull();
        assert!(r.ok && r.summary == "Pulled 1 commit from main into local.", "{}", r.summary);
        assert_eq!(r.command, "git merge --ff-only --no-autostash --no-verify-signatures refs/heads/main", "no fetch for a local upstream");
        assert_eq!(f.sha("local"), next);
        let r = f.pull();
        assert!(r.ok && r.summary == "local is already up to date with main." && r.command == "(no git command needed)", "{} / {}", r.summary, r.command);
    }

    // An edit the fast-forward would overwrite: asked, as in a switch, also
    // with merge.autoStash set. Cancel keeps everything (the fetch stays);
    // Stash keeps the edit in a stash and pulls.
    #[test]
    fn asks_before_overwriting_changes() {
        let f = Fixture::new("pull-stash");
        f.bare_origin();
        f.git(&["config", "merge.autoStash", "true"]);
        let tip = f.mate_pushes("a.txt", "theirs\n", "three");
        let before = f.sha("HEAD");
        f.write("a.txt", "my edit\n");
        f.stash.set(false);
        let r = f.pull();
        assert!(!r.ok && r.cancelled, "{}: {}", r.summary, r.stderr);
        assert_eq!(r.summary, "Pull cancelled: your uncommitted changes were left as they are, and main was not moved.");
        let q = f.asked.borrow()[0].clone();
        assert!(q.starts_with("Pulling origin/main into main would overwrite") && q.contains("  a.txt\n") && q.contains(" and pull? "), "{q}");
        assert_eq!(f.sha("HEAD"), before);
        assert_eq!(f.read("a.txt"), "my edit\n", "no conflict markers");
        assert_eq!(f.git(&["stash", "list"]), "", "no autostash entry");
        assert_eq!(f.sha("refs/remotes/origin/main"), tip, "the fetch is kept");

        f.stash.set(true);
        let r = f.pull();
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert!(r.summary.starts_with("Pulled 1 commit from origin/main into main. Your uncommitted changes are in stash@{0}"), "{}", r.summary);
        assert_eq!(f.sha("HEAD"), tip);
        assert!(f.git(&["stash", "list"]).contains("GitKrapao: before pulling origin/main into main"));
        assert_eq!(f.git(&["show", "stash@{0}:a.txt"]), "my edit");
    }

    // merge.verifySignatures would run gpg.program (named by the repo's own
    // config) on a signed tip; the fast-forward turns it off.
    #[test]
    fn never_runs_gpg() {
        let f = Fixture::new("pull-gpg");
        f.bare_origin();
        let mate = f.dir.join("mate");
        f.mate_pushes("b.txt", "b\n", "three");
        // The tip again, with a (fake) signature.
        let raw = f.git_in(&mate, &["cat-file", "commit", "HEAD"]);
        let (headers, msg) = raw.split_once("\n\n").unwrap();
        let signed = format!("{headers}\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n iQEzBAABCAAdFiEE\n -----END PGP SIGNATURE-----\n\n{msg}\n");
        std::fs::write(f.dir.join("signed"), signed).unwrap();
        let id = f.git_in(&mate, &["hash-object", "-t", "commit", "-w", "../signed"]);
        f.git_in(&mate, &["push", "-q", "-f", "origin", &format!("{id}:refs/heads/main")]);

        let marker = f.dir.join("gpg-ran").to_string_lossy().replace('\\', "/");
        let gpg = f.dir.join("gpg.sh");
        std::fs::write(&gpg, format!("#!/bin/sh\ntouch '{marker}'\nexit 1\n")).unwrap();
        f.git(&["config", "merge.verifySignatures", "true"]);
        f.git(&["config", "gpg.program", &gpg.to_string_lossy().replace('\\', "/")]);
        // Proof that the setup runs gpg.program in a plain merge.
        f.git(&["fetch", "-q"]);
        assert!(f.fails(&["merge", "--ff-only", "refs/remotes/origin/main"]));
        assert!(Path::new(&marker).exists(), "a plain merge verifies the signature");
        std::fs::remove_file(&marker).unwrap();

        let r = f.pull();
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert_eq!(f.sha("HEAD"), id);
        assert!(!Path::new(&marker).exists(), "gpg.program never ran");
    }

    // Programs from the repo's own config or hooks are asked about before
    // the fetch; Cancel fetches nothing.
    #[test]
    fn asks_before_running_the_repos_programs() {
        let f = Fixture::new("pull-trust");
        f.bare_origin();
        let before = f.sha("refs/remotes/origin/main");
        f.mate_pushes("b.txt", "b\n", "three");
        let marker = f.dir.join("hook-ran").to_string_lossy().replace('\\', "/");
        std::fs::write(f.repo().join(".git").join("hooks").join("post-merge"), format!("#!/bin/sh\ntouch '{marker}'\n")).unwrap();
        f.trust.set(false);
        let r = f.pull();
        assert!(!r.ok && r.cancelled && r.summary == "Pull cancelled: the repository was not trusted.", "{}", r.summary);
        assert!(f.trusted.borrow()[0].contains("hook post-merge"), "{}", f.trusted.borrow()[0]);
        assert_eq!(f.sha("refs/remotes/origin/main"), before, "nothing fetched");

        f.trust.set(true);
        let r = f.pull();
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert!(Path::new(&marker).exists(), "trusted: the hook runs as in a terminal");
    }

    // A failed fetch stops the pull; an upstream deleted on the remote is
    // pruned by the fetch and reported.
    #[test]
    fn stops_when_the_upstream_cannot_be_reached() {
        let f = Fixture::new("pull-gone");
        f.bare_origin();
        f.git(&["switch", "-q", "-c", "feat"]);
        f.git(&["push", "-q", "-u", "origin", "feat"]);
        f.mate_pushes("b.txt", "b\n", "three");
        f.git_in(&f.dir.join("mate"), &["push", "-q", "origin", "--delete", "feat"]);
        let r = f.pull();
        assert!(!r.ok && r.exit_code.is_none() && r.summary == "origin/feat no longer exists, so there is nothing to pull into feat.", "{}", r.summary);
        assert!(f.refs("refs/remotes/origin/feat").is_empty(), "pruned");

        f.git(&["switch", "-q", "main"]);
        let head = f.sha("HEAD");
        f.git(&["remote", "set-url", "origin", &f.dir.join("nowhere.git").to_string_lossy().replace('\\', "/")]);
        let r = f.pull();
        assert!(!r.ok && r.exit_code.is_some_and(|c| c != 0), "{}", r.summary);
        assert!(r.command.starts_with("git fetch") && !r.command.contains("merge"), "{}", r.command);
        assert_eq!(f.sha("HEAD"), head);
    }

    // A hung fast-forward (a slow post-merge hook) is stopped and says the
    // work tree may be partly updated.
    #[test]
    fn timeout_is_reported() {
        let f = Fixture::new("pull-slow");
        f.git(&["switch", "-q", "-c", "local", "--track", "main"]);
        f.git(&["switch", "-q", "main"]);
        f.commit("on main");
        f.git(&["switch", "-q", "local"]);
        std::fs::write(f.repo().join(".git").join("hooks").join("post-merge"), "#!/bin/sh\nsleep 5\n").unwrap();
        f.limit.set(Duration::from_secs(1));
        let r = f.pull();
        assert!(r.timed_out && !r.ok && r.summary.starts_with("Pulling took longer than") && r.summary.contains("git status"), "{}", r.summary);
    }
}
