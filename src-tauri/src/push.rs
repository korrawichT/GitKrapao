//! Push from the toolbar: the checked-out branch, to the branch of the same
//! name on its push remote (branch.<name>.pushRemote, remote.pushDefault or
//! its upstream's remote, as `git push` picks it; else origin), never forced.
//! The refspec is always given, so push.default, remote.*.push and the like
//! cannot send other branches or other names. A branch whose upstream on
//! that remote has another name (made from origin/main, say) is refused: its
//! commits would land on main, which push.default=simple refuses too. A
//! branch without an upstream is published (asked first) and then tracks the
//! new remote branch. A push URL that is not a server runs that repository's
//! hooks, so it is asked about every time, as when deleting a tag on origin.

use super::create::{run_op, OpCtx};
use super::fetch::{
    assess, git_env, git_error, is_ssh_url, read_trust_config, remote_trouble, remote_urls, sanitize, trust_gate, GitResult, LIMIT as PUSH_LIMIT,
    SSH_HINT,
};
use super::pull::{counts, plural, short};
use super::refedit::{network_url, no_userinfo};
use super::switch::{rev, succeeded, Steps, SwitchCtx};
use super::*;

/// What for-each-ref knows about the branch: the remote `git push` would
/// pick (pushRemote, pushDefault or the upstream's remote; empty when none
/// is set) and its upstream.
struct Branch {
    push_remote: String,
    /// refs/remotes/origin/main, or "".
    upstream: String,
    /// origin, "." for a branch of this repo, or "".
    up_remote: String,
    /// The upstream's name on its remote (refs/heads/main), or "".
    up_ref: String,
}

fn branch_of(repo: &Path, head: &str, env: &[(&str, &str)]) -> Result<Branch, String> {
    let format = "--format=%(refname)%00%(push:remotename)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)";
    let out = git_env(repo, &["for-each-ref", format, head], env).output().map_err(spawn_error)?;
    if !out.status.success() {
        return Err(git_error(&String::from_utf8_lossy(&out.stderr), out.status.code(), "git for-each-ref"));
    }
    // The pattern also matches refs below head/ (none can exist next to it); keep the exact one.
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| match l.split('\0').collect::<Vec<_>>()[..] {
            [r, p, u, ur, uref] if r == head => {
                Some(Branch { push_remote: p.into(), upstream: u.into(), up_remote: ur.into(), up_ref: uref.into() })
            }
            _ => None,
        })
        .ok_or_else(|| format!("git for-each-ref did not list {head}."))
}

const MAX_URLS: usize = 20;

/// What the push does to the branch on the remote.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Dest {
    /// Moves it forward (or finds it up to date).
    Existing,
    /// Creates it and makes it the upstream: the branch had none.
    Publish,
    /// Creates again the upstream this repo no longer has (deleted on the
    /// remote and pruned, as when a pull request completes).
    Recreate,
}

/// The question asked before pushing, or None when none is needed: the push
/// creates the remote branch, or a push URL is not a server (a folder or
/// share), where git runs that repository's own hooks.
fn question(name: &str, remote: &str, urls: &[String], dest: Dest) -> Option<String> {
    let folder = urls.is_empty() || !urls.iter().all(|u| network_url(u));
    if dest == Dest::Existing && !folder {
        return None;
    }
    let (n, r) = (sanitize(name, 120), sanitize(remote, 60));
    let mut t = match dest {
        Dest::Publish => format!("{n} has no upstream branch yet. Push it to {r} as {n} and track {r}/{n} from now on?\n\n"),
        Dest::Recreate => format!(
            "{r}/{n}, the upstream of {n}, is gone: it was probably deleted on {r}, for example when its pull request was completed. Push {n} to create it on {r} again?\n\n"
        ),
        Dest::Existing => format!("Push {n} to {r}/{n}?\n\n"),
    };
    for u in urls.iter().take(MAX_URLS) {
        t += &format!("  {}\n", sanitize(&no_userinfo(u), 200));
    }
    if urls.len() > MAX_URLS {
        t += &format!("  and {} more\n", urls.len() - MAX_URLS);
    }
    if folder {
        t += &format!(
            "\n{r} is a folder on this computer or network, not a server: pushing there runs that repository's own hooks (pre-receive, update, post-receive), which GitKrapao did not check. Push only if you trust that repository."
        );
    }
    Some(t.trim_end().to_string())
}

/// The status line `git push --porcelain` printed for `spec`: its flag
/// (" " fast-forward, "*" new, "=" up to date, "!" rejected) and summary
/// ("1a2b3c..4d5e6f", "[rejected] (fetch first)").
fn status_of(stdout: &str, spec: &str) -> Option<(char, String)> {
    stdout.lines().find_map(|l| {
        let mut f = l.splitn(3, '\t');
        let flag = f.next()?.chars().next()?;
        (f.next()? == spec).then(|| (flag, f.next().unwrap_or("").trim().to_string()))
    })
}

/// Why git or the server turned the push down ("!" in the status line).
fn rejected(what: &str, stderr: &str, name: &str, remote: &str, to: &str) -> String {
    let reason = what.split_once(" (").map_or("", |(_, r)| r.strip_suffix(')').unwrap_or(r));
    if what.starts_with("[remote rejected]") {
        // A hook or branch policy on the server says why in "remote:" lines.
        let said: Vec<&str> = stderr.lines().filter_map(|l| l.strip_prefix("remote:")).map(str::trim).filter(|l| !l.is_empty()).collect();
        let said = sanitize(&said.join(" "), 300);
        return if said.is_empty() { format!("{remote} refused the push ({reason}).") } else { format!("{remote} refused the push ({reason}): {said}") };
    }
    if reason == "fetch first" || reason == "non-fast-forward" {
        return format!(
            "{to} has commits that {name} does not have (pushed after your last fetch). Pull, or merge {to} into {name}, then push again; GitKrapao never force-pushes."
        );
    }
    format!("{remote} rejected the push of {name} ({reason}).")
}

/// Pushes the checked-out branch of `top`. The caller holds the repo's RepoLock.
pub(crate) fn push_in(top: &str, o: &OpCtx) -> GitResult {
    let repo = Path::new(top);
    let cx = &o.cx;
    let refused = |summary: String| GitResult::not_run("git push".into(), summary, false);

    // 1. The branch and where it goes, refused before any question or network call.
    let head = match git_env(repo, &["symbolic-ref", "-q", "HEAD"], cx.env).output() {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        Ok(out) if out.status.code() == Some(1) => return refused("HEAD is detached, so there is no branch to push. Switch to a branch first.".into()),
        Ok(out) => return refused(git_error(&String::from_utf8_lossy(&out.stderr), out.status.code(), "git symbolic-ref")),
        Err(e) => return refused(spawn_error(e)),
    };
    let Some(name) = head.strip_prefix("refs/heads/") else {
        return refused(format!("HEAD points to {head}, which is not a branch."));
    };
    if rev(repo, &head, cx.env).is_none() {
        return refused(format!("{name} has no commits yet, so there is nothing to push."));
    }
    let b = match branch_of(repo, &head, cx.env) {
        Ok(b) => b,
        Err(e) => return refused(format!("Could not read where {name} pushes to: {e}")),
    };
    let remotes = match remote_urls(repo, cx.env) {
        Ok(r) => r,
        Err(e) => return refused(format!("Could not read the remotes: {e}")),
    };
    let known = |r: &str| remotes.iter().any(|(n, _)| n == r);
    let remote = if !b.push_remote.is_empty() {
        b.push_remote.clone()
    } else if known("origin") {
        "origin".into()
    } else if let [(only, _)] = &remotes[..] {
        only.clone()
    } else if remotes.is_empty() {
        return refused("This repository has no remotes configured.".into());
    } else {
        return refused(format!(
            "{name} has no upstream, and this repository has several remotes, none named origin. Push it once in a terminal (git push -u <remote> {name})."
        ));
    };
    if remote == "." {
        return refused(format!("{name} tracks {}, a branch of this repository, so there is no remote to push it to.", short(&b.upstream)));
    }
    if !known(&remote) {
        return refused(format!("{name} pushes to \"{}\", which is not a remote of this repository.", sanitize(&remote, 60)));
    }
    let to = format!("{remote}/{name}");
    let tracked = b.up_remote == remote && !b.up_ref.is_empty();
    if tracked && b.up_ref != head {
        let up = if b.upstream.is_empty() { format!("{remote}/{}", short(&b.up_ref)) } else { short(&b.upstream).to_string() };
        return refused(format!(
            "{name} tracks {up}, a branch with another name, so it was not pushed: its commits would land on {up}. To publish it as {to}, remove its upstream in a terminal (git branch --unset-upstream), then push again."
        ));
    }
    // No upstream at all: the push sets one. An upstream on another remote
    // (pull from upstream, push to a fork) stays as it is.
    let publish = b.up_ref.is_empty();

    // 2. Against what this repo last fetched of the remote branch, when it has it.
    let seen = if tracked && !b.upstream.is_empty() { b.upstream.clone() } else { format!("refs/remotes/{to}") };
    let mut ahead = None;
    let fetched = rev(repo, &seen, cx.env).is_some();
    if fetched {
        let (mine, theirs) = match counts(repo, &head, &seen, cx.env) {
            Ok(c) => c,
            Err(e) => return refused(format!("Could not compare {name} with {to}: {e}")),
        };
        let done = |summary: String| GitResult { ok: true, ..GitResult::not_run("(no git command needed)".into(), summary, false) };
        match (mine, theirs) {
            (0, 0) if !publish => return done(format!("{name} is already on {to}; there is nothing to push.")),
            (0, t) if t > 0 => return done(format!("{name} is {} behind {to}; there is nothing to push. Pull to bring it up to date.", plural(t))),
            (_, 0) => {}
            (_, t) => {
                return refused(format!(
                    "Cannot push {name}: {to} has {} that {name} does not have. Pull, or merge {to} into {name} (right-click it), then push again; GitKrapao never force-pushes.",
                    plural(t)
                ))
            }
        }
        ahead = Some(mine);
    }

    // 3. Trust, as for every operation. A repo never fetched in is asked
    //    about once, with every remote, as for a pull.
    let entries = match read_trust_config(repo, cx.env) {
        Ok(e) => e,
        Err(e) => return refused(format!("Could not check this repository's config, so nothing was pushed: {e}")),
    };
    if let Err((summary, cancelled)) = trust_gate(top, "Push", &assess(repo, &entries, cx.env), Some(&remotes), cx.store, cx.store_lock, cx.trust) {
        return GitResult::not_run("git push".into(), summary, cancelled);
    }

    // 4. Every push URL, after insteadOf / pushInsteadOf: git pushes to each.
    let urls: Vec<String> = git_env(repo, &["remote", "get-url", "--push", "--all", "--", &remote], cx.env)
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).lines().map(|u| u.trim().to_string()).filter(|u| !u.is_empty()).collect())
        .unwrap_or_default();
    let dest = if publish { Dest::Publish } else if tracked && !fetched { Dest::Recreate } else { Dest::Existing };
    if let Some(text) = question(name, &remote, &urls, dest) {
        let tail = format!("push {} to {}?", sanitize(name, 120), sanitize(&remote, 60));
        if !(o.confirm)(&tail, "Push", "Cancel", &text) {
            return GitResult::not_run("git push".into(), "Push cancelled: nothing was pushed.", true);
        }
    }

    // 5. The push. --no-signed: signing runs gpg.program, which the repo's
    //    config can name; --no-recurse-submodules: their config and hooks
    //    are never checked. pre-push runs (trusted above). LC_ALL=C: the
    //    status lines and remote_trouble read git's English text.
    let env: Vec<(&str, &str)> = cx.env.iter().copied().chain([("LC_ALL", "C")]).collect();
    let pcx = SwitchCtx { limit: cx.limit.min(PUSH_LIMIT), env: &env, ..*cx };
    let spec = format!("{head}:{head}");
    let mut args = vec!["push", "--porcelain", "--no-signed", "--no-recurse-submodules"];
    if publish {
        args.push("--set-upstream");
    }
    args.extend(["--", remote.as_str(), spec.as_str()]);
    let mut steps = Steps::default();
    let p = match steps.run(repo, &args, &pcx) {
        Ok(p) => p,
        Err(e) => return GitResult::not_run(format!("git {}", args.join(" ")), e, false),
    };
    let stderr = String::from_utf8_lossy(&p.stderr);
    let tracks = if publish { format!(" {name} now tracks {to}.") } else { String::new() };
    let summary = if p.timed_out {
        let ssh = if urls.iter().any(|u| is_ssh_url(u)) { SSH_HINT } else { "" };
        format!("Pushing took longer than {} seconds and was stopped; fetch to see whether {to} got the commits.{ssh}", pcx.limit.as_secs())
    } else {
        match status_of(&String::from_utf8_lossy(&p.stdout), &spec) {
            Some(('!', what)) => rejected(&what, &stderr, name, &remote, &to),
            Some(('*', _)) if succeeded(&p) => format!("Pushed {name} to {remote} as a new branch.{tracks}"),
            Some(('=', _)) if succeeded(&p) => format!("{name} is already on {to}; nothing was pushed.{tracks}"),
            _ if succeeded(&p) => match ahead {
                Some(n) => format!("Pushed {} from {name} to {to}.{tracks}", plural(n)),
                None => format!("Pushed {name} to {to}.{tracks}"),
            },
            _ if stderr.contains("--mirror can't be combined with refspecs") => format!(
                "Remote {remote} is set up as a mirror (remote.{remote}.mirror), which pushes every branch and tag at once; GitKrapao pushes one branch only. Push in a terminal."
            ),
            _ => remote_trouble(&stderr, "push").unwrap_or_else(|| git_error(&stderr, p.status.and_then(|s| s.code()), "git push")),
        }
    };
    steps.result(Some(&p), summary, false)
}

/// Pushes the checked-out branch. Err only for "busy" or a path that is not
/// a repository; every other outcome is a GitResult for the output log.
#[tauri::command]
pub(crate) async fn push(app: tauri::AppHandle, path: String, state: State<'_, AppState>) -> Result<GitResult, String> {
    run_op(app, state, "Push", path, push_in).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refedit::UndoStore;
    use crate::testutil::Fixture;

    const PUSH: &str = "git push --porcelain --no-signed --no-recurse-submodules";

    impl Fixture {
        fn push(&self) -> GitResult {
            self.op(&UndoStore::default(), "k", |o| push_in(&self.top(), o))
        }
        fn origin(&self, r: &str) -> String {
            self.git_in(&self.dir.join("origin.git"), &["rev-parse", r])
        }
    }

    // Ahead: pushed to the same name with the exact command. A repo never
    // fetched in is asked about once; a folder origin every time.
    #[test]
    fn pushes_new_commits() {
        let f = Fixture::new("push-ff");
        f.bare_origin();
        f.commit("three");
        let tip = f.commit("four");
        let r = f.push();
        assert!(r.ok && !r.cancelled, "{}: {}", r.summary, r.stderr);
        assert_eq!(r.summary, "Pushed 2 commits from main to origin/main.");
        assert_eq!(r.command, format!("{PUSH} -- origin refs/heads/main:refs/heads/main"));
        assert_eq!(f.origin("main"), tip);
        assert_eq!(f.sha("refs/remotes/origin/main"), tip, "the remote-tracking branch follows");
        assert_eq!(f.trusted.borrow().len(), 1, "a repo never fetched in is asked about once");
        let q = f.confirms.borrow()[0].clone();
        assert_eq!((q.tail.as_str(), q.ok.as_str(), q.cancel.as_str()), ("push main to origin?", "Push", "Cancel"));
        assert!(q.text.starts_with("Push main to origin/main?\n\n  ") && q.text.contains("origin is a folder"), "{}", q.text);

        let r = f.push();
        assert!(r.ok && r.summary == "main is already on origin/main; there is nothing to push.", "{}", r.summary);
        assert_eq!(r.command, "(no git command needed)");
        assert_eq!((f.trusted.borrow().len(), f.confirms.borrow().len()), (1, 1), "nothing asked when there is nothing to push");
    }

    // Behind only: nothing to push. Diverged: refused before any question,
    // never forced.
    #[test]
    fn never_pushes_over_commits_it_does_not_have() {
        let f = Fixture::new("push-diverged");
        f.bare_origin();
        f.git_in(&f.dir, &["clone", "-q", "origin.git", "mate"]);
        let mate = f.dir.join("mate");
        f.git_in(&mate, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
        f.git_in(&mate, &["push", "-q", "origin", "HEAD:main"]);
        let theirs = f.git_in(&mate, &["rev-parse", "HEAD"]);
        f.git(&["fetch", "-q"]);
        let r = f.push();
        assert!(r.ok && r.summary == "main is 1 commit behind origin/main; there is nothing to push. Pull to bring it up to date.", "{}", r.summary);

        f.commit("mine");
        let r = f.push();
        assert!(!r.ok && !r.cancelled && r.exit_code.is_none(), "{}", r.summary);
        assert!(r.summary.starts_with("Cannot push main: origin/main has 1 commit that main does not have."), "{}", r.summary);
        assert_eq!(r.command, "git push");
        assert!(f.trusted.borrow().is_empty() && f.confirms.borrow().is_empty(), "refused before any question");
        assert_eq!(f.origin("main"), theirs);
    }

    // The remote moved since the last fetch: git rejects the push, and the
    // summary says to pull first.
    #[test]
    fn a_stale_fetch_is_rejected() {
        let f = Fixture::new("push-stale");
        f.bare_origin();
        f.git_in(&f.dir, &["clone", "-q", "origin.git", "mate"]);
        let mate = f.dir.join("mate");
        f.git_in(&mate, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
        f.git_in(&mate, &["push", "-q", "origin", "HEAD:main"]);
        let theirs = f.git_in(&mate, &["rev-parse", "HEAD"]);
        f.commit("mine");
        let r = f.push();
        assert!(!r.ok && r.exit_code == Some(1), "{}: {}", r.summary, r.stderr);
        assert!(r.summary.starts_with("origin/main has commits that main does not have (pushed after your last fetch)."), "{}", r.summary);
        assert!(r.stdout.contains("[rejected] (fetch first)"), "{}", r.stdout);
        assert_eq!(f.origin("main"), theirs, "not forced");
    }

    // A server hook or branch policy says no: its words reach the banner.
    #[test]
    fn the_server_can_refuse() {
        let f = Fixture::new("push-refused");
        let bare = f.bare_origin();
        let before = f.origin("main");
        std::fs::write(bare.join("hooks").join("pre-receive"), "#!/bin/sh\necho 'TF402455: Pushes to this branch are not permitted' >&2\nexit 1\n").unwrap();
        f.commit("mine");
        let r = f.push();
        assert!(!r.ok && r.exit_code == Some(1), "{}", r.summary);
        assert_eq!(r.summary, "origin refused the push (pre-receive hook declined): TF402455: Pushes to this branch are not permitted");
        assert_eq!(f.origin("main"), before);
    }

    // No upstream: asked (Cancel pushes nothing), then pushed under its own
    // name with the upstream set.
    #[test]
    fn publishes_a_new_branch() {
        let f = Fixture::new("push-new");
        f.bare_origin();
        f.git(&["switch", "-q", "-c", "feat"]);
        let tip = f.commit("feat");
        f.answers.borrow_mut().push_back(false);
        let r = f.push();
        assert!(!r.ok && r.cancelled && r.summary == "Push cancelled: nothing was pushed.", "{}", r.summary);
        let q = f.confirms.borrow()[0].clone();
        assert!(q.tail == "push feat to origin?" && q.text.starts_with("feat has no upstream branch yet. Push it to origin as feat and track origin/feat from now on?"), "{q:?}");
        assert!(f.git_in(&f.dir.join("origin.git"), &["branch", "--list", "feat"]).is_empty(), "nothing pushed");
        assert!(f.fails(&["config", "branch.feat.remote"]), "no upstream");

        let r = f.push();
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert_eq!(r.summary, "Pushed feat to origin as a new branch. feat now tracks origin/feat.");
        assert_eq!(r.command, format!("{PUSH} --set-upstream -- origin refs/heads/feat:refs/heads/feat"));
        assert_eq!(f.origin("feat"), tip);
        assert_eq!(f.git(&["rev-parse", "--symbolic-full-name", "feat@{upstream}"]), "refs/remotes/origin/feat");
    }

    // A branch made from origin/main tracks it: pushing would put its commits
    // on main, so it is refused, as push.default=simple does.
    #[test]
    fn never_pushes_to_an_upstream_with_another_name() {
        let f = Fixture::new("push-other-name");
        f.bare_origin();
        let main = f.origin("main");
        f.git(&["switch", "-q", "-c", "feat", "--track", "origin/main"]);
        f.commit("feat");
        f.git(&["config", "push.default", "upstream"]);
        let r = f.push();
        assert!(!r.ok && r.exit_code.is_none(), "{}", r.summary);
        assert!(r.summary.starts_with("feat tracks origin/main, a branch with another name, so it was not pushed"), "{}", r.summary);
        assert!(f.trusted.borrow().is_empty() && f.confirms.borrow().is_empty(), "refused before any question");
        assert_eq!(f.origin("main"), main);
    }

    // Pull from origin, push to a fork (remote.pushDefault, or the branch's
    // pushRemote): the same name there, and the upstream stays on origin.
    #[test]
    fn pushes_to_the_push_remote() {
        let f = Fixture::new("push-fork");
        f.bare_origin();
        let main = f.origin("main");
        f.git_in(&f.dir, &["init", "-q", "--bare", "-b", "main", "fork.git"]);
        let fork = f.dir.join("fork.git");
        f.git(&["remote", "add", "fork", &fork.to_string_lossy().replace('\\', "/")]);
        f.git(&["config", "remote.pushDefault", "fork"]);
        let tip = f.commit("mine");
        let r = f.push();
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert_eq!(r.command, format!("{PUSH} -- fork refs/heads/main:refs/heads/main"), "no --set-upstream");
        assert_eq!(r.summary, "Pushed main to fork as a new branch.");
        assert_eq!(f.git_in(&fork, &["rev-parse", "main"]), tip);
        assert_eq!(f.origin("main"), main, "origin untouched");
        assert_eq!(f.git(&["rev-parse", "--symbolic-full-name", "main@{upstream}"]), "refs/remotes/origin/main");

        f.git(&["config", "--unset", "remote.pushDefault"]);
        f.git(&["config", "branch.main.pushRemote", "origin"]);
        let r = f.push();
        assert!(r.ok && r.summary == "Pushed 1 commit from main to origin/main.", "{}", r.summary);
        assert_eq!(f.origin("main"), tip);
    }

    // Detached, unborn, a local upstream, no remote or several without
    // origin: refused before any question.
    #[test]
    fn refuses_before_asking_anything() {
        let f = Fixture::new("push-refuse");
        let check = |want: &str| {
            let r = f.push();
            assert!(!r.ok && !r.cancelled && r.exit_code.is_none() && r.summary.contains(want), "{want}: {}", r.summary);
            assert_eq!(r.command, "git push");
        };
        check("This repository has no remotes configured.");
        f.git(&["switch", "-q", "--detach"]);
        check("HEAD is detached");
        f.git(&["switch", "-q", "--orphan", "fresh"]);
        check("fresh has no commits yet");
        f.git(&["switch", "-q", "-c", "local", "--track", "main"]);
        check("local tracks main, a branch of this repository");
        f.git(&["switch", "-q", "main"]);
        for r in ["a", "b"] {
            f.git_in(&f.dir, &["init", "-q", "--bare", &format!("{r}.git")]);
            f.git(&["remote", "add", r, &f.dir.join(format!("{r}.git")).to_string_lossy().replace('\\', "/")]);
        }
        check("several remotes, none named origin");
        f.git(&["config", "remote.pushDefault", "nowhere"]);
        check("main pushes to \"nowhere\", which is not a remote of this repository.");
        assert!(f.trusted.borrow().is_empty() && f.confirms.borrow().is_empty(), "nothing asked");
    }

    // pre-push comes from the repo: trust first, Cancel pushes nothing. A
    // push URL set in the repo's own config is in the trust question too.
    #[test]
    fn asks_before_the_repos_programs() {
        let f = Fixture::new("push-trust");
        let bare = f.bare_origin();
        let before = f.origin("main");
        let hook = f.marker("pre-push-ran");
        f.hook("pre-push", &format!("#!/bin/sh\ntouch '{hook}'\n"));
        f.git(&["remote", "set-url", "--push", "origin", &bare.to_string_lossy().replace('\\', "/")]);
        f.commit("mine");
        f.trust.set(false);
        let r = f.push();
        assert!(!r.ok && r.cancelled && r.summary == "Push cancelled: the repository was not trusted.", "{}", r.summary);
        let t = f.trusted.borrow()[0].clone();
        assert!(t.contains("hook pre-push") && t.contains("remote.origin.pushurl = "), "{t}");
        assert!(f.confirms.borrow().is_empty() && !Path::new(&hook).exists());
        assert_eq!(f.origin("main"), before);

        f.trust.set(true);
        let r = f.push();
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert!(Path::new(&hook).exists(), "trusted: pre-push runs as in a terminal");
        assert_eq!(f.origin("main"), f.sha("HEAD"));
    }

    // push.gpgSign would run gpg.program (named by the repo's own config)
    // when the server accepts signed pushes; Push never signs.
    #[test]
    fn never_signs() {
        let f = Fixture::new("push-gpg");
        let bare = f.bare_origin();
        f.git_in(&bare, &["config", "receive.certNonceSeed", "seed"]);
        let gpg = f.marker("gpg-ran");
        let prog = f.dir.join("gpg.sh");
        std::fs::write(&prog, format!("#!/bin/sh\ntouch '{gpg}'\nexit 1\n")).unwrap();
        f.git(&["config", "push.gpgSign", "true"]);
        f.git(&["config", "gpg.program", &prog.to_string_lossy().replace('\\', "/")]);
        f.commit("mine");
        // Proof that the setup runs gpg.program in a plain push.
        assert!(f.fails(&["push", "-q", "origin", "main"]));
        assert!(Path::new(&gpg).exists(), "a plain push signs");
        std::fs::remove_file(&gpg).unwrap();

        let r = f.push();
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert!(!Path::new(&gpg).exists(), "gpg never ran");
        assert_eq!(f.origin("main"), f.sha("HEAD"));
    }

    // A server URL asks nothing (it fails here: the host does not exist);
    // a folder asks every time, and Cancel pushes nothing.
    #[test]
    fn asks_only_before_pushing_to_a_folder() {
        let f = Fixture::new("push-urls");
        f.bare_origin();
        let before = f.origin("main");
        f.commit("mine");
        f.answers.borrow_mut().push_back(false);
        let r = f.push();
        assert!(r.cancelled && r.summary == "Push cancelled: nothing was pushed.", "{}", r.summary);
        assert_eq!(f.origin("main"), before);

        f.git(&["config", "remote.origin.pushurl", "https://me:SECRET@example.invalid/r.git"]);
        f.git(&["config", "url.https://me:TOKEN@unused.invalid/.pushInsteadOf", "https://other.invalid/"]);
        let asked = f.confirms.borrow().len();
        let r = f.push();
        assert!(!r.ok && r.summary == "Could not reach the remote. Check your network connection.", "{}: {}", r.summary, r.stderr);
        assert_eq!(f.confirms.borrow().len(), asked, "a server URL asks nothing");
        // Both are new in the repo's config: asked again, without the credentials.
        let t = f.trusted.borrow().last().unwrap().clone();
        assert!(t.contains("remote.origin.pushurl = https://example.invalid/r.git") && t.contains("url.https://unused.invalid/.pushinsteadof = "), "{t}");
        assert!(!t.contains("SECRET") && !t.contains("TOKEN"), "{t}");
    }

    #[test]
    fn the_question_shows_urls_without_credentials() {
        let q = question("feat", "origin", &["https://me:SECRET@dev.azure.com/o/p/_git/r".into()], Dest::Publish).unwrap();
        assert_eq!(q, "feat has no upstream branch yet. Push it to origin as feat and track origin/feat from now on?\n\n  https://dev.azure.com/o/p/_git/r");
        assert_eq!(question("main", "origin", &["git@github.com:o/r.git".into()], Dest::Existing), None);
        let q = question("main", "origin", &["git@github.com:o/r.git".into(), "//server/share/r.git".into()], Dest::Existing).unwrap();
        assert!(q.starts_with("Push main to origin/main?\n\n  git@github.com:o/r.git\n  //server/share/r.git\n\norigin is a folder"), "{q}");
        assert!(question("main", "origin", &[], Dest::Existing).unwrap().contains("origin is a folder"), "no URL read: asked");
        let q = question("feat", "origin", &["https://dev.azure.com/o/p/_git/r".into()], Dest::Recreate).unwrap();
        assert!(q.starts_with("origin/feat, the upstream of feat, is gone") && q.contains("Push feat to create it on origin again?"), "{q}");
    }

    // The upstream was deleted on the remote and pruned here (a completed
    // pull request): asked before creating it again; its upstream stays.
    #[test]
    fn asks_before_recreating_a_deleted_upstream() {
        let f = Fixture::new("push-gone");
        let bare = f.bare_origin();
        f.git(&["switch", "-q", "-c", "feat"]);
        f.git(&["push", "-q", "-u", "origin", "feat"]);
        f.git_in(&bare, &["branch", "-q", "-D", "feat"]);
        f.git(&["fetch", "-q", "--prune"]);
        let tip = f.commit("more");
        f.answers.borrow_mut().extend([false]);
        let r = f.push();
        assert!(r.cancelled && r.summary == "Push cancelled: nothing was pushed.", "{}", r.summary);
        let q = f.confirms.borrow()[0].text.clone();
        assert!(q.starts_with("origin/feat, the upstream of feat, is gone"), "{q}");
        assert!(f.git_in(&bare, &["branch", "--list", "feat"]).is_empty());

        let r = f.push();
        assert!(r.ok && r.summary == "Pushed feat to origin as a new branch.", "{}: {}", r.summary, r.stderr);
        assert_eq!(r.command, format!("{PUSH} -- origin refs/heads/feat:refs/heads/feat"), "the upstream is set already");
        assert_eq!(f.origin("feat"), tip);
    }

    // A hung pre-push hook is stopped.
    #[test]
    fn timeout_is_reported() {
        let f = Fixture::new("push-slow");
        f.bare_origin();
        f.hook("pre-push", "#!/bin/sh\nsleep 5\n");
        f.commit("mine");
        f.limit.set(Duration::from_secs(1));
        let r = f.push();
        assert!(r.timed_out && !r.ok, "{}", r.summary);
        assert_eq!(r.summary, "Pushing took longer than 1 seconds and was stopped; fetch to see whether origin/main got the commits.");
    }
}
